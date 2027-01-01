//! From packages/agents/test/secrets-336.test.ts: what a session plans, asks for and redacts. How a
//! host reads and delivers a value is tested with the hosts, and a session's use of it with the
//! sessions.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, LogLevel, Logger, OrreryError, Result, json};
use orrery_contracts::agents::secrets::{
    AgentSecretDelivery, AuthorizeSecretUse, McpSecret, SecretSpawnOptions, SecretUse, SessionSecretPlan,
};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, ExecOptions, ExecResult, HostFileSystem, HostSpec, SecretDelivery,
    SpawnAgentOptions,
};
use orrery_guards::secrets::{
    EnvSecretDelivery, check_secret_use, fill_mcp_secrets, plan_session_secrets, redact_error, redacting_logger,
    secret_host_binding, secret_source_binding, secret_text, source_missing, source_not_text, trim_secret,
    without_withheld,
};
use orrery_model::{Env, SecretSource, SecretsConfig};
use orrery_testkit::local;
use orrery_vectors::Answer;
use serde::de::DeserializeOwned;
use serde_json::Value;

fn read<T: DeserializeOwned>(value: Value) -> T {
    orrery_js::json::from_value(value).expect("a value of this type")
}

/// A host of which only what a plan asks matters.
struct Host {
    spec: HostSpec,
    delivers: bool,
}

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unreachable!()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!()
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        unreachable!()
    }
    fn join_path(&self, _: &[&str]) -> String {
        unreachable!()
    }
    fn delivers_secrets(&self) -> bool {
        self.delivers
    }
}

fn here() -> Host {
    Host {
        spec: read(json!({"id": "local", "type": "local"})),
        delivers: true,
    }
}

fn agent(env: Value, mcp_servers: Value) -> AgentSpec {
    let mut agent = AgentSpec::new("claude".to_owned(), Default::default());
    agent.env = read(env);
    agent.mcp_servers = read(mcp_servers);
    agent
}

fn secrets() -> SecretsConfig {
    read(json!({
        "token": {"host": "local", "provider": "env", "name": "ORRERY_TEST_TOKEN"},
        "other": {"host": "local", "provider": "env", "name": "ORRERY_OTHER_TOKEN"},
        "file": {"host": "local", "provider": "file", "path": "/etc/orrery/file"},
        "remote": {"host": "build-box", "provider": "env", "name": "ORRERY_REMOTE_TOKEN"},
    }))
}

fn planned() -> SessionSecretPlan {
    let agent = agent(
        json!({"PLAIN": "1", "TOKEN": {"secret": "token"}, "AGAIN": {"secret": "token"}}),
        json!([{"name": "gh", "command": "gh-mcp", "args": [], "env": {"GH": {"secret": "file"}, "MODE": "ro"}}]),
    );
    plan_session_secrets(&here(), &agent, Some(&secrets())).unwrap()
}

#[test]
fn plans_one_read_for_each_secret_and_withholds_every_env_source_on_this_host() {
    let plan = planned();
    assert_eq!(plan.agent.env, read::<Env>(json!({"PLAIN": "1"})));
    assert_eq!(plan.agent.mcp_servers[0].env, read::<Env>(json!({"MODE": "ro"})));
    let delivery = |id: &str, source: Value, env: &[&str]| SecretDelivery {
        id: id.to_owned(),
        source: read(source),
        env: env.iter().map(|&name| name.to_owned()).collect(),
    };
    let deliveries = [
        delivery(
            "token",
            json!({"provider": "env", "name": "ORRERY_TEST_TOKEN"}),
            &["TOKEN", "AGAIN"],
        ),
        delivery("file", json!({"provider": "file", "path": "/etc/orrery/file"}), &[]),
    ];
    assert_eq!(plan.deliveries, deliveries);
    let secret = McpSecret {
        server: 0,
        name: "GH".into(),
        secret: "file".into(),
    };
    assert_eq!(plan.mcp_secrets, [secret]);
    // `other` is not referenced and still withheld; `remote` belongs to another host's environment.
    assert_eq!(plan.withheld_env, ["ORRERY_TEST_TOKEN", "ORRERY_OTHER_TOKEN"]);

    assert_eq!(EnvSecretDelivery.kind(), "env");
    let options = SecretSpawnOptions {
        secrets: Some(deliveries.to_vec()),
        withheld_env: Some(plan.withheld_env.clone()),
    };
    assert_eq!(EnvSecretDelivery.spawn_options(&plan), options);
}

#[test]
fn fills_the_mcp_servers_from_what_the_host_read() {
    let values = IndexMap::from([
        ("token".to_owned(), "t".to_owned()),
        ("file".to_owned(), "f".to_owned()),
    ]);
    let servers = fill_mcp_secrets(&planned(), &values);
    assert_eq!(servers[0].env, read::<Env>(json!({"MODE": "ro", "GH": "f"})));
}

#[test]
fn refuses_a_reference_it_cannot_plan() {
    let refused = |host: &Host, secret: &str, secrets: &SecretsConfig| {
        let agent = agent(json!({"T": {"secret": secret}}), json!([]));
        let error = plan_session_secrets(host, &agent, Some(secrets)).unwrap_err();
        assert!(error.is(ErrorCode::ConfigInvalid));
        assert_eq!(error.detail("secret"), Some(&json!(secret)));
        assert_eq!(error.detail("hostId"), Some(&json!("local")));
        (
            error.detail("reason").unwrap().as_str().unwrap().to_owned(),
            error.message().to_owned(),
        )
    };
    let said = |reason: &str, message: &str| (reason.to_owned(), message.to_owned());
    assert_eq!(
        refused(&here(), "remote", &secrets()),
        said(
            "wrong-host",
            "secret 'remote' is unavailable: it is bound to host 'build-box', and this session runs on 'local'"
        )
    );
    for id in ["nope", "constructor"] {
        assert_eq!(
            refused(&here(), id, &secrets()),
            said(
                "undefined",
                &format!("secret '{id}' is unavailable: no such secret is configured")
            )
        );
    }
    let bare = Host {
        delivers: false,
        ..here()
    };
    assert_eq!(
        refused(&bare, "token", &secrets()),
        said(
            "unsupported",
            "secret 'token' is unavailable: host 'local' cannot read secrets"
        )
    );
    let plan = plan_session_secrets(&bare, &agent(json!({"A": "1"}), json!([])), None).unwrap();
    assert!(plan.deliveries.is_empty() && plan.withheld_env.is_empty());
    assert_eq!(EnvSecretDelivery.spawn_options(&plan), SecretSpawnOptions::default());
}

#[test]
fn a_pinned_secret_reaches_no_agent_under_any_id_or_name() {
    let secrets: SecretsConfig = read(json!({
        "key": {"host": "desk", "provider": "env", "name": "JUDGE_KEY", "destination": "https://api.example"},
        "alias": {"host": "local", "provider": "env", "name": "judge_key"},
    }));
    for id in ["alias", "key"] {
        let mut host = here();
        if id == "key" {
            host.spec = read(json!({"id": "desk", "type": "local"}));
        }
        let agent = agent(json!({"T": {"secret": id}}), json!([]));
        let error = plan_session_secrets(&host, &agent, Some(&secrets)).unwrap_err();
        assert_eq!(
            error.message(),
            format!(
                "secret '{id}' is unavailable: it, or a secret read from the same source, is pinned to a destination \
                 that only Orrery's own connection to it may use"
            )
        );
    }
    // Withheld on every local host, whichever one the secret names.
    let plan = plan_session_secrets(&here(), &agent(json!({}), json!([])), Some(&secrets)).unwrap();
    assert_eq!(plan.withheld_env, ["judge_key", "JUDGE_KEY"]);
}

#[test]
fn asks_about_every_delivery_and_refuses_without_a_check() {
    local(async {
        let plan = planned();
        let spec = here().spec;
        let check = |authorize: Option<AuthorizeSecretUse>| {
            let (plan, spec) = (&plan, &spec);
            async move { check_secret_use(plan, "local", spec, "claude", authorize.as_ref()).await }
        };
        let error = check(None).await.unwrap_err();
        assert!(error.is(ErrorCode::ConfigInvalid));
        let details = json!({"secret": "token", "reason": "unauthorized", "hostId": "local"});
        assert_eq!(error.details(), details.as_object());

        let asked: Rc<RefCell<Vec<SecretUse>>> = Rc::default();
        let seen = asked.clone();
        check(Some(Rc::new(move |uses| {
            seen.borrow_mut().extend(uses);
            Box::pin(async { Ok(()) })
        })))
        .await
        .unwrap();
        let used = |secret: &str, provider: &str| SecretUse {
            secret: secret.into(),
            provider: provider.into(),
            host_id: "local".into(),
            host_binding: secret_host_binding(&here().spec),
            agent_id: "claude".into(),
            purpose: None,
            destination: None,
            source_binding: None,
        };
        assert_eq!(*asked.borrow(), [used("token", "env"), used("file", "file")]);

        let revoked = OrreryError::new(ErrorCode::ConfigInvalid, "use of secret 'token' was revoked");
        let failing = |error: OrreryError| -> Option<AuthorizeSecretUse> {
            Some(Rc::new(move |_| {
                let error = error.clone();
                Box::pin(async { Err(error) })
            }))
        };
        let error = check(failing(revoked)).await.unwrap_err();
        assert_eq!(error.message(), "use of secret 'token' was revoked");
        // A check that fails for another reason refuses too, without its own words.
        let error = check(failing(OrreryError::plain("backend down"))).await.unwrap_err();
        assert_eq!(error.message(), "secret 'token' is unavailable: the use check failed");
        assert_eq!(error.detail("reason"), Some(&json!("unauthorized")));

        // A session with nothing to deliver needs no check.
        let none = plan_session_secrets(&here(), &agent(json!({}), json!([])), Some(&secrets())).unwrap();
        check_secret_use(&none, "local", &spec, "claude", None).await.unwrap();
    });
}

#[test]
fn bindings_match_the_typescript() {
    orrery_vectors::load("guards/secrets.host")
        .check(|case| Answer::json(&secret_host_binding(&case.input::<HostSpec>())));
    orrery_vectors::load("guards/secrets.source")
        .check(|case| Answer::json(&secret_source_binding(&case.input::<SecretSource>())));
}

#[test]
fn accepts_utf_8_that_round_trips_and_nothing_else() {
    assert_eq!(secret_text("pw ünï 🔑".as_bytes()), Some("pw ünï 🔑"));
    assert_eq!(secret_text(&[0xef, 0xbb, 0xbf, 0x61]), Some("\u{feff}a"));
    for bytes in [&[0xff][..], &[0xc0, 0xaf], &[0xed, 0xa0, 0x80], &[0xe2, 0x82]] {
        assert_eq!(secret_text(bytes), None, "{bytes:?}");
    }
}

#[test]
fn names_a_source_that_is_missing_or_not_text_and_never_its_value() {
    let env: SecretSource = read(json!({"provider": "env", "name": "T"}));
    let file: SecretSource = read(json!({"provider": "file", "path": "/t"}));
    let missing = |source| source_missing("t", source, "local").message().to_owned();
    let not_text = |source| source_not_text("t", source, "local").message().to_owned();
    assert_eq!(
        [missing(&env), missing(&file), not_text(&env), not_text(&file)],
        [
            "secret 't' is unavailable: environment variable T is not set on host 'local'",
            "secret 't' is unavailable: file /t does not exist or cannot be read on host 'local'",
            "secret 't' is unavailable: environment variable T on host 'local' is not UTF-8 text",
            "secret 't' is unavailable: file /t on host 'local' is not UTF-8 text",
        ]
    );
    let reason = |error: OrreryError| error.detail("reason").cloned();
    assert_eq!(reason(source_missing("t", &env, "local")), Some(json!("missing")));
    assert_eq!(reason(source_not_text("t", &env, "local")), Some(json!("unsupported")));
}

#[test]
fn drops_one_trailing_newline() {
    assert_eq!(
        ["a\n\n", "a\r\n", "a\r", "a", "\n"].map(trim_secret),
        ["a\n", "a", "a\r", "a", ""]
    );
}

#[test]
fn an_agent_inherits_everything_but_the_withheld_names() {
    let env = || [("Token", "1"), ("PATH", "2")].map(|(name, value)| (name.to_owned(), value.to_owned()));
    let kept = |withheld: &[String]| -> Vec<String> {
        let kept = without_withheld(env(), Some(withheld));
        kept.into_iter().map(|(name, _)| name).collect()
    };
    assert_eq!(without_withheld(env(), None), env());
    assert_eq!(kept(&["Token".to_owned()]), ["PATH"]);
    // Windows environment names are case-insensitive.
    let other_case = kept(&["TOKEN".to_owned()]);
    assert_eq!(other_case.len(), if cfg!(windows) { 1 } else { 2 });
}

#[derive(Clone, Default)]
struct Seen(Rc<RefCell<Vec<Value>>>);

impl Logger for Seen {
    fn log(&self, level: LogLevel, message: &str, fields: Value) {
        self.0.borrow_mut().push(json!([level.as_str(), message, fields]));
    }
    fn child(&self, fields: orrery_base::error::JsonObject) -> Rc<dyn Logger> {
        self.0.borrow_mut().push(json!(["child", fields]));
        Rc::new(self.clone())
    }
}

#[test]
fn a_redacting_logger_redacts_messages_fields_and_child_bindings_reading_the_values_when_it_logs() {
    let seen = Seen::default();
    let values: Rc<RefCell<Vec<String>>> = Rc::default();
    let now = values.clone();
    let log = redacting_logger(Rc::new(seen.clone()), Rc::new(move || now.borrow().clone()));
    values.borrow_mut().push("pw-123".into());
    log.info("got pw-123", json!({"v": "pw-123"}));
    log.warn("pw-123", Value::Null);
    let bound = json!({"k": "pw-123"}).as_object().cloned().unwrap();
    log.child(bound).error("x pw-123", Value::Null);
    assert_eq!(
        *seen.0.borrow(),
        [
            json!(["info", "got [REDACTED]", {"v": "[REDACTED]"}]),
            json!(["warn", "[REDACTED]", null]),
            json!(["child", {"k": "[REDACTED]"}]),
            json!(["error", "x [REDACTED]", null]),
        ]
    );
}

#[test]
fn redacts_a_values_base64_unpadded_and_base64url_encodings_too() {
    let value = "pw?>~ünï";
    let padded = orrery_js::buffer::to_base64(value.as_bytes());
    let bare = padded.trim_end_matches('=');
    let url = bare.replace('+', "-").replace('/', "_");
    let error = OrreryError::plain(format!("a {padded} b {bare} c {url}"));
    assert_eq!(
        redact_error(error, &[value.to_owned()]).message(),
        "a [REDACTED] b [REDACTED] c [REDACTED]"
    );
}

#[test]
fn redact_error_rewrites_the_message_details_and_cause_chain() {
    let values = ["pw-123".to_owned()];
    let error = OrreryError::new(ErrorCode::AgentProtocol, "outer pw-123")
        .with_details(json!({"stderr": "pw-123\n"}))
        .with_cause(OrreryError::plain("inner pw-123"));
    let error = redact_error(error, &values);
    assert_eq!(error.message(), "outer [REDACTED]");
    assert_eq!(error.details(), json!({"stderr": "[REDACTED]\n"}).as_object());
    assert_eq!(error.cause().unwrap().to_string(), "inner [REDACTED]");
    assert!(!format!("{error:?}").contains("pw-123"));
}
