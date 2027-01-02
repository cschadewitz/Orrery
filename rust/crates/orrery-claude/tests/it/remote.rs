//! Claude Code on an SSH host through the Claude Agent SDK (#1130): the SDK and the bridge stay here, only
//! `claude` runs there, started over the host's SSH configuration. From
//! packages/agents/test/claude-sdk-remote-1130.test.ts.
//!
//! `ssh` here is a stand-in ([`machine`]) that runs the remote command line with the local shell. `claude` there
//! is the SDK stand-in (fixtures/claude-sdk-stand-in.mjs) behind a script that also answers `--version` and
//! `auth status`, so no account and no model are involved. The tests read `/proc`, as the shell on the host does,
//! so they are for Linux only.

pub mod machine;
mod script;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortSignal, ErrorCode, Promise, Resolver, json, silent_logger};
use orrery_claude::attestation::ClaudeSdkRuntimeAttestation;
use orrery_claude::launch::Env;
use orrery_claude::permission_bridge::{
    ClaudeSdkLiveTurn, ClaudeSdkPermissionBridge, ClaudeSdkPermissionBridgeOptions,
};
use orrery_claude::remote::{ClaudeSdkRemoteStop, claude_sdk_ssh_preflight};
use orrery_claude::session::ClaudeSdkSessionOptions;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::AgentSession;
use orrery_contracts::agents::model::{PermissionDecision, PermissionPolicy};
use orrery_js::json::from_value;
use orrery_js::regexp;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;
use serde_json::Value;
use tokio::time::sleep;

use self::machine::*;
use crate::stand::{Stand, begin, fails_as, on_stand, turn};
use crate::support::{TempDir, agent, env};

/// A test over sessions here and a machine that `claude` runs on. The machine is switched off after the last
/// session is closed.
fn over_ssh(test: impl AsyncFnOnce(&Stand, &Machine)) {
    let machine = Machine::new();
    run_within(TEST, on_stand(async |s| test(s, &machine).await));
}

fn claude_on(m: &Machine) -> Remote {
    m.remote(agent(json!({ "command": "claude" })))
}

/// A session on a machine where the person is signed in; the stand-in runs with `extra`.
async fn open_with(
    s: &Stand,
    m: &Machine,
    extra: &[(&str, &str)],
    change: impl FnOnce(&mut ClaudeSdkSessionOptions),
) -> Rc<dyn AgentSession> {
    m.install_claude(SIGNED_IN);
    claude_on(m).try_open(s, extra, change).await.expect("a session")
}

async fn open(s: &Stand, m: &Machine, extra: &[(&str, &str)]) -> Rc<dyn AgentSession> {
    open_with(s, m, extra, |_| {}).await
}

#[test]
fn asks_that_machines_claude_for_its_version_and_sign_in_over_the_hosts_ssh() {
    on_machine(async |m| {
        m.install_claude(SIGNED_IN);
        let run = env([("ORRERY_RUN", "r")]);
        let remote = claude_on(m);
        let preflight = claude_sdk_ssh_preflight(remote.preflight(run.clone())).await.unwrap();
        assert_eq!(preflight.executable, "claude");
        assert_eq!(preflight.probe.version, "2.1.358");
        assert_eq!(preflight.env, run);
        let lines = m.ssh_log();
        assert_eq!(lines.len(), 2);
        for line in lines {
            let asked = regexp!(r"^-T -o BatchMode=yes .*build-box\.invalid -- bash -c ");
            assert!(asked.test(&line), "{line}");
        }
    });
}

#[test]
fn refuses_a_claude_that_is_not_signed_in_there_with_guidance_that_names_the_host() {
    on_machine(async |m| {
        m.install_claude(SIGNED_OUT);
        let refused = claude_sdk_ssh_preflight(claude_on(m).preflight(Env::new())).await;
        let error = refused.unwrap_err();
        assert!(error.message().contains("claude auth login"), "{error:?}");
        assert!(error.message().contains("build-box"), "{error:?}");
    });
}

#[test]
fn refuses_a_host_without_claude_naming_the_host() {
    on_machine(async |m| {
        let refused = claude_sdk_ssh_preflight(claude_on(m).preflight(Env::new())).await;
        let error = refused.unwrap_err();
        let says = "--version on host build-box exited with 127";
        assert!(error.message().contains(says), "{error:?}");
    });
}

#[test]
fn runs_a_turn_with_claude_started_there_in_that_directory_with_none_of_the_daemons_environment() {
    // A test cannot change its own environment, so what must not cross is a variable Cargo sets.
    const DAEMONS_OWN: &str = "CARGO_PKG_NAME";
    assert!(std::env::var(DAEMONS_OWN).is_ok());
    over_ssh(async |s, m| {
        let session = open(s, m, &[]).await;
        assert_eq!(turn(&session, "hello").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(s.logged(LOG, "cwd"), [json!(m.workspace())]);
        assert!(s.argv(LOG)[0].iter().any(|arg| arg == "--permission-mode=default"));
        let there = &s.logged(LOG, "env")[0];
        assert_eq!(there.get(DAEMONS_OWN), None);
        // The SDK's own variables cross; the session's environment is what Orrery set.
        assert_eq!(there["STAND_IN_LOG"], json!(s.dir.join(LOG)));
        assert_eq!(m.ssh_log().len(), 3);
        // Each `ssh` leads a session of its own, out of reach of a signal to the daemon's terminal.
        assert_eq!(m.read("leads.log"), "0\n0\n0\n");
    });
}

#[test]
fn close_stops_claude_there_and_leaves_what_it_started_also_when_it_ignores_the_end_of_its_input() {
    for stubborn in [&[][..], &[("STAND_IN_STUBBORN", "1")]] {
        over_ssh(async |s, m| {
            let env = [stubborn, &[("STAND_IN_DESCENDANT", "1")]].concat();
            let session = open_with(s, m, &env, |o| o.exit_grace_ms = 300).await;
            turn(&session, "hello").await.unwrap();
            let pids = started(s).await;
            session.close().await.unwrap();
            // Closed means stopped there: no waiting after close.
            assert_eq!(pids.map(runs), [false, true]);
            session.terminated().unwrap().await.unwrap();
            // Long enough for the host's own processes of this launch to have ended too.
            sleep(Duration::from_millis(1500)).await;
            assert!(runs(pids[1]));
        });
    }
}

#[test]
fn a_session_that_fails_takes_what_claude_started_there_with_it() {
    over_ssh(async |s, m| {
        let session = open(s, m, &[("STAND_IN_DESCENDANT", "1")]).await;
        turn(&session, "hello").await.unwrap();
        let pids = started(s).await;
        assert!(turn(&session, "die").await.is_err());
        session.terminated().unwrap().await.unwrap();
        assert_eq!(pids.map(runs), [false, false]);
    });
}

#[test]
fn a_claude_that_does_not_end_a_cancelled_turn_is_stopped_there_with_what_it_started() {
    over_ssh(async |s, m| {
        let env = [("STAND_IN_STUBBORN", "1"), ("STAND_IN_DESCENDANT", "1")];
        let session = open_with(s, m, &env, |o| {
            o.agent.cancel_grace_ms = 200;
            o.exit_grace_ms = 300;
        })
        .await;
        let wedged = begin(&session, "wedge");
        let pids = started(s).await;
        sleep(Duration::from_millis(200)).await;
        session.cancel().await.unwrap();
        assert!(wedged.await.is_err());
        session.terminated().unwrap().await.unwrap();
        assert_eq!(pids.map(runs), [false, false]);
    });
}

/// A model change Claude Code never answers fails once the close has ended its stream, and cannot be undone: that
/// asks for the full stop while the normal close still waits for the host's word on its own.
#[test]
fn a_full_stop_asked_for_while_a_normal_close_is_confirmed_is_the_one_both_wait_for() {
    for refused in [false, true] {
        over_ssh(async |s, m| {
            let stops: Rc<RefCell<Vec<(bool, Resolver<ClaudeSdkRemoteStop>)>>> = Rc::default();
            let real: Rc<RefCell<Option<Rc<dyn Fn(bool) -> Promise<ClaudeSdkRemoteStop>>>>> = Rc::default();
            let env = [("STAND_IN_STUBBORN", "1"), ("STAND_IN_HOLD_SET_MODEL", "1")];
            let session = open_with(s, m, &env, |o| {
                o.exit_grace_ms = 300;
                let remote = o.remote.as_mut().unwrap();
                let held = stops.clone();
                let stop = Rc::new(move |everything| {
                    let (outcome, over) = Promise::with_resolver();
                    held.borrow_mut().push((everything, over));
                    outcome
                });
                real.replace(Some(std::mem::replace(&mut remote.stop, stop)));
            })
            .await;
            session.set_config_option("effort", "max".into()).await.unwrap();
            // sonnet does not take max: the effort goes back first, then the model is asked for.
            let change = Promise::spawn({
                let session = session.clone();
                async move { session.set_config_option("model", "sonnet".into()).await.map(drop) }
            });
            until_within(WAIT, || !s.logged(LOG, "heldModel").is_empty()).await;
            let closed = Promise::spawn({
                let session = session.clone();
                async move { session.close().await }
            });
            let terminated = session.terminated().unwrap();
            fails_as(change.await, ErrorCode::AgentTransport, "refused to undo it");
            let asked = || stops.borrow().iter().map(|(all, _)| *all).collect::<Vec<_>>();
            until_within(WAIT, || asked().len() == 2).await;
            assert_eq!(asked(), [false, true]);

            // Claude Code alone is confirmed gone: that says nothing of what it started.
            stops.borrow()[0].1.resolve(Ok(()));
            sleep(Duration::from_millis(200)).await;
            assert_eq!([closed.is_settled(), terminated.is_settled()], [false, false]);

            stops.borrow()[1]
                .1
                .resolve(if refused { Err("unreachable".to_owned()) } else { Ok(()) });
            for outcome in [closed.await, terminated.await] {
                if refused {
                    fails_as(
                        outcome,
                        ErrorCode::AgentTransport,
                        "could not confirm that Claude Code stopped",
                    );
                } else {
                    outcome.unwrap();
                }
            }
            assert_eq!(asked(), [false, true]);
            let really_stop = real.take().unwrap();
            really_stop(true).await.unwrap();
        });
    }
}

#[test]
fn reports_a_stop_it_cannot_confirm_rather_than_closure_when_the_host_cannot_be_reached_for_it() {
    over_ssh(async |s, m| {
        let session = open(s, m, &[]).await;
        turn(&session, "hello").await.unwrap();
        m.dir().write("no-stop", "");
        let says = "could not confirm that Claude Code stopped on host build-box";
        let closing = fails_as(session.close().await, ErrorCode::AgentTransport, says);
        assert_includes(
            &json!(closing.details()),
            json!({ "reason": "remote-cleanup-unconfirmed", "host": "build-box" }),
        );
        let terminated = session.terminated().unwrap().await;
        fails_as(terminated, ErrorCode::AgentTransport, says);
    });
}

#[test]
fn refuses_to_attest_a_claude_on_another_machine_so_a_required_attestation_refuses_the_session() {
    over_ssh(async |s, m| {
        m.install_claude(SIGNED_IN);
        let error = s
            .refused(&[], |o| {
                o.preflight.executable = "claude".into();
                o.preflight.env = Env::new();
                claude_on(m).place(o);
                o.runtime_attestation.required = true;
            })
            .await;
        let says = "runs on host build-box, where Orrery cannot attest it";
        fails_as::<()>(Err(error), ErrorCode::NotSupported, says);
        // Nothing was started.
        assert!(m.ssh_log().is_empty());
    });
}

#[test]
fn reports_an_unattested_result_when_attestation_is_not_required() {
    over_ssh(async |s, m| {
        let results = Rc::new(RefCell::new(Vec::new()));
        let told = results.clone();
        open_with(s, m, &[], |o| {
            o.runtime_attestation.on_result = Some(Rc::new(move |result| told.borrow_mut().push(result.clone())));
        })
        .await;
        orrery_testkit::until(|| !results.borrow().is_empty()).await;
        let unattested = ClaudeSdkRuntimeAttestation::Unverified {
            reason: "Claude Code runs on host build-box, where Orrery does not attest it".into(),
            sha256: None,
        };
        assert_eq!(*results.borrow(), [unattested]);
    });
}

/// What the `PreToolUse` hook answers a fetch that the policy allows, called from the workspace.
async fn hook_answer(workspace: &str, remote_workspace: bool) -> Value {
    let live = Rc::new(|| {
        Some(ClaudeSdkLiveTurn {
            id: "turn-1".into(),
            signal: AbortSignal::never(),
            step: None,
        })
    });
    let mut o = ClaudeSdkPermissionBridgeOptions::new("claude-sdk", "sess_x", workspace, live, silent_logger());
    let allow_fetch = PermissionPolicy {
        default: PermissionDecision::Ask,
        rules: from_value(json!([{ "match": { "kind": "fetch" }, "decision": "allow" }])).unwrap(),
        ..PermissionPolicy::default()
    };
    o.load_policy = Some(Rc::new(move || {
        let loaded = allow_fetch.clone();
        Box::pin(async move { Ok(loaded) })
    }));
    o.remote_workspace = remote_workspace;
    let call = json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "WebFetch",
        "tool_input": { "url": "https://example.com/a", "prompt": "p" },
        "tool_use_id": "t1",
        "cwd": workspace,
    });
    ClaudeSdkPermissionBridge::new(o).pre_tool_use(&call).await
}

#[test]
fn takes_no_call_to_run_inside_the_workspace_even_where_the_same_path_exists_on_orrerys_machine() {
    run_within(TEST, async {
        let here = TempDir::new();
        let local = hook_answer(here.path(), false).await;
        assert_ne!(local["hookSpecificOutput"]["permissionDecision"], "ask");
        assert_includes(
            &hook_answer(here.path(), true).await,
            json!({
                "hookSpecificOutput": {
                    "permissionDecision": "ask",
                    "permissionDecisionReason":
                        "This tool call runs outside the run's workspace, so no workspace grant covers it.",
                },
            }),
        );
    });
}
