//! Orrery's exec gate as the thread's only executor (#1171): the gate's environment attached and
//! ready before a thread, the thread started and resumed on it alone, Codex's own environment
//! fenced, the gate's loss ending the session, and the token never anywhere but `environment/add`.
//!
//! From packages/agents/test/codex-app-server-exec-gate-1171.test.ts.

use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, CommandOptions, SshHost as SshSpec};
use orrery_guards::codex_app_server_exec_gate::{CODEX_GATE_ENVIRONMENT, CodexAppServerExecutor};
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_js::json::stringify;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_app_server_session::open_codex_app_server_session;
use crate::codex_app_server_session::options::{CodexFork, OpenCodexAppServerSessionOptions};
use crate::codex_session_fixture::{open as open_without, *};

fn token() -> String {
    "T".repeat(43)
}

/// The gate, whose loss `lost` tells.
fn executor(lost: Option<AbortSignal>) -> Option<CodexAppServerExecutor> {
    Some(CodexAppServerExecutor {
        url: "ws://127.0.0.1:41000/".to_owned(),
        bearer_token: token(),
        lost,
    })
}

/// A thread on `environment_id` alone.
fn thread_on(environment_id: &str) -> Value {
    let environment = json!({ "environmentId": environment_id, "cwd": cwd(), "runtimeWorkspaceRoots": [cwd()] });
    thread(json!({ "thread": { "id": "thr_1", "environments": [environment] } }))
}

/// `codex`, which takes the gate's environment.
fn gated(codex: Answers) -> Answers {
    codex
        .with("environment/add", json!({}))
        .with("environment/status", json!({ "status": "ready" }))
        .with("thread/start", thread_on(CODEX_GATE_ENVIRONMENT))
        .with("model/list", json!({ "data": [], "nextCursor": null }))
}

/// Open a session on the gate, with what `change` sets of its options.
async fn open(
    host: &Rc<Scripted>,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> Result<Rc<dyn AgentSession>> {
    open_without(host, |o| {
        o.executor = executor(None);
        o.overrides.executor_ready_ms = Some(200);
        change(o);
    })
    .await
}

/// Codex reports the thread's environment `environment_id` connected or disconnected.
fn environment(peer: &Proc, change: &str, environment_id: &str) {
    peer.notify(
        &format!("thread/environment/{change}"),
        json!({ "threadId": "thr_1", "environmentId": environment_id }),
    );
}

fn reason(reason: &str) -> Value {
    json!({ "details": { "reason": reason } })
}

#[test]
fn asks_for_the_experimental_api_attaches_the_gate_before_the_thread_and_starts_the_thread_on_it_alone() {
    local(async {
        let s = scripted(gated(base()));
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let methods = peer.methods();
        let at = |method: &str| methods.iter().position(|sent| sent == method).expect("sent");
        assert!(at("environment/add") > at("account/read"));
        assert!(at("environment/status") < at("thread/start"));
        assert_eq!(peer.params("initialize")["capabilities"]["experimentalApi"], true);
        let started = peer.params("thread/start");
        assert_eq!(
            started["environments"],
            json!([{ "environmentId": CODEX_GATE_ENVIRONMENT, "cwd": cwd() }])
        );
        assert_eq!(started.get("cwd"), None);
        // The token is in environment/add and nowhere else Orrery sent.
        let received = peer.received();
        let carrying = received.iter().filter(|m| stringify(m).contains(&token()));
        let carrying: Vec<_> = carrying.map(|m| m["method"].clone()).collect();
        assert_eq!(carrying, ["environment/add"]);
        session.close().await.unwrap();
    });
}

#[test]
fn does_not_ask_for_the_experimental_api_or_attach_anything_without_the_gate() {
    local(async {
        let s = scripted(base());
        let session = open_without(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        assert_eq!(peer.params("initialize")["capabilities"]["experimentalApi"], false);
        assert!(!peer.was_sent("environment/add"));
        assert_eq!(peer.params("thread/start").get("environments"), None);
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_a_thread_codex_did_not_start_on_the_gate_alone_and_stops_the_app_server() {
    local(async {
        let s = scripted(gated(base()).with("thread/start", thread_on("local")));
        let refused = open(&s, |_| {}).await;
        assert_fails(refused.map(drop), reason("codex-gate-environment"));
        assert!(!s.peer().was_sent("turn/start"));
        assert!(s.peer().was_killed());
    });
}

#[test]
fn refuses_when_the_gate_never_becomes_ready_before_any_thread() {
    local(async {
        let down = json!({ "status": "disconnected", "error": "refused" });
        let s = scripted(gated(base()).with("environment/status", down));
        let refused = failure(open(&s, |_| {}).await);
        assert_contains(refused.message(), "not ready in time");
        assert!(!s.peer().was_sent("thread/start"));
        assert!(s.peer().was_killed());
    });
}

#[test]
fn ends_the_session_when_codex_connects_the_thread_to_its_own_environment() {
    local(async {
        let s = scripted(gated(turns(|peer, _| environment(peer, "connected", "local"))));
        let session = open(&s, |_| {}).await.unwrap();
        assert_fails(prompt(&session, "go").await, reason("codex-foreign-environment"));
        until(|| s.peer().was_killed()).await;
    });
}

#[test]
fn keeps_going_when_codex_reports_the_gates_environment_connected() {
    local(async {
        let s = scripted(gated(turns(|peer, turn_id| {
            environment(peer, "connected", CODEX_GATE_ENVIRONMENT);
            completed(peer, turn_id);
        })));
        let session = open(&s, |_| {}).await.unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

/// The turn failed as the gate is gone, and the session with it.
async fn assert_gate_lost(s: &Scripted, session: &Rc<dyn AgentSession>, turn: Result<impl Sized>) {
    assert_fails(turn.map(drop), reason("codex-executor-lost"));
    until(|| s.peer().was_killed()).await;
    let again = failure(prompt(session, "again").await);
    assert_contains(again.message(), "lost its connection to Orrery's gate");
}

#[test]
fn fails_the_turn_and_ends_the_session_when_the_gate_disconnects() {
    local(async {
        let s = scripted(gated(turns(|peer, _| {
            environment(peer, "disconnected", CODEX_GATE_ENVIRONMENT);
        })));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = prompt(&session, "go").await;
        assert_gate_lost(&s, &session, turn).await;
    });
}

#[test]
fn ends_the_session_at_once_on_the_callers_word_that_the_gate_is_gone_failing_the_turn() {
    local(async {
        let lost = AbortController::new();
        let s = scripted(gated(turns(|_, _| {})));
        let session = open(&s, |o| o.executor = executor(Some(lost.signal()))).await.unwrap();
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        lost.abort_default();
        assert_gate_lost(&s, &session, turn.await).await;
    });
}

#[test]
fn refuses_to_open_on_a_gate_already_gone_starting_no_thread() {
    local(async {
        let lost = AbortController::new();
        lost.abort_default();
        let s = scripted(gated(base()));
        let refused = failure(open(&s, |o| o.executor = executor(Some(lost.signal()))).await);
        assert_contains(refused.message(), "Orrery's gate is gone");
        assert!(!s.peer().was_sent("environment/add"));
        assert!(!s.peer().was_sent("thread/start"));
    });
}

#[test]
fn stops_listening_for_the_gates_loss_once_closed() {
    local(async {
        let lost = AbortController::new();
        let s = scripted(gated(base()));
        let session = open(&s, |o| o.executor = executor(Some(lost.signal()))).await.unwrap();
        session.close().await.unwrap();
        let kills = s.peer().kills();
        lost.abort_default();
        settle().await;
        assert_eq!(s.peer().kills(), kills);
    });
}

#[test]
fn decides_a_command_ask_in_the_gates_environment_and_declines_one_in_codexs_own_unasked() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking(|_| {
            let asks = [CODEX_GATE_ENVIRONMENT, "local"];
            asks.map(|id| Ask::new(COMMAND_ASK, command(json!({ "environmentId": id }))))
                .into()
        });
        let s = scripted(gated(codex));
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "ask" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(
            answers.all(),
            [json!({ "decision": "accept" }), json!({ "decision": "decline" })]
        );
        assert_eq!(person.asked.len(), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_mcp_servers_and_codex_exec_server_url_before_anything_starts() {
    local(async {
        let s = scripted(gated(base()));
        let servers = agent(json!({ "mcpServers": [{ "name": "x", "command": "/bin/true", "args": [] }] }));
        let refused = open(&s, |o| o.agent = servers).await;
        assert_fails(refused.map(drop), reason("codex-gate-mcp"));
        let own = agent(json!({ "env": { "CODEX_EXEC_SERVER_URL": "ws://x/" } }));
        let refused = open(&s, |o| o.agent = own).await;
        assert_fails(refused.map(drop), reason("codex-exec-server-override"));
        let env = [("codex_exec_server_url".to_owned(), "ws://x/".to_owned())];
        let refused = open(&s, |o| o.env = Some(env.into())).await;
        assert_fails(refused.map(drop), reason("codex-exec-server-override"));
        assert!(s.spawns().is_empty());
    });
}

#[test]
fn refuses_a_fork_thread_fork_cannot_name_the_gates_environment() {
    // #1175
    local(async {
        let s = scripted(gated(base()));
        let refused = open(&s, |o| {
            o.fork = Some(CodexFork {
                session_id: "thr_src".to_owned(),
                at: "turn_1".to_owned(),
                source_cwd: String::new(),
                source_roots: Vec::new(),
                authorize: Rc::new(|_| Box::pin(async { Ok(()) })),
            });
        });
        assert_fails(refused.await.map(drop), reason("codex-gate-fork"));
        assert!(s.spawns().is_empty());
    });
}

#[test]
fn refuses_a_command_step_command_exec_would_run_on_codexs_own_executor_not_the_gate() {
    // #1180
    local(async {
        let ran = json!({ "exitCode": 0, "stdout": "", "stderr": "" });
        let s = scripted(gated(base()).with("command/exec", ran));
        let person = Person::new();
        let session = open(&s, |o| o.ask_permission = person.says("accept")).await.unwrap();
        let runner = session.command_runner().unwrap();
        let refused = runner
            .run_command(&["true".to_owned()], CommandOptions::default())
            .await;
        assert_fails(
            refused,
            json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-gate-command" } }),
        );
        // Refused before Orrery's policy is asked and before anything reaches Codex.
        assert!(person.asked.is_empty());
        assert!(!s.peer().was_sent("command/exec"));
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_the_route_on_an_ssh_host_the_gate_listens_on_this_machines_loopback() {
    // #1166
    local(async {
        let mut spec = SshSpec::new("build-box".to_owned(), "build-box.invalid".to_owned());
        spec.ssh_binary = "/bin/false".to_owned();
        let mut options = options(Rc::new(SshHost::new(spec, SshHostOptions::default())));
        options.executor = executor(None);
        let refused = open_codex_app_server_session(options).await;
        assert_fails(
            refused.map(drop),
            json!({ "details": { "reason": "codex-gate-remote", "host": "build-box" } }),
        );
    });
}
