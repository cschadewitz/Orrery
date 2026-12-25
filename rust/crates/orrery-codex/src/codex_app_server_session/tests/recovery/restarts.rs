//! An app-server that exits, and the restart: when there is one, and what stops it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use orrery_base::child_process::Signal;
use orrery_base::{FakeClock, OrreryError, Promise, Resolver, Result};
use orrery_contracts::acp::StopReason;
use orrery_testkit::{Lines, local};
use pretty_assertions::assert_eq;
use serde_json::json;

use super::super::asking::*;
use super::*;
use crate::codex_app_server_session::options::{CodexRecoveryLimits, OnSecretValues};

#[test]
fn gives_the_restarted_thread_orrerys_mcp_servers_again_and_checks_what_it_runs() {
    // #1163
    local(async {
        let s = servers(|n| {
            if n == 0 {
                return crashing(serving());
            }
            let running = json!({ "data": [{ "name": "m" }, { "name": "extra" }], "nextCursor": null });
            serving().with("mcpServerStatus/list", running)
        });
        let session = opened(&s, |o| {
            o.agent = agent(json!({ "mcpServers": [{ "name": "m", "command": "/usr/bin/m" }] }));
        })
        .await
        .unwrap();
        assert_eq!(failed(&session, "one").await.code().as_str(), "AGENT_TRANSPORT");
        settle().await;
        // the replacement's thread runs a server Orrery did not configure: refused, never published
        assert_eq!(failed(&session, "two").await.code().as_str(), "AGENT_TRANSPORT");
        let server =
            json!({ "command": "/usr/bin/m", "args": [], "enabled": true, "default_tools_approval_mode": "prompt" });
        assert_eq!(
            s.proc(1).params("thread/resume")["config"],
            json!({ "mcp_servers": { "m": server } })
        );
        assert!(!s.proc(1).was_sent("turn/start"));
        session.close().await.unwrap();
    });
}

#[test]
fn fails_the_running_turn_and_the_next_prompt_restarts_it_on_the_same_thread_with_orrerys_policy() {
    local(async {
        // the first app-server exits during its turn
        let s = servers(|n| if n == 0 { crashing(serving()) } else { serving() });
        let session = opened(&s, |_| {}).await.unwrap();
        assert_eq!(failed(&session, "one").await.code().as_str(), "AGENT_TRANSPORT");
        answered(&session, "two").await;
        assert_eq!(s.spawns().len(), 2);
        let taken_over = s.proc(1);
        let expected = [
            &["initialize", "initialized", "account/read"][..],
            &CHECKS,
            &["thread/resume"],
            &CHECKS,
            &["mcpServerStatus/list", "turn/start"],
        ];
        assert_eq!(taken_over.methods(), expected.concat());
        assert_eq!(
            taken_over.params("thread/resume"),
            json!({
                "threadId": "thr_1",
                "cwd": cwd(),
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": "workspace-write",
                "model": "gpt-5.5",
                "excludeTurns": true,
            })
        );
        assert_eq!(taken_over.params("turn/start")["threadId"], "thr_1");
        assert_eq!(session.acp_session_id(), "thr_1");
        session.close().await.unwrap();
        assert_eq!(taken_over.methods().last().unwrap(), "thread/unsubscribe");
        assert!(taken_over.was_killed());
    });
}

#[test]
fn restarts_after_an_exit_between_turns_too() {
    local(async {
        let s = servers(|_| serving());
        let session = crashed(&s, |_| {}).await;
        answered(&session, "go").await;
        assert_eq!(s.spawns().len(), 2);
        session.close().await.unwrap();
    });
}

/// The TypeScript has no such test: it restarts Codex and starts the turn all the same (rust/DIFFERENCES.md).
#[test]
fn starts_no_turn_for_a_prompt_that_waited_for_the_account_when_the_app_server_exited() {
    local(async {
        let account = |user: &str| {
            json!({
                "account": { "type": "chatgpt", "email": "someone@example.com", "planType": "pro", "workspaceName": null },
                "userId": user,
                "requiresOpenaiAuth": true,
            })
        };
        let s = servers(move |_| {
            let reads = Cell::new(0);
            serving().on("account/read", move |_, _| {
                reads.set(reads.get() + 1);
                (reads.get() == 1).then(|| account("user-1"))
            })
        });
        let session = opened(&s, |_| {}).await.unwrap();
        s.proc(0).notify(
            "account/updated",
            json!({ "authMode": "chatgpt", "planType": "pro", "reason": null }),
        );
        settle().await;
        let waiting = prompt(&session, "one");
        settle().await;
        assert!(!s.proc(0).was_sent("turn/start"));
        s.proc(0).crash();
        assert_eq!(failure(waiting.await).code().as_str(), "AGENT_TRANSPORT");
        settle().await;
        assert_eq!(s.spawns().len(), 1);
        // The next prompt is the one that restarts it.
        answered(&session, "two").await;
        assert_eq!(s.spawns().len(), 2);
        assert_eq!(s.proc(1).count("turn/start"), 1);
        session.close().await.unwrap();
    });
}

/// A session whose restart waits out its backoff until the returned resolver says so.
async fn waiting(s: &Rc<Scripted>) -> (Rc<dyn AgentSession>, Resolver<()>) {
    let (held, release) = Promise::with_resolver();
    let session = crashed(s, |o| {
        o.recovery = CodexRecoveryLimits {
            backoff_ms: vec![100],
            ..CodexRecoveryLimits::default()
        };
        o.overrides.sleep = Some(Rc::new(move |_| Box::pin(held.clone())));
    })
    .await;
    (session, release)
}

#[test]
fn ends_a_prompt_cancelled_during_the_restart_as_cancelled_starting_no_turn_and_a_closed_session_restarts_nothing() {
    local(async {
        let s = servers(|_| serving());
        let (session, release) = waiting(&s).await;
        let turn = prompt(&session, "go");
        settle().await;
        session.cancel().await.unwrap();
        release.resolve(());
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        assert!(!s.procs().iter().any(|proc| proc.was_sent("turn/start")));

        let s = servers(|_| serving());
        let (session, release) = waiting(&s).await;
        let turn = prompt(&session, "go");
        settle().await;
        session.close().await.unwrap();
        release.resolve(());
        assert_fails(turn.await, json!({ "code": "RUN_STATE" }));
        assert_eq!(s.spawns().len(), 1);
    });
}

#[test]
fn does_not_start_a_second_app_server_while_the_one_whose_stdout_closed_cannot_be_seen_gone() {
    local(async {
        let s = hanging(0, |_| serving());
        let session = crashed(&s, |o| o.overrides.exit_grace_ms = Some(10)).await;
        let error = failed(&session, "go").await;
        assert_contains(
            error.message(),
            "could not be confirmed gone, so Orrery does not start another on its thread",
        );
        assert_eq!(s.proc(0).kills(), [Signal::TERM, Signal::KILL]);
        assert_ended(&session, &s, &error, 1).await;
    });
}

#[test]
fn stops_the_session_when_a_refused_replacement_cannot_be_seen_gone_starting_no_third_app_server() {
    local(async {
        let s = hanging(1, |n| {
            let auto = json!({ "approvalsReviewer": "auto_review" });
            match n {
                1 => serving().with("thread/resume", thread_of("thr_1", auto)),
                _ => serving(),
            }
        });
        let session = crashed(&s, |o| o.overrides.exit_grace_ms = Some(10)).await;
        let error = failed(&session, "go").await;
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        assert_contains(
            error.message(),
            "app-server Orrery was starting could not be confirmed gone",
        );
        assert_eq!(s.proc(1).kills(), [Signal::TERM, Signal::KILL]);
        assert_ended(&session, &s, &error, 2).await;
    });
}

/// The app-servers, where the first replacement never answers `method`.
fn stalled(method: &'static str) -> impl Fn(usize) -> Answers {
    move |n| if n == 1 { serving().silent(method) } else { serving() }
}

/// Wait until the replacement was sent `method`.
async fn reached(s: &Scripted, method: &str) {
    until(|| s.procs().get(1).is_some_and(|proc| proc.was_sent(method))).await;
}

#[test]
fn stops_the_session_when_a_replacement_cancelled_in_its_resume_cannot_be_seen_gone_starting_no_third_app_server() {
    local(async {
        let s = hanging(1, stalled("thread/resume"));
        let session = crashed(&s, |o| {
            o.request_timeout_ms = Some(60_000);
            o.overrides.exit_grace_ms = Some(10);
        })
        .await;
        let turn = prompt(&session, "go");
        reached(&s, "thread/resume").await;
        session.cancel().await.unwrap();
        let error = failure(turn.await);
        assert_contains(
            error.message(),
            "app-server Orrery was starting could not be confirmed gone",
        );
        assert_ended(&session, &s, &error, 2).await;
    });
}

#[test]
fn stops_a_replacement_stalled_in_its_handshake_when_the_session_closes_and_terminates_once_both_are_gone() {
    local(async {
        let s = servers(stalled("initialize"));
        let session = crashed(&s, |o| o.request_timeout_ms = Some(60_000)).await;
        let turn = prompt(&session, "go");
        reached(&s, "initialize").await;
        let at = Instant::now();
        session.close().await.unwrap();
        assert!(at.elapsed().as_millis() < 2_000);
        assert_fails(turn.await, json!({ "code": "RUN_STATE" }));
        assert!(s.proc(1).was_killed());
        session.terminated().unwrap().await.unwrap();
        assert_eq!(s.spawns().len(), 2);
    });
}

#[test]
fn stops_a_replacement_stalled_in_its_resume_when_the_prompt_is_cancelled_ends_it_cancelled_and_counts_no_crash() {
    local(async {
        let s = servers(stalled("thread/resume"));
        let session = crashed(&s, |o| {
            o.request_timeout_ms = Some(60_000);
            o.recovery.crash_limit = 2;
        })
        .await;
        let turn = prompt(&session, "go");
        reached(&s, "thread/resume").await;
        let at = Instant::now();
        session.cancel().await.unwrap();
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        assert!(at.elapsed().as_millis() < 2_000);
        assert!(s.proc(1).was_killed());
        assert!(!s.proc(1).was_sent("turn/start"));
        // one exit so far against a budget of two: the next prompt restarts and runs
        answered(&session, "again").await;
        assert_eq!(s.spawns().len(), 3);
        session.close().await.unwrap();
    });
}

/// A host whose app-servers are each started with a secret of their own.
fn with_secrets() -> Rc<Scripted> {
    scripted_each(|n| {
        let behavior = Behavior {
            secret: Some(format!("sk-orrery-sentinel-{n}")),
            ..Behavior::default()
        };
        (serving(), behavior)
    })
}

#[test]
fn keeps_the_sessions_secrets_out_of_what_it_logs_about_an_exit_or_a_refused_resume() {
    const SENTINEL: &str = "sk-orrery-1158-sentinel";
    local(async {
        let lines = Lines::new();
        let s = scripted_each(|_| {
            let codex = serving().on("thread/resume", |request, peer| {
                peer.refuse(request, -32600, &format!("no rollout for {SENTINEL}"));
                None
            });
            let behavior = Behavior {
                secret: Some(SENTINEL.to_owned()),
                stderr: format!("panicked with token {SENTINEL}"),
                ..Behavior::default()
            };
            (codex, behavior)
        });
        let session = crashed(&s, |o| {
            o.logger = Some(lines.clone());
            o.resume_thread_id = Some("thr_old".to_owned());
        })
        .await;
        session.close().await.unwrap();
        let logged = format!("{:?}", lines.all());
        for said in [
            "Codex could not resume the thread",
            "Codex app-server exited",
            "panicked with token",
        ] {
            assert_contains(&logged, said);
        }
        assert!(!logged.contains(SENTINEL));
    });
}

#[test]
fn hands_each_app_servers_secret_values_to_the_run_before_orrery_sends_it_anything_a_restarted_one_included() {
    local(async {
        let s = with_secrets();
        let reported: Seen<(Vec<String>, usize)> = Seen::new();
        let (seen, host) = (reported.clone(), Rc::downgrade(&s));
        let session = crashed(&s, |o| {
            o.on_secret_values = Some(Rc::new(move |values| {
                let newest = host.upgrade().expect("the host").procs().pop().expect("a process");
                seen.push((values.to_vec(), newest.received().len()));
                Ok(())
            }));
        })
        .await;
        answered(&session, "go").await;
        let [first, second] = ["sk-orrery-sentinel-0", "sk-orrery-sentinel-1"].map(str::to_owned);
        assert_eq!(reported.all(), [(vec![first.clone()], 0), (vec![first, second], 0)]);
        session.close().await.unwrap();
    });
}

// a run that cannot take an app-server's secret values

/// Fails on its `n`th call.
fn failing_at(n: usize) -> Option<OnSecretValues> {
    let calls = Cell::new(0);
    Some(Rc::new(move |_| -> Result<()> {
        calls.set(calls.get() + 1);
        if calls.get() == n {
            return Err(OrreryError::plain("callback broke near sk-orrery-callback-sentinel"));
        }
        Ok(())
    }))
}

#[track_caller]
fn assert_sanitized(error: &OrreryError) {
    assert_has(
        &error_json(error),
        json!({ "details": { "reason": "codex-secret-redaction" } }),
    );
    assert!(!format!("{error:?}").contains("sk-orrery-callback-sentinel"));
}

#[test]
fn refuses_the_open_when_its_secret_values_cannot_be_taken_and_stops_the_process_before_it_is_sent_anything() {
    local(async {
        let s = with_secrets();
        let refused = opened(&s, |o| o.on_secret_values = failing_at(1)).await;
        assert_sanitized(&failure(refused));
        assert!(s.proc(0).received().is_empty());
        assert!(s.proc(0).was_killed());
    });
}

#[test]
fn stops_the_session_when_a_replacements_secret_values_cannot_be_taken() {
    local(async {
        let s = with_secrets();
        let session = crashed(&s, |o| o.on_secret_values = failing_at(2)).await;
        let error = failed(&session, "go").await;
        assert_sanitized(&error);
        assert!(s.proc(1).received().is_empty());
        assert!(s.proc(1).was_killed());
        assert_ended(&session, &s, &error, 2).await;
    });
}

/// The TypeScript test has the exit come with the ask, before anything can answer it. Here the ask
/// is with a person when its process goes, and is answered after.
#[test]
fn never_answers_an_ask_once_its_process_is_gone() {
    local(async {
        let (asked, person) = (Rc::new(Cell::new(0)), Promise::with_resolver());
        let (counted, (said, answer)) = (asked.clone(), person);
        let s = servers(|n| {
            if n > 0 {
                return serving();
            }
            serving().on("turn/start", |_, peer| {
                let peer = peer.clone();
                later(move || {
                    let ask = command(json!({ "turnId": "t0" }));
                    peer.say(json!({ "id": 99, "method": COMMAND_ASK, "params": ask }));
                });
                Some(in_progress("t0"))
            })
        });
        let session = opened(&s, |o| {
            o.agent = with_policy(json!({ "default": "ask" }));
            o.ask_permission = Some(Rc::new(move |_, _, _| {
                counted.set(counted.get() + 1);
                Box::pin(said.clone())
            }));
        })
        .await
        .unwrap();
        let turn = prompt(&session, "one");
        until(|| asked.get() == 1).await;
        s.proc(0).crash();
        assert_fails(turn.await, json!({ "code": "AGENT_TRANSPORT" }));
        answer.resolve(Ok(Some("accept".to_owned())));
        settle().await;
        assert_eq!(s.proc(0).reply(99), None);
        session.close().await.unwrap();
    });
}

/// When each app-server exits.
#[derive(Clone, Copy, PartialEq)]
enum Exits {
    DuringTheTurn,
    /// Before it says that the turn started.
    AskedForTheTurn,
    /// The first during its turn, each replacement as soon as the thread is resumed.
    OnceResumed,
}

/// Prompts four times a session whose every app-server exits: the failures.
async fn spent_budget(exits: Exits) -> Vec<String> {
    let s = servers(move |n| match exits {
        Exits::AskedForTheTurn => serving().on("turn/start", |_, peer| {
            peer.crash();
            None
        }),
        Exits::OnceResumed if n > 0 => serving().on("thread/resume", |request, peer| {
            let peer = peer.clone();
            later(move || peer.crash());
            Some(resumed(request, json!({})))
        }),
        Exits::OnceResumed | Exits::DuringTheTurn => crashing(serving()),
    });
    let slept: Rc<RefCell<Vec<u64>>> = Rc::default();
    let naps = slept.clone();
    let session = opened(&s, |o| {
        o.overrides.sleep = Some(Rc::new(move |ms| {
            naps.borrow_mut().push(ms);
            Box::pin(async {})
        }));
        o.recovery = CodexRecoveryLimits {
            crash_limit: 3,
            backoff_ms: vec![50, 100, 200],
            ..CodexRecoveryLimits::default()
        };
    })
    .await
    .unwrap();
    let mut failures = Vec::new();
    for n in 0..4 {
        failures.push(failed(&session, &format!("p{n}")).await.message().to_owned());
    }
    assert_eq!(*slept.borrow(), [50, 100]);
    let more = failed(&session, "more").await;
    assert_contains(more.message(), "Orrery stops the session");
    assert_eq!(s.spawns().len(), 3);
    session.close().await.unwrap();
    failures
}

#[test]
fn stops_the_session_after_the_crash_budget_waiting_the_backoff_before_each_restart() {
    const CLOSED: &str = "codex app-server connection closed";
    const SPENT: &str = "exited or failed to restart 3 times within 300s; Orrery stops the session";
    local(async {
        // the third exit fails its turn with the budget, and the session takes nothing more
        for exits in [Exits::DuringTheTurn, Exits::AskedForTheTurn] {
            let failures = spent_budget(exits).await;
            assert_eq!(failures[..2], [CLOSED; 2]);
            assert_contains(&failures[2], SPENT);
            assert_eq!(failures[3], failures[2]);
        }
        // so does the third when it comes before a turn
        let failures = spent_budget(Exits::OnceResumed).await;
        assert_eq!(failures[0], CLOSED);
        assert_contains(
            &failures[1],
            &format!("could not restart the Codex app-server: {CLOSED}"),
        );
        assert_contains(&failures[2], SPENT);
        assert_eq!(failures[3], failures[2]);
    });
}

#[test]
fn forgets_exits_older_than_the_window() {
    local(async {
        let clock = Rc::new(FakeClock::at(1_000_000));
        let s = servers(|_| serving());
        let session = opened(&s, |o| {
            o.clock = Some(clock.clone());
            o.recovery = CodexRecoveryLimits {
                crash_limit: 2,
                window_ms: 60_000,
                ..CodexRecoveryLimits::default()
            };
        })
        .await
        .unwrap();
        for n in 0..4 {
            s.proc(n).crash();
            settle().await;
            clock.advance(61_000);
            answered(&session, "go").await;
        }
        assert_eq!(s.spawns().len(), 5);
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_on_a_protocol_error_rather_than_restarting() {
    local(async {
        let s = servers(|_| {
            serving().on("turn/start", |_, peer| {
                let peer = peer.clone();
                later(move || peer.notify("turn/plan/updated", json!({ "threadId": "thr_1", "plan": "x" })));
                Some(in_progress("t"))
            })
        });
        let session = opened(&s, |_| {}).await.unwrap();
        for text in ["go", "again"] {
            assert_eq!(failed(&session, text).await.code().as_str(), "AGENT_PROTOCOL");
        }
        assert_eq!(s.spawns().len(), 1);
        session.close().await.unwrap();
    });
}
