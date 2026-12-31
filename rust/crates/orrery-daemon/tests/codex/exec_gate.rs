//! Orrery's exec gate as the only executor of a real Codex app-server thread (#1171), against the
//! pinned `codex app-server` and the shared model stand-in. The gate runs in bearer mode in front of
//! a real `codex exec-server`; the executor's isolation is the exec gate acceptance workflow's, not
//! this one's. No run reaches the gate yet, so it is the TypeScript one (`codex-exec-gate.ts`), in a
//! process of its own (`exec_gate.mjs`).
//!
//! - a connection to the gate without the session's token, or with another, is turned away and
//!   starts no executor;
//! - a command the model runs goes through the gate, which records it;
//! - a command naming Codex's own `local` environment runs nowhere;
//! - with the gate gone, the next command runs nowhere, and the session ends: at once on Orrery's
//!   word, or at the turn's answer deadline without it.
//!
//! From packages/cli/test/codex-app-server-exec-gate-real-1171.test.ts.

use std::path::Path;
use std::rc::Rc;

use orrery_base::child_process::{ChildProcess, SpawnOptions, Stdio, process_env};
use orrery_base::{AbortController, AbortSignal, OrreryError, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, PromptOptions, TurnResult};
use orrery_guards::codex_app_server_exec_gate::CodexAppServerExecutor;
use orrery_js::json::{Value, json, parse, stringify};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use crate::support::model::{Step, script, shell};
use crate::support::{Place, codex, open, prompt, real, text};

struct Gate {
    process: ChildProcess,
    url: String,
    bearer_token: String,
    /// What it says until it ends: each call it decides, record it makes and executor it starts.
    said: JoinHandle<Vec<Value>>,
}

impl Gate {
    async fn start(place: &Place) -> Gate {
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/codex");
        let repository = tests.join("../../../../..");
        let mut env = process_env();
        env.push(("TSX_TSCONFIG_PATH".to_owned(), text(&repository.join("tsconfig.json"))));
        let options = SpawnOptions {
            env: Some(env),
            stderr: Stdio::Inherit,
            ..SpawnOptions::default()
        };
        let args = [
            "--import".to_owned(),
            text(&repository.join("node_modules/tsx/dist/loader.mjs")),
            text(&tests.join("exec_gate.mjs")),
            codex().expect("the pinned Codex"),
            place.path("work"),
        ];
        let process = ChildProcess::spawn("node", &args, &options).expect("a gate");
        let mut lines = BufReader::new(process.take_stdout().expect("its output")).lines();
        let opened = lines.next_line().await.expect("a line");
        let opened = parse(&opened.expect("where the gate is")).expect("JSON");
        let named = |name: &str| opened[name].as_str().expect("text").to_owned();
        Gate {
            url: named("url"),
            bearer_token: named("bearerToken"),
            said: orrery_base::spawn(async move {
                let mut said = Vec::new();
                while let Some(line) = lines.next_line().await.expect("a line") {
                    // Shown when the test fails.
                    println!("the gate: {line}");
                    said.push(parse(&line).expect("JSON"));
                }
                said
            }),
            process,
        }
    }

    fn executor(&self, lost: Option<AbortSignal>) -> CodexAppServerExecutor {
        CodexAppServerExecutor {
            url: self.url.clone(),
            bearer_token: self.bearer_token.clone(),
            lost,
        }
    }

    /// Close it, and return what it said.
    async fn close(self) -> Vec<Value> {
        drop(self.process.take_stdin());
        self.said.await.expect("all it said")
    }

    /// The status line that a websocket upgrade to `path` gets, with these more `headers`.
    async fn upgrade(&self, path: &str, headers: &str) -> String {
        let address = self.url.trim_start_matches("ws://").trim_end_matches('/');
        let mut connection = TcpStream::connect(address).await.expect("a connection");
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: h6A7t6LIWBFhpizIKH+CDA==\r\n{headers}\r\n"
        );
        connection.write_all(request.as_bytes()).await.expect("a request");
        let mut status = String::new();
        let mut answer = BufReader::new(connection);
        answer.read_line(&mut status).await.expect("an answer");
        status.trim_end().to_owned()
    }
}

/// Whether the gate was asked to decide a call that has `part` in it.
fn decided(said: &[Value], part: &str) -> bool {
    let mut calls = said.iter().filter_map(|event| event.get("call"));
    calls.any(|call| stringify(call).contains(part))
}

fn executors(said: &[Value]) -> usize {
    said.iter().filter(|event| event.get("executor").is_some()).count()
}

/// A session whose thread has no executor but the gate.
async fn session_on(place: &Place, gate: &Gate, lost: Option<AbortSignal>) -> Rc<dyn AgentSession> {
    let mut options = place.options();
    options.agent = place.agent(json!({ "permissions": { "default": "allow" } }));
    options.executor = Some(gate.executor(lost));
    open(options).await
}

/// One turn that may fail, after which the session is closed.
async fn try_prompt(session: Rc<dyn AgentSession>, step: Step) -> Result<TurnResult> {
    let options = PromptOptions {
        timeout_ms: Some(60_000),
        ..PromptOptions::default()
    };
    let turn = session.prompt(script(&[step]).as_str().into(), options).await;
    session.close().await.expect("a close");
    turn
}

/// Prompt a command once the gate is gone: it runs nowhere, and this is how the turn fails.
async fn failure_without_the_gate(place: &Place, session: Rc<dyn AgentSession>) -> OrreryError {
    let turn = try_prompt(session, shell("touch after-gate.txt")).await;
    assert!(!place.exists("work/after-gate.txt"));
    turn.expect_err("a failed turn")
}

#[test]
fn turns_away_a_connection_without_the_sessions_token_and_starts_no_executor_for_it() {
    real(30, async {
        let place = Place::new().await;
        let gate = Gate::start(&place).await;
        assert_eq!(gate.upgrade("/", "").await, "HTTP/1.1 401 Unauthorized");
        let another = "Authorization: Bearer not-the-token\r\n";
        assert_eq!(gate.upgrade("/", another).await, "HTTP/1.1 401 Unauthorized");
        let in_the_path = format!("/{}", gate.bearer_token);
        assert_eq!(gate.upgrade(&in_the_path, "").await, "HTTP/1.1 404 Not Found");
        assert_eq!(executors(&gate.close().await), 0);
    });
}

#[test]
fn runs_a_command_through_the_gate_and_leaves_the_users_codex_config_as_it_was() {
    real(30, async {
        let place = Place::new().await;
        let before = place.read("codex-home/config.toml");
        let gate = Gate::start(&place).await;
        let session = session_on(&place, &gate, None).await;
        let turn = prompt(&session, &script(&[shell("touch through-gate.txt")])).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        session.close().await.expect("a close");
        assert!(place.exists("work/through-gate.txt"));
        let said = gate.close().await;
        assert!(executors(&said) >= 1);
        let mut records = said.iter().filter_map(|event| event.get("record"));
        assert!(records.any(|record| {
            record["method"] == "process/start" && record["outcome"] == "forwarded" && record["basis"] == "test"
        }));
        assert!(decided(&said, "touch through-gate.txt"));
        // The thread's environment names the workspace without naming it as the thread's cwd: no
        // trust entry is written into the user's config (#1160).
        assert_eq!(place.read("codex-home/config.toml"), before);
    });
}

#[test]
fn runs_nothing_for_a_command_that_names_codexs_own_environment() {
    real(30, async {
        let place = Place::new().await;
        let gate = Gate::start(&place).await;
        let session = session_on(&place, &gate, None).await;
        let args = json!({ "cmd": "touch local-env.txt", "environment_id": "local" });
        // Whether the turn itself fails is Codex's to choose.
        let _ = try_prompt(session, Step::tool("exec_command", args)).await;
        assert!(!place.exists("work/local-env.txt"));
        assert!(!decided(&gate.close().await, "local-env.txt"));
        // Codex told the model the environment is not the thread's.
        assert!(place.model.outputs.borrow().join("\n").contains("local"));
    });
}

#[test]
fn ends_the_session_at_once_when_orrerys_gate_is_gone_and_runs_nothing() {
    real(30, async {
        let place = Place::new().await;
        let gate = Gate::start(&place).await;
        let lost = AbortController::new();
        let session = session_on(&place, &gate, Some(lost.signal())).await;
        gate.close().await;
        lost.abort_default();
        let error = failure_without_the_gate(&place, session).await;
        assert_includes(&error.details(), json!({ "reason": "codex-executor-lost" }));
    });
}

#[test]
fn runs_nothing_when_the_gate_is_gone_without_orrerys_word_and_stops_the_session() {
    real(120, async {
        let place = Place::new().await;
        let gate = Gate::start(&place).await;
        let session = session_on(&place, &gate, None).await;
        gate.close().await;
        // Codex holds turn/start while it retries the gate; Orrery's answer deadline then stops the
        // session, the turn's outcome unknown.
        let error = failure_without_the_gate(&place, session).await;
        assert!(error.message().contains("Orrery stops the session"), "{error}");
    });
}
