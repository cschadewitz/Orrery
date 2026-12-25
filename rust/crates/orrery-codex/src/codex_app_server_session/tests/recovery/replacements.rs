//! What a restarted app-server is held to: the same checks as the one the session opened on.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{AbortSignal, ErrorCode, OrreryError, Promise, Resolver, Result};
use orrery_contracts::acp::StopReason;
use orrery_guards::codex_app_server_exec_gate::CodexAppServerExecutor;
use orrery_guards::codex_image::ImageIdentity;
use orrery_guards::native_tool_hook_session::{CodexAppServerAdmit, CodexAppServerHook};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use crate::codex_config_fixture::*;
use crate::start::start;

// the file it is, and its package

fn other_build() -> ImageIdentity {
    ImageIdentity {
        sha256: "0".repeat(64),
        ..pinned_image()
    }
}

#[test]
fn ends_the_session_without_starting_it_when_the_file_is_another_build_at_a_restart() {
    // #1162
    local(async {
        let s = servers(|_| serving());
        let checks = Rc::new(Cell::new(0));
        let counted = checks.clone();
        let session = crashed(&s, |o| {
            o.overrides.image_file = Some(Rc::new(move |_| {
                counted.set(counted.get() + 1);
                let image = if counted.get() == 1 {
                    pinned_image()
                } else {
                    other_build()
                };
                Box::pin(async move { Ok(image) })
            }));
        })
        .await;
        let error = failed(&session, "go").await;
        assert_has(
            &error_json(&error),
            json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-image-unverified" } }),
        );
        assert_eq!(checks.get(), 2);
        // Never started: the host was asked once, for the first process.
        assert_ended(&session, &s, &error, 1).await;
    });
}

/// A check held from its second call on, until it is let go.
struct HeldCheck {
    calls: Rc<Cell<usize>>,
    release: Resolver<()>,
}

/// The check, and what to wait for in each call.
fn held_check() -> (HeldCheck, impl Fn() -> Promise<()>) {
    let (gate, release) = Promise::with_resolver();
    let calls = Rc::new(Cell::new(0));
    let counted = calls.clone();
    let wait = move || {
        counted.set(counted.get() + 1);
        if counted.get() > 1 {
            gate.clone()
        } else {
            Promise::resolved(())
        }
    };
    (HeldCheck { calls, release }, wait)
}

/// A restart ended while its start is checked, the check set on the session by `hold`, starts
/// nothing.
async fn assert_starts_nothing<W: Fn() -> Promise<()> + 'static>(
    check: impl Fn() -> (HeldCheck, W),
    hold: impl Fn(&mut OpenCodexAppServerSessionOptions, W),
) {
    for close in [false, true] {
        let (check, wait) = check();
        let s = servers(|_| serving());
        let session = crashed(&s, |o| hold(o, wait)).await;
        let turn = prompt(&session, "go");
        settle().await;
        assert_eq!(check.calls.get(), 2);
        let ended = session.clone();
        let ending = start(async move {
            if close {
                ended.close().await
            } else {
                ended.cancel().await
            }
        });
        check.release.resolve(());
        ending.await.unwrap();
        if close {
            assert_fails(turn.await, json!({ "code": "RUN_STATE" }));
        } else {
            assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        }
        assert_eq!(s.spawns().len(), 1);
    }
}

#[test]
fn starts_nothing_when_a_restart_is_cancelled_or_closed_while_its_package_is_checked() {
    // #1286
    local(assert_starts_nothing(held_check, |o, wait| {
        o.overrides.package_check = Some(Rc::new(move |_| {
            let held = wait();
            Box::pin(async move {
                held.await;
                Ok(None)
            })
        }));
    }));
}

#[test]
fn starts_nothing_when_a_restart_is_cancelled_or_closed_while_its_file_is_checked() {
    // #1162
    local(assert_starts_nothing(held_check, |o, wait| {
        o.overrides.image_file = Some(Rc::new(move |_| {
            let held = wait();
            Box::pin(async move {
                held.await;
                Ok(pinned_image())
            })
        }));
    }));
}

/// The PATH fixed at the open (#1286). The TypeScript test changes the daemon's own PATH in
/// between, which nothing in a Rust process may do; what is left to show is that a restart is
/// checked with, and given, the very same one.
#[test]
fn checks_and_gives_a_restart_the_path_fixed_at_the_open() {
    local(async {
        let s = servers(|_| serving());
        let checked: Seen<Option<String>> = Seen::new();
        let seen = checked.clone();
        let session = crashed(&s, |o| {
            o.overrides.package_check = Some(Rc::new(move |about| {
                seen.push(about.path);
                Box::pin(async { Ok(None) })
            }));
        })
        .await;
        answered(&session, "go").await;
        let path = std::env::var("PATH").ok();
        assert_eq!(checked.all(), [path.clone(), path.clone()]);
        let given: Vec<_> = s.spawns().into_iter().map(|start| start.options.env.unwrap()).collect();
        assert_eq!(given.len(), 2);
        for env in given {
            assert_eq!(env.get("PATH").cloned(), path);
        }
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_when_a_restarted_process_does_not_run_the_checked_file() {
    // #1162
    local(async {
        let s = servers(|_| serving());
        let attested: Seen<Option<u32>> = Seen::new();
        let seen = attested.clone();
        let session = crashed(&s, |o| {
            o.overrides.image_digest = Some(Rc::new(move |pid| {
                seen.push(pid);
                let mut image = pinned_image();
                if pid != Some(4000) {
                    image.ino += 1;
                }
                Box::pin(async move { Ok(image) })
            }));
        })
        .await;
        let error = failed(&session, "go").await;
        assert_has(
            &error_json(&error),
            json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-image-unverified" } }),
        );
        assert_eq!(attested.all(), [Some(4000), Some(4001)]);
        assert!(s.proc(1).received().is_empty());
        assert!(s.proc(1).was_killed());
        assert_ended(&session, &s, &error, 2).await;
    });
}

// Orrery's hook (#1161)

/// [`serving`], running Orrery's hook.
fn hooked() -> Answers {
    let change = ConfigRead {
        policy: json!({}),
        config: json!({ "web_search": "disabled" }),
        ..ConfigRead::default()
    };
    serving()
        .with("config/read", config_read(change))
        .with("hooks/list", orrery_hook_listed())
}

fn hook(admit: CodexAppServerAdmit) -> Option<CodexAppServerHook> {
    Some(CodexAppServerHook {
        session_flags: Vec::new(),
        command: HOOK_COMMAND.to_owned(),
        admit,
    })
}

fn not_admitted(why: &str) -> Result<()> {
    Err(OrreryError::new(ErrorCode::NotSupported, why))
}

/// An admission held until the connection it belongs to is stopped.
async fn held_until_stopped(signal: AbortSignal) -> Result<()> {
    signal.wait().await;
    not_admitted("the session ended before Orrery's startup checks of the hook finished")
}

#[test]
fn ends_the_session_when_orrerys_hook_cannot_be_admitted_on_a_restarted_app_server() {
    local(async {
        let s = servers(|_| hooked());
        let admitted: Seen<Option<u32>> = Seen::new();
        let seen = admitted.clone();
        let session = crashed(&s, |o| {
            o.native_tool_hook = hook(Rc::new(move |pid, _| {
                seen.push(pid);
                Box::pin(async move {
                    if pid == Some(4000) {
                        return Ok(());
                    }
                    not_admitted("the hook did not block a call it must block")
                })
            }));
        })
        .await;
        let error = failed(&session, "go").await;
        assert_eq!(*error.code(), ErrorCode::NotSupported);
        assert_eq!(admitted.all(), [Some(4000), Some(4001)]);
        assert!(!s.proc(1).was_sent("thread/resume"));
        assert!(!s.proc(1).was_sent("turn/start"));
        assert_ended(&session, &s, &error, 2).await;
    });
}

#[test]
fn stops_a_held_hook_admission_on_a_restart_when_the_prompt_is_cancelled_or_the_session_closes() {
    local(async {
        for close in [false, true] {
            let s = servers(|_| hooked());
            let admitted: Seen<Option<u32>> = Seen::new();
            let held: Rc<RefCell<Option<AbortSignal>>> = Rc::default();
            let (seen, holding) = (admitted.clone(), held.clone());
            let session = crashed(&s, |o| {
                o.native_tool_hook = hook(Rc::new(move |pid, signal| {
                    seen.push(pid);
                    if pid != Some(4001) {
                        return Box::pin(async { Ok(()) });
                    }
                    let signal = signal.expect("a signal");
                    *holding.borrow_mut() = Some(signal.clone());
                    Box::pin(held_until_stopped(signal))
                }));
            })
            .await;
            let turn = prompt(&session, "go");
            settle().await;
            assert_eq!(admitted.all(), [Some(4000), Some(4001)]);
            let signal = held.borrow().clone().expect("a held admission");
            assert!(!signal.aborted());
            if close {
                session.close().await.unwrap();
                assert_fails(turn.await, json!({ "code": "RUN_STATE" }));
            } else {
                session.cancel().await.unwrap();
                // The caller's own outcome, not a refusal of the hook, and the session lives on.
                assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
            }
            assert!(signal.aborted());
            assert!(!s.proc(1).was_sent("thread/resume"));
            assert!(!s.proc(1).was_sent("turn/start"));
            assert!(s.proc(1).was_killed());
            if !close {
                // A cancel is not a hook refusal: the next prompt restarts again.
                answered(&session, "again").await;
                session.close().await.unwrap();
            }
        }
    });
}

#[test]
fn stops_a_held_hook_admission_when_the_opening_app_server_exits() {
    local(async {
        let s = servers(|_| hooked());
        let held: Rc<RefCell<Option<AbortSignal>>> = Rc::default();
        let (host, holding) = (s.clone(), held.clone());
        let opening = start(async move {
            let opened = opened(&host, |o| {
                o.native_tool_hook = hook(Rc::new(move |_, signal| {
                    let signal = signal.expect("a signal");
                    *holding.borrow_mut() = Some(signal.clone());
                    Box::pin(held_until_stopped(signal))
                }));
            });
            opened.await.map(drop)
        });
        // The check starts once the config answers are in, which a loaded machine can stretch past one settle().
        until(|| held.borrow().is_some()).await;
        let signal = held.borrow().clone().unwrap();
        assert!(!signal.aborted());
        s.proc(0).crash();
        let error = failure(opening.await);
        assert!(signal.aborted());
        // The process ended: reported as Codex exiting, not as the hook refused.
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        assert!(!s.proc(0).was_sent("thread/start"));
    });
}

// its config and thread

#[test]
fn refuses_a_restart_whose_resumed_thread_is_not_what_orrery_asked_for_and_counts_it() {
    local(async {
        let auto = json!({ "approvalsReviewer": "auto_review" });
        let s = replaced(move |codex| codex.with("thread/resume", thread_of("thr_1", auto.clone())));
        let session = crashed(&s, |_| {}).await;
        let error = failed(&session, "go").await;
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        assert_contains(error.message(), "could not restart the Codex app-server: ");
        assert_contains(error.message(), r#"approvals reviewer "auto_review""#);
        assert!(s.proc(1).was_killed());
        assert!(!s.proc(1).was_sent("turn/start"));
        // the next prompt tries again, with a third app-server
        answered(&session, "again").await;
        assert_eq!(s.spawns().len(), 3);
        session.close().await.unwrap();
    });
}

#[test]
fn stops_the_session_rather_than_retrying_when_the_replacements_config_no_longer_holds() {
    // #1160
    local(async {
        let s = replaced(|codex| {
            let change = ConfigRead {
                config: json!({ "sandbox_mode": "danger-full-access" }),
                ..ConfigRead::default()
            };
            codex.with("config/read", config_read(change))
        });
        let session = crashed(&s, |_| {}).await;
        let error = failed(&session, "go").await;
        assert_eq!(*error.code(), ErrorCode::NotSupported);
        assert_contains(
            error.message(),
            r#"Codex would run with sandbox_mode = "danger-full-access""#,
        );
        assert!(!s.proc(1).was_sent("thread/resume"));
        assert!(s.proc(1).was_killed());
        assert_ended(&session, &s, &error, 2).await;
    });
}

#[test]
fn ends_a_prompt_cancelled_during_the_replacements_config_reads_as_cancelled_and_a_later_prompt_restarts() {
    local(async {
        for stall in CHECKS {
            // the replacement stalls in its first check (before the resume)
            let s = replaced(move |codex| codex.silent(stall));
            let session = crashed(&s, |o| o.request_timeout_ms = Some(60_000)).await;
            let turn = prompt(&session, "go");
            until(|| s.procs().get(1).is_some_and(|proc| proc.was_sent(stall))).await;
            session.cancel().await.unwrap();
            assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
            assert!(s.proc(1).was_killed());
            // not broken: the next prompt starts a third app-server and runs
            answered(&session, "again").await;
            assert_eq!(s.spawns().len(), 3);
            session.close().await.unwrap();
        }
    });
}

#[test]
fn stops_the_session_when_the_resumed_thread_comes_back_with_another_sandbox() {
    local(async {
        let read_only = json!({ "sandbox": { "type": "readOnly", "networkAccess": false } });
        let s = replaced(move |codex| {
            let read_only = read_only.clone();
            codex.on("thread/resume", move |request, _| {
                let mut thread = resumed(request, json!({}));
                thread["sandbox"] = read_only["sandbox"].clone();
                Some(thread)
            })
        });
        let session = crashed(&s, |_| {}).await;
        let error = failed(&session, "go").await;
        assert_eq!(*error.code(), ErrorCode::NotSupported);
        assert_contains(error.message(), r#"resumed the thread with sandbox "readOnly""#);
        assert!(s.proc(1).was_killed());
        assert_ended(&session, &s, &error, 2).await;
    });
}

#[test]
fn stops_the_session_when_the_resumed_thread_could_write_a_path_orrery_protects() {
    const OVERLAPS: &str = "which overlaps Orrery's protected /tmp/orrery-1160-sidecar";
    let protect = |o: &mut OpenCodexAppServerSessionOptions| {
        o.protected_paths = vec!["/tmp/orrery-1160-sidecar".to_owned()];
    };
    local(async {
        // the open itself is refused: /tmp is writable in the scripted sandbox
        let s = servers(|_| serving());
        assert_contains(failure(opened(&s, protect).await).message(), OVERLAPS);
        let s = servers(|n| {
            if n > 0 {
                return serving();
            }
            let narrow = json!({ "excludeSlashTmp": true, "excludeTmpdirEnvVar": true });
            let sandbox = merged(write_sandbox(), narrow);
            serving().with("thread/start", thread_of("thr_1", json!({ "sandbox": sandbox })))
        });
        let session = crashed(&s, protect).await;
        let error = failed(&session, "go").await;
        assert_contains(error.message(), OVERLAPS);
        assert_ended(&session, &s, &error, 2).await;
    });
}

// its account (#1164)

fn chatgpt(user: &str) -> Value {
    json!({ "account": { "type": "chatgpt", "planType": "pro" }, "userId": user, "requiresOpenaiAuth": true })
}

fn account_updated(peer: &Proc) {
    peer.notify(
        "account/updated",
        json!({ "authMode": "chatgpt", "planType": "pro", "reason": null }),
    );
}

/// App-servers on one ChatGPT account until the cell says that it was switched, the replacement
/// answering as `replacement` changes it.
fn switching(replacement: impl Fn(Answers, Rc<Cell<bool>>) -> Answers + 'static) -> Rc<Scripted> {
    let switched = Rc::new(Cell::new(false));
    servers(move |n| {
        let now = switched.clone();
        let codex = serving().on("account/read", move |_, _| {
            Some(chatgpt(if now.get() { "u2" } else { "u1" }))
        });
        if n == 1 {
            replacement(codex, switched.clone())
        } else {
            codex
        }
    })
}

/// The next prompt fails as the replacement runs on another account.
async fn assert_account_switched(s: &Rc<Scripted>) {
    let session = crashed(s, |_| {}).await;
    let error = failed(&session, "go").await;
    assert_eq!(error.detail("reason"), Some(&json!("codex-account-switched")));
    assert_ended(&session, s, &error, 2).await;
}

#[test]
fn stops_the_session_when_the_replacement_runs_on_another_account() {
    local(async {
        let s = replaced(|codex| codex.with("account/read", chatgpt("u2")));
        assert_account_switched(&s).await;
        assert!(!s.proc(1).was_sent("thread/resume"));
    });
}

#[test]
fn stops_the_session_when_the_replacement_reports_another_account_while_it_resumes() {
    local(async {
        let s = switching(|codex, switched| {
            codex.on("thread/resume", move |request, peer| {
                switched.set(true);
                account_updated(peer);
                Some(resumed(request, json!({})))
            })
        });
        assert_account_switched(&s).await;
        assert!(!s.proc(1).was_sent("turn/start"));
    });
}

#[test]
fn reads_an_account_update_sent_during_the_replacements_config_checks_before_resuming_the_thread() {
    local(async {
        let s = switching(|codex, switched| {
            codex.on("config/read", move |_, peer| {
                if !switched.replace(true) {
                    account_updated(peer);
                }
                Some(config_read(ConfigRead::default()))
            })
        });
        assert_account_switched(&s).await;
        assert!(s.proc(1).was_sent("config/read"));
        assert!(!s.proc(1).was_sent("thread/resume"));
    });
}

/// `codex`, which says more right after its last answer before a turn: `hooks/list` for the resumed
/// thread.
fn after_last_answer(codex: Answers, then: impl Fn(&Rc<Proc>) + 'static) -> Answers {
    codex.on("hooks/list", move |request, peer| {
        if request["params"].get("threadId").is_none() {
            return Some(no_hooks());
        }
        // the answer and what follows arrive back to back
        peer.answer(request, no_hooks());
        then(peer);
        None
    })
}

#[test]
fn reads_an_account_update_sent_with_the_last_answer_before_the_replacement_takes_the_turn() {
    local(async {
        let s = switching(|codex, switched| {
            after_last_answer(codex, move |peer| {
                switched.set(true);
                account_updated(peer);
            })
        });
        assert_account_switched(&s).await;
        assert!(s.proc(1).was_sent("thread/resume"));
        assert!(!s.proc(1).was_sent("turn/start"));
    });
}

// a replacement Codex connects the thread to another environment (#1154)

fn foreign(peer: &Rc<Proc>) {
    peer.notify(
        "thread/environment/connected",
        json!({ "threadId": "thr_1", "environmentId": "devbox" }),
    );
}

/// The next prompt fails as the replacement's thread is not on this machine.
async fn assert_foreign(s: &Rc<Scripted>) {
    let session = crashed(s, |_| {}).await;
    let error = failed(&session, "go").await;
    assert_eq!(error.detail("reason"), Some(&json!("codex-foreign-environment")));
    assert!(!s.proc(1).was_sent("turn/start"));
    assert_ended(&session, s, &error, 2).await;
}

#[test]
fn a_replacement_connected_elsewhere_while_it_resumes_the_thread_is_sent_no_prompt() {
    local(async {
        let s = replaced(|codex| {
            codex.on("thread/resume", |request, peer| {
                foreign(peer);
                Some(resumed(request, json!({})))
            })
        });
        assert_foreign(&s).await;
        assert!(s.proc(1).was_sent("thread/resume"));
    });
}

#[test]
fn a_replacement_connected_elsewhere_before_it_resumes_the_thread_does_not_resume_it() {
    local(async {
        let s = replaced(|codex| {
            codex.on("account/read", |_, peer| {
                foreign(peer);
                Some(json!({ "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true }))
            })
        });
        assert_foreign(&s).await;
        assert!(!s.proc(1).was_sent("thread/resume"));
    });
}

#[test]
fn a_replacement_connected_elsewhere_with_its_last_answer_does_not_take_the_turn() {
    local(async {
        let s = replaced(|codex| after_last_answer(codex, foreign));
        assert_foreign(&s).await;
    });
}

// a restart on the exec gate route (#1171)

/// The thread, on the environment `environment_id` alone.
fn on_environment(environment_id: &str) -> Value {
    let environment = json!({ "environmentId": environment_id, "cwd": cwd(), "runtimeWorkspaceRoots": [cwd()] });
    json!({ "thread": { "id": "thr_1", "environments": [environment] } })
}

/// App-servers attached to the gate, the first of which exits during its turn, and the second
/// answering as `replacement` changes it.
fn gated(replacement: impl Fn(Answers) -> Answers + 'static) -> Rc<Scripted> {
    servers(move |n| {
        let codex = serving()
            .with("environment/add", json!({}))
            .with("environment/status", json!({ "status": "ready" }))
            .with("thread/start", thread_of("thr_1", on_environment("orrery-gate")))
            .on("thread/resume", |request, _| {
                Some(resumed(request, on_environment("orrery-gate")))
            });
        match n {
            0 => crashing(codex),
            _ => replacement(codex),
        }
    })
}

/// Open on the gate, and have the first turn fail as its app-server exits.
async fn crashed_on_the_gate(s: &Rc<Scripted>, ready_ms: u64) -> Rc<dyn AgentSession> {
    let session = opened(s, |o| {
        o.executor = Some(CodexAppServerExecutor {
            url: "ws://127.0.0.1:41000/".to_owned(),
            bearer_token: "T".repeat(43),
            lost: None,
        });
        o.overrides.executor_ready_ms = Some(ready_ms);
    })
    .await
    .unwrap();
    assert_eq!(failed(&session, "one").await.code().as_str(), "AGENT_TRANSPORT");
    session
}

#[test]
fn attaches_the_gate_to_the_replacement_before_it_resumes_the_thread_on_the_gate_alone() {
    local(async {
        let s = gated(|codex| codex);
        let session = crashed_on_the_gate(&s, 200).await;
        answered(&session, "two").await;
        let methods = s.proc(1).methods();
        let at = |method: &str| methods.iter().position(|sent| sent == method).expect("sent");
        assert!(at("environment/add") > at("account/read"));
        assert!(at("environment/status") < at("thread/resume"));
        assert_has(
            &s.proc(1).params("thread/resume"),
            json!({ "environments": [{ "environmentId": "orrery-gate", "cwd": cwd() }] }),
        );
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_when_the_replacement_cannot_attach_the_gate_resuming_nothing() {
    local(async {
        let s = gated(|codex| codex.with("environment/status", json!({ "status": "disconnected" })));
        let session = crashed_on_the_gate(&s, 50).await;
        for text in ["two", "three"] {
            assert_contains(failed(&session, text).await.message(), "not ready in time");
        }
        assert!(!s.proc(1).was_sent("thread/resume"));
        assert_eq!(s.spawns().len(), 2);
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_when_the_replacement_resumes_the_thread_on_another_environment() {
    local(async {
        let s = gated(|codex| {
            codex.on("thread/resume", |request, _| {
                Some(resumed(request, on_environment("local")))
            })
        });
        let session = crashed_on_the_gate(&s, 200).await;
        assert_contains(failed(&session, "two").await.message(), "not the gate's");
        assert!(!s.proc(1).was_sent("turn/start"));
        session.close().await.unwrap();
    });
}
