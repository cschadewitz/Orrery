//! A session's use of its secret references (#336): read at every open and handed over for redaction,
//! kept out of what a failure says, delivered only after a use check, refused before anything starts.
//!
//! From packages/agents/test/secrets-336.test.ts, its cases about `openAcpSession`. What a session plans,
//! asks for and redacts is tested in orrery-guards, and how a host reads and delivers in orrery-hosts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, OrreryError, Result, Signal};
use orrery_contracts::agents::model::{AgentSpec, SecretSource, SecretSourceFile};
use orrery_contracts::agents::secrets::{AuthorizeSecretUse, SecretUse};
use orrery_contracts::agents::{AgentHost, AgentSession, OpenSessionOptions, SecretDelivery, SpawnAgentOptions};
use orrery_guards::secrets::secret_host_binding;
use orrery_js::json::{parse, stringify};
use orrery_testkit::{Lines, TempWorkspace, local, until};
use serde_json::{Value, json};

use crate::common::{Here, agent, open, typed};

/// An agent that writes the named variables to `out`, and then does nothing.
fn env_reporter(id: &str, out: &str, names: &[&str]) -> AgentSpec {
    let script = format!(
        r#"const pick = Object.fromEntries({}.map((n) => [n, process.env[n] ?? null]));
const fs = require("node:fs");
fs.writeFileSync({out} + ".part", JSON.stringify(pick));
fs.renameSync({out} + ".part", {out});
process.stdin.resume();"#,
        json!(names),
        out = json!(out),
    );
    agent(json!({ "id": id, "command": "node", "args": ["-e", script] }))
}

/// An ACP agent that reports what it was started with: its env, and the MCP env it was given.
fn reporting_agent(out: &str) -> AgentSpec {
    let script = format!(
        r#"const rl = require("node:readline").createInterface({{ input: process.stdin }});
const reply = (id, result) => process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id, result }}) + "\n");
rl.on("line", (line) => {{
  const m = JSON.parse(line);
  if (m.method === "initialize") reply(m.id, {{ protocolVersion: m.params.protocolVersion, agentCapabilities: {{}}, agentInfo: {{ name: "r", version: "0" }} }});
  else if (m.method === "session/new") {{
    require("node:fs").writeFileSync({}, JSON.stringify({{ token: process.env.TOKEN, mcp: m.params.mcpServers, argv: process.argv }}));
    reply(m.id, {{ sessionId: "s1" }});
  }}
}});
setInterval(() => {{}}, 1000);"#,
        json!(out),
    );
    agent(json!({
        "id": "r",
        "command": "node",
        "args": ["-e", script],
        "env": { "TOKEN": { "secret": "token" } },
        "mcpServers": [{ "name": "gh", "command": "gh-mcp", "args": [], "env": { "GH_TOKEN": { "secret": "token" } } }],
    }))
}

/// An agent that prints its credential to stderr and fails the handshake.
const LEAKING_AGENT: &str = r#"process.stderr.write("auth failed for " + process.env.TOKEN + "\n");
setTimeout(() => process.exit(3), 50);"#;

fn path_in(dir: &TempWorkspace, name: &str) -> String {
    dir.join(name).to_str().expect("a path in UTF-8").to_owned()
}

fn directory(dir: &TempWorkspace) -> String {
    dir.path().to_str().expect("a path in UTF-8").to_owned()
}

/// A session in `dir` whose secret `token` is read as `source` says.
fn with_token(host: &Rc<Here>, agent: AgentSpec, dir: &TempWorkspace, source: Value) -> OpenSessionOptions {
    let mut options = OpenSessionOptions::new(host.clone(), agent, directory(dir));
    options.secrets = Some(typed(json!({ "token": source })));
    options
}

fn file(path: &str) -> Value {
    json!({ "host": "local", "provider": "file", "path": path })
}

fn allow() -> Option<AuthorizeSecretUse> {
    Some(Rc::new(|_| Box::pin(async { Ok(()) })))
}

async fn refused(options: OpenSessionOptions) -> OrreryError {
    open_acp_session(options).await.err().expect("a refusal")
}

#[test]
fn reads_at_every_open_so_a_rotated_value_is_used_next_time_and_hands_the_values_over_for_redaction() {
    local(async {
        let dir = TempWorkspace::new();
        let host = Here::new();
        let lines = Lines::new();
        for value in ["first-value-111", "rotated-value-222"] {
            let token = dir.write("token", &format!("{value}\n"));
            let agent = reporting_agent(&path_in(&dir, "seen"));
            let mut options = with_token(&host, agent, &dir, file(token.to_str().expect("a path in UTF-8")));
            options.logger = Some(lines.clone());
            options.authorize_secret_use = allow();
            let handed = Rc::<RefCell<Vec<Vec<String>>>>::default();
            let given = handed.clone();
            options.on_secret_values = Some(Rc::new(move |values| given.borrow_mut().push(values.to_vec())));
            let session = open(options).await;

            let seen = parse(&dir.read("seen")).expect("a report");
            assert_eq!(seen["token"], json!(value));
            assert_eq!(seen["mcp"][0]["env"], json!([{ "name": "GH_TOKEN", "value": value }]));
            assert!(!stringify(&seen["argv"]).contains(value));
            assert_eq!(*handed.borrow(), [[value]]);
            session.close().await.expect("closed");
        }
        for line in lines.all() {
            let line = format!("{} {}", line.message, stringify(&Value::Object(line.fields)));
            assert!(!line.contains("first-value-111") && !line.contains("rotated-value-222"));
        }
    });
}

#[test]
fn redacts_the_value_from_a_failed_handshakes_error_and_stderr_tail() {
    local(async {
        let dir = TempWorkspace::new();
        dir.write("token", "leaky-value-333\n");
        let agent = agent(json!({
            "id": "leaky",
            "command": "node",
            "args": ["-e", LEAKING_AGENT],
            "env": { "TOKEN": { "secret": "token" } },
        }));
        let mut options = with_token(&Here::new(), agent, &dir, file(&path_in(&dir, "token")));
        options.authorize_secret_use = allow();
        let error = refused(options).await;
        let details = error.details().cloned().map(Value::Object);
        let cause = error.cause().map(|cause| format!("{cause} {cause:?}"));
        let shown = format!("{error} {error:?} {} {cause:?}", stringify(&details));
        assert!(error.is_orrery());
        assert!(shown.contains("[REDACTED]"));
        assert!(!shown.contains("leaky-value-333"));
    });
}

/// The ping path included. A test cannot change its own process's environment, so the configured
/// variable is one that Cargo sets.
#[test]
fn keeps_a_configured_env_secret_out_of_an_agent_that_does_not_reference_it() {
    local(async {
        assert_eq!(std::env::var("CARGO_PKG_NAME").as_deref(), Ok("orrery-acp"));
        let dir = TempWorkspace::new();
        let agent = env_reporter("plain", &path_in(&dir, "seen"), &["CARGO_PKG_NAME"]);
        let source = json!({ "host": "local", "provider": "env", "name": "CARGO_PKG_NAME" });
        let mut options = with_token(&Here::new(), agent, &dir, source);
        options.handshake_timeout_ms = Some(300);
        let opened = orrery_base::spawn(open_acp_session(options));
        until(|| dir.join("seen").exists()).await;
        assert_eq!(
            parse(&dir.read("seen")).expect("a report"),
            json!({ "CARGO_PKG_NAME": null })
        );
        if let Ok(session) = opened.await.expect("the open ends") {
            session.close().await.expect("closed");
        }
    });
}

#[test]
fn delivers_nothing_without_a_use_check_asks_the_check_at_every_open_and_stops_when_it_is_revoked() {
    local(async {
        let dir = TempWorkspace::new();
        dir.write("token", "authorized-value-555\n");
        let host = Here::new();
        let open = async |check: Option<AuthorizeSecretUse>| -> Result<Rc<dyn AgentSession>> {
            let agent = reporting_agent(&path_in(&dir, "seen"));
            let mut options = with_token(&host, agent, &dir, file(&path_in(&dir, "token")));
            options.authorize_secret_use = check;
            open_acp_session(options).await
        };

        let error = open(None).await.err().expect("a refusal");
        assert!(error.is(ErrorCode::ConfigInvalid));
        let details = json!({ "secret": "token", "reason": "unauthorized", "hostId": "local" });
        assert_eq!(error.details(), details.as_object());
        assert!(!dir.join("seen").exists());

        let granted = Rc::new(Cell::new(true));
        let asked = Rc::<RefCell<Vec<Vec<SecretUse>>>>::default();
        let check: AuthorizeSecretUse = Rc::new({
            let (granted, asked) = (granted.clone(), asked.clone());
            move |uses| {
                asked.borrow_mut().push(uses);
                let answer = if granted.get() {
                    Ok(())
                } else {
                    let message = "use of secret 'token' was revoked";
                    Err(OrreryError::new(ErrorCode::ConfigInvalid, message))
                };
                Box::pin(async move { answer })
            }
        });
        let session = open(Some(check.clone())).await.expect("a session");
        let asked_for = SecretUse {
            secret: "token".to_owned(),
            provider: "file".to_owned(),
            host_id: "local".to_owned(),
            host_binding: secret_host_binding(&typed(json!({ "id": "local", "type": "local" }))),
            agent_id: "r".to_owned(),
            purpose: None,
            destination: None,
            source_binding: None,
        };
        assert_eq!(*asked.borrow(), [[asked_for]]);
        let seen = parse(&dir.read("seen")).expect("a report");
        assert_eq!(seen["token"], json!("authorized-value-555"));
        std::fs::remove_file(dir.join("seen")).expect("removed");

        granted.set(false);
        let error = open(Some(check)).await.err().expect("a refusal");
        assert_eq!(error.message(), "use of secret 'token' was revoked");
        assert_eq!(asked.borrow().len(), 2);
        assert!(!dir.join("seen").exists());
        // A check that fails for another reason refuses too, without its own words.
        let down: AuthorizeSecretUse = Rc::new(|_| Box::pin(async { Err(OrreryError::plain("backend down")) }));
        let error = open(Some(down)).await.err().expect("a refusal");
        assert_eq!(error.detail("reason"), Some(&json!("unauthorized")));
        assert!(!error.message().contains("backend down"));
        assert_eq!(host.processes.borrow().len(), 1);
        session.close().await.expect("closed");
    });
}

#[test]
fn refuses_before_anything_is_spawned_when_a_value_cannot_be_read() {
    local(async {
        let host = Here::new();
        let agent = agent(json!({ "id": "r", "command": "never", "env": { "TOKEN": { "secret": "token" } } }));
        let mut options = with_token(&host, agent, &TempWorkspace::new(), file("/nonexistent/orrery/token"));
        options.authorize_secret_use = allow();
        let error = refused(options).await;
        assert!(error.is(ErrorCode::ConfigInvalid));
        assert_eq!(error.detail("secret"), Some(&json!("token")));
        assert_eq!(error.detail("reason"), Some(&json!("missing")));
        assert!(host.processes.borrow().is_empty());
    });
}

#[test]
fn refuses_a_local_file_that_is_not_utf_8_text_before_spawning() {
    local(async {
        let dir = TempWorkspace::new();
        std::fs::write(dir.join("not-text"), [0x61, 0xff]).expect("a file");
        let host = Here::new();
        let options = SpawnAgentOptions {
            cwd: directory(&dir),
            env: None,
            secrets: Some(vec![SecretDelivery {
                id: "bin".to_owned(),
                source: SecretSource::File(SecretSourceFile {
                    path: path_in(&dir, "not-text"),
                }),
                env: vec!["T".to_owned()],
            }]),
            withheld_env: None,
        };
        let agent = env_reporter("a", &path_in(&dir, "seen"), &["T"]);
        let error = match host.spawn_agent(&agent, options).await {
            Err(error) => error,
            Ok(process) => {
                process.kill(Signal::KILL).expect("stopped");
                panic!("an agent was started");
            }
        };
        assert!(error.is(ErrorCode::ConfigInvalid));
        assert_eq!(error.detail("secret"), Some(&json!("bin")));
        assert_eq!(error.detail("reason"), Some(&json!("unsupported")));
        assert!(!dir.join("seen").exists());
    });
}
