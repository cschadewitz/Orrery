//! Secret references on the Claude Agent SDK route (#1126): planned, checked and read as on the ACP route,
//! and given to Claude only in the variables the agent's env names. Every variable a secret is read from, and
//! every inherited Claude override, is kept from Claude; the values are reported for redaction and taken out
//! of what the session throws. `claude` is the SDK stand-in behind a launch-check shim.
//! From packages/cli/test/claude-sdk-isolation-1126.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::json;
use orrery_contracts::agents::{AgentSession, ConfigOptionValue, OpenSessionOptions, SecretUse};
use orrery_core::features::only_features;
use orrery_js::json::{Value, from_value, parse, stringify};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::place::{Updates, agent, close, local_host, never_says, prompt, refused, says, sessions, with};

const VALUE: &str = "sk-orrery-1126-secret-value";
/// A test cannot change its own environment, so the source of the other secret is a variable that Cargo sets.
const SOURCE: &str = "CARGO_PKG_NAME";

const SIGNED_IN: &str = r#"{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty"}"#;

/// A `claude` with a key of its own in a file, and what the session reported about it.
struct Keyed {
    dir: TempWorkspace,
    uses: Rc<RefCell<Vec<SecretUse>>>,
    reported: Rc<RefCell<Vec<Vec<String>>>>,
}

fn keyed(test: impl AsyncFnOnce(&Keyed)) {
    local(async {
        let _features = only_features(&[]);
        let dir = TempWorkspace::new();
        dir.write("key", &format!("{VALUE}\n"));
        let stand_in = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../packages/agents/test/fixtures/claude-sdk-stand-in.mjs"
        );
        let shim = format!(
            r#"if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then echo '{SIGNED_IN}'; exit 0; fi
exec node "{stand_in}" "$@""#
        );
        dir.script("claude", &shim);
        let keyed = Keyed {
            dir,
            uses: Rc::default(),
            reported: Rc::default(),
        };
        test(&keyed).await;
    });
}

impl Keyed {
    fn at(&self, relative: &str) -> String {
        self.dir.join(relative).to_str().unwrap().to_owned()
    }

    /// A session of the agent, with `more` over it, that may use its secrets.
    fn options(&self, more: Value) -> OpenSessionOptions {
        let spec = json!({ "id": "claude", "driver": "claude-agent-sdk", "command": self.at("claude") });
        let mut options = OpenSessionOptions::new(local_host(), agent(&with(spec, more)), self.at(""));
        options.secrets = Some(self.secrets("key"));
        let uses = self.uses.clone();
        options.authorize_secret_use = Some(Rc::new(move |more| {
            uses.borrow_mut().extend(more);
            Box::pin(async { Ok(()) })
        }));
        let reported = self.reported.clone();
        options.on_secret_values = Some(Rc::new(move |values| reported.borrow_mut().push(values.to_vec())));
        options
    }

    fn secrets(&self, file: &str) -> orrery_model::SecretsConfig {
        let secrets = json!({
            "claude-key": { "host": "local", "provider": "file", "path": self.at(file) },
            // Not used by this agent, but read from the daemon's environment: withheld all the same.
            "other": { "host": "local", "provider": "env", "name": SOURCE },
        });
        from_value(secrets).unwrap()
    }

    async fn try_open(&self, options: OpenSessionOptions) -> orrery_base::Result<Rc<dyn AgentSession>> {
        sessions(&self.at("orrery")).open(options, None).await
    }

    /// The one use that was asked about: which secret, from where, for whom.
    #[track_caller]
    fn used(&self) -> [String; 3] {
        let uses = self.uses.borrow();
        assert_eq!(uses.len(), 1, "{uses:?}");
        [&uses[0].secret, &uses[0].provider, &uses[0].agent_id].map(Clone::clone)
    }
}

fn with_key() -> Value {
    json!({ "env": { "ANTHROPIC_API_KEY": { "secret": "claude-key" } } })
}

fn with_a_server() -> Value {
    json!({
        "mcpServers": [{ "name": "tool", "command": "/bin/true", "env": { "TOOL_KEY": { "secret": "claude-key" } } }],
    })
}

/// The environment Claude was started with.
async fn child_env(session: &Rc<dyn AgentSession>) -> Value {
    let updates = Updates::of(session);
    prompt(session, "env").await;
    parse(&updates.text()).expect("an environment in JSON")
}

#[test]
fn delivers_a_secret_only_into_the_variable_the_agent_names_and_withholds_its_sources_and_claude_overrides() {
    const NAME: &str =
        "delivers_a_secret_only_into_the_variable_the_agent_names_and_withholds_its_sources_and_claude_overrides";
    // An environment is its whole process's, so this runs again in one with a Claude override in it.
    if std::env::var_os("CLAUDE_ENV_FILE").is_none() {
        let again = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("isolation::{NAME}")])
            .env("CLAUDE_ENV_FILE", "/nonexistent/env.sh")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&again.stdout);
        assert!(again.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    assert!(std::env::var_os(SOURCE).is_some(), "run by Cargo");
    keyed(async |k| {
        let session = k.try_open(k.options(with_key())).await.expect("a session");
        let env = child_env(&session).await;
        assert_eq!(env["ANTHROPIC_API_KEY"], VALUE);
        assert_eq!(env.get(SOURCE), None);
        assert_eq!(env.get("CLAUDE_ENV_FILE"), None);
        assert_eq!(*k.reported.borrow(), [[VALUE]]);
        assert_eq!(k.used(), ["claude-key", "file", "claude"]);
        close(session).await;
    });
}

/// #1125.
#[test]
fn checks_and_reads_a_reference_an_mcp_server_uses_for_that_server_and_keeps_it_from_claude() {
    keyed(async |k| {
        let session = k.try_open(k.options(with_a_server())).await.expect("a session");
        let env = child_env(&session).await;
        // Orrery runs the server, so the reference has a consumer: checked, read and redacted.
        assert_eq!(k.used(), ["claude-key", "file", "claude"]);
        assert_eq!(k.reported.borrow().concat(), [VALUE]);
        // It reaches the server only: Claude is given neither the variable nor the value.
        assert_eq!(env.get("TOOL_KEY"), None);
        never_says(&stringify(&env), VALUE);
        assert_eq!(env.get(SOURCE), None);
        close(session).await;
    });
}

#[test]
fn refuses_a_missing_source_an_mcp_servers_reference_names_before_claude_starts() {
    keyed(async |k| {
        let mut options = k.options(with_a_server());
        options.secrets = Some(k.secrets("missing"));
        let refused = refused(k.try_open(options).await);
        says(refused.message(), "unavailable");
    });
}

#[test]
fn refuses_a_secret_reference_without_a_server_verified_use_check_before_claude_starts() {
    keyed(async |k| {
        k.dir
            .script("claude", &format!("touch \"{}\"\nexit 1", k.at("started")));
        let mut options = k.options(with_key());
        options.authorize_secret_use = None;
        let refused = refused(k.try_open(options).await);
        says(refused.message(), "server-verified authority");
        assert!(!k.dir.join("started").exists());
    });
}

#[test]
fn takes_the_delivered_value_out_of_what_the_session_throws() {
    keyed(async |k| {
        let session = k.try_open(k.options(with_key())).await.expect("a session");
        // A refused option names the value it was asked for, here the secret.
        let value = ConfigOptionValue::Choice(VALUE.to_owned());
        let refused = session.set_config_option("model", value).await.unwrap_err();
        never_says(refused.message(), VALUE);
        let details = refused.details().cloned().map(Value::Object).unwrap_or_default();
        never_says(&stringify(&details), VALUE);
        close(session).await;
    });
}
