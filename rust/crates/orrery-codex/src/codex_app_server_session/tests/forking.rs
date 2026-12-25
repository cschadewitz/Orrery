//! Forking a thread and rewinding it (#1175).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, CommandOptions, ForkedFrom};
use orrery_js::json::{stringify, to_value};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_app_server_session::options::{AuthorizeCodexFork, CodexFork, CodexForkBoundary};
use crate::codex_config_fixture::write_sandbox;
use crate::codex_session_fixture::*;
use crate::start::start;

/// The turns a Codex keeps of each thread: each turn ends at once, and revert and fork act on them.
#[derive(Clone)]
struct Threads(Rc<RefCell<HashMap<String, Vec<String>>>>);

impl Threads {
    fn new() -> Self {
        let threads = Threads(Rc::default());
        threads.set("thr_1", &[]);
        threads.set("thr_src", &["t_a", "t_b", "t_c"]);
        threads
    }

    fn set(&self, thread: &str, turns: &[&str]) {
        let turns = turns.iter().map(|&turn| turn.to_owned()).collect();
        self.0.borrow_mut().insert(thread.to_owned(), turns);
    }

    fn of(&self, thread: &str) -> Vec<String> {
        self.0.borrow()[thread].clone()
    }

    fn add(&self, thread: &str, turn: &str) {
        self.0
            .borrow_mut()
            .get_mut(thread)
            .expect("the thread")
            .push(turn.to_owned());
    }

    /// The Codex that keeps them.
    fn codex(&self) -> Answers {
        let n = Cell::new(0);
        let (starts, lists, reverts, forks) = (self.clone(), self.clone(), self.clone(), self.clone());
        let id = |request: &Value, key: &str| request["params"][key].as_str().unwrap_or_default().to_owned();
        base()
            .on("turn/start", move |request, peer| {
                n.set(n.get() + 1);
                let (thread, turn_id) = (id(request, "threadId"), format!("turn_{}", n.get()));
                starts.add(&thread, &turn_id);
                let answer = in_progress(&turn_id);
                let peer = peer.clone();
                later(move || {
                    let turn = json!({ "id": turn_id, "status": "completed", "error": null });
                    peer.notify("turn/completed", json!({ "threadId": thread, "turn": turn }));
                });
                Some(answer)
            })
            .on("thread/turns/list", move |request, _| {
                let turns = lists.of(&id(request, "threadId"));
                let turns: Vec<_> = turns
                    .iter()
                    .map(|id| {
                        let said =
                            json!({ "type": "agentMessage", "id": format!("m_{id}"), "text": format!("said in {id}") });
                        json!({ "id": id, "items": [said] })
                    })
                    .collect();
                Some(json!({ "data": turns, "nextCursor": null }))
            })
            .on("thread/revert", move |request, _| {
                let (thread, before) = (id(request, "threadId"), id(request, "beforeTurnId"));
                let mut threads = reverts.0.borrow_mut();
                let turns = threads.get_mut(&thread).expect("the thread");
                turns.truncate(turns.iter().position(|turn| *turn == before).expect("the turn"));
                Some(json!({
                    "thread": { "id": thread },
                    "turnsBackwardsCursor": null,
                    "itemsBackwardsCursor": null,
                }))
            })
            .on("thread/fork", move |request, _| {
                let (source, last) = (forks.of(&id(request, "threadId")), id(request, "lastTurnId"));
                let kept = source
                    .iter()
                    .position(|turn| *turn == last)
                    .map_or(source.len(), |at| at + 1);
                forks
                    .0
                    .borrow_mut()
                    .insert("thr_fork".to_owned(), source[..kept].to_vec());
                Some(thread(json!({ "thread": { "id": "thr_fork" } })))
            })
    }
}

fn refusing(method: &'static str, why: &'static str) -> impl Fn(&Value, &Rc<Proc>) -> Option<Value> {
    move |request, peer| {
        assert_eq!(request["method"], method);
        peer.refuse(request, -32600, why);
        None
    }
}

const ELSEWHERE: &str = "/somewhere/else";

fn allowed() -> AuthorizeCodexFork {
    Rc::new(|_| Box::pin(async { Ok(()) }))
}

/// A fork of another session's thread, at its turn `t_b`.
fn source() -> CodexFork {
    CodexFork {
        session_id: "thr_src".to_owned(),
        at: "t_b".to_owned(),
        source_cwd: ELSEWHERE.to_owned(),
        source_roots: vec![ELSEWHERE.to_owned()],
        authorize: allowed(),
    }
}

/// Rewind to `at`: how many turns went.
async fn rewind(session: &Rc<dyn AgentSession>, at: Option<&str>) -> Result<i64> {
    session
        .conversation_rewind()
        .expect("a rewind")
        .rewind_conversation(at)
        .await
}

#[test]
fn reports_the_fork_point_none_before_a_turn_then_each_turns_id() {
    local(async {
        let s = scripted(Threads::new().codex());
        let session = open(&s, |_| {}).await.unwrap();
        assert!(session.forkable());
        assert_eq!(session.fork_point(), None);
        assert_eq!(session.forked_from(), None);
        for (text, id) in [("one", "turn_1"), ("two", "turn_2")] {
            let done = prompt(&session, text).await.unwrap();
            assert_eq!(done.fork_point.as_deref(), Some(id));
        }
        assert_eq!(session.fork_point().as_deref(), Some("turn_2"));
        session.close().await.unwrap();
    });
}

#[test]
fn rewinds_the_thread_to_a_fork_point_with_thread_revert_and_back_to_the_start() {
    local(async {
        let threads = Threads::new();
        let s = scripted(threads.codex());
        let session = open(&s, |_| {}).await.unwrap();
        prompt(&session, "one").await.unwrap();
        let start = session.fork_point();
        prompt(&session, "two").await.unwrap();
        prompt(&session, "three").await.unwrap();
        assert_eq!(rewind(&session, start.as_deref()).await.unwrap(), 2);
        assert_eq!(
            s.peer().params("thread/revert"),
            json!({ "threadId": "thr_1", "beforeTurnId": "turn_2" })
        );
        assert_eq!(threads.of("thr_1"), ["turn_1"]);
        assert_eq!(session.fork_point().as_deref(), Some("turn_1"));
        // Nothing after the point: nothing is sent.
        assert_eq!(rewind(&session, start.as_deref()).await.unwrap(), 0);
        assert_eq!(s.peer().count("thread/revert"), 1);
        assert_eq!(rewind(&session, None).await.unwrap(), 1);
        assert!(threads.of("thr_1").is_empty());
        assert_eq!(session.fork_point(), None);
        assert_fails(rewind(&session, Some("turn_9")).await, json!({ "code": "RUN_STATE" }));
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_to_rewind_while_a_turn_runs_and_takes_no_prompt_while_it_rewinds() {
    local(async {
        let threads = Threads::new();
        let turns = threads.clone();
        let s = scripted(threads.codex().on("turn/start", move |_, _| {
            turns.add("thr_1", "turn_1");
            Some(in_progress("turn_1"))
        }));
        let session = open(&s, |_| {}).await.unwrap();
        let running = prompt(&session, "one");
        started(&s.peer(), 1).await;
        assert_fails(rewind(&session, None).await, json!({ "code": "RUN_STATE" }));
        // A running turn is no fork point.
        assert_eq!(session.fork_point(), None);
        completed(&s.peer(), "turn_1");
        running.await.unwrap();
        let rewound = session.clone();
        let rewinding = start(async move { rewind(&rewound, None).await });
        assert_fails(prompt(&session, "two").await, json!({ "code": "RUN_STATE" }));
        // Nor a command step (#1180): nothing runs on a thread being rewound.
        let runner = session.command_runner().unwrap();
        let command = ["make".to_owned(), "test".to_owned()];
        let ran = runner.run_command(&command, CommandOptions::default()).await;
        assert_fails(ran, json!({ "code": "RUN_STATE" }));
        assert!(!s.peer().was_sent("command/exec"));
        assert_eq!(rewinding.await.unwrap(), 1);
        assert_eq!(s.peer().count("thread/revert"), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_the_history_when_codex_refuses_the_revert_and_stops_the_session_when_it_does_not_answer() {
    local(async {
        let refused = refusing("thread/revert", "turn not found");
        let s = scripted(Threads::new().codex().on("thread/revert", refused));
        let session = open(&s, |_| {}).await.unwrap();
        prompt(&session, "one").await.unwrap();
        assert_fails(rewind(&session, None).await, json!({ "code": "AGENT_PROTOCOL" }));
        assert_eq!(session.fork_point().as_deref(), Some("turn_1"));
        let next = prompt(&session, "two").await.unwrap();
        assert_eq!(next.stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();

        let s = scripted(Threads::new().codex().silent("thread/revert"));
        let quiet = open(&s, |o| o.request_timeout_ms = Some(200)).await.unwrap();
        prompt(&quiet, "one").await.unwrap();
        assert_fails(rewind(&quiet, None).await, json!({ "code": "AGENT_TRANSPORT" }));
        assert_fails(prompt(&quiet, "two").await, json!({ "code": "AGENT_TRANSPORT" }));
        quiet.close().await.unwrap();
    });
}

#[test]
fn stops_the_session_when_codexs_answer_or_the_history_read_back_does_not_show_the_rewind() {
    local(async {
        // The second answers as if it reverted, and keeps every turn.
        for reverted in ["thr_other", "thr_1"] {
            let answer = json!({ "thread": { "id": reverted } });
            let s = scripted(Threads::new().codex().with("thread/revert", answer));
            let session = open(&s, |_| {}).await.unwrap();
            prompt(&session, "one").await.unwrap();
            assert_fails(rewind(&session, None).await, json!({ "code": "AGENT_TRANSPORT" }));
            assert_fails(prompt(&session, "two").await, json!({ "code": "AGENT_TRANSPORT" }));
            session.close().await.unwrap();
        }
    });
}

#[test]
fn forks_a_thread_through_a_turn_in_the_forks_own_workspace_and_reports_where_it_came_from() {
    local(async {
        let threads = Threads::new();
        let s = scripted(threads.codex());
        let asked: Seen<CodexForkBoundary> = Seen::new();
        let updates: Seen<Value> = Seen::new();
        let (authorized, seen) = (asked.clone(), updates.clone());
        let session = open(&s, |o| {
            o.fork = Some(CodexFork {
                authorize: Rc::new(move |boundary| {
                    authorized.push(boundary);
                    Box::pin(async { Ok(()) })
                }),
                ..source()
            });
            o.on_update = Some(Rc::new(move |update| seen.push(to_value(&update.raw))));
        })
        .await
        .unwrap();
        // Asked for the fixed boundary before the start, before the copy and before publishing.
        let boundary = CodexForkBoundary {
            session_id: "thr_src".to_owned(),
            at: "t_b".to_owned(),
        };
        assert_eq!(asked.all(), vec![boundary; 3]);
        assert_has(
            &s.peer().params("thread/fork"),
            json!({
                "threadId": "thr_src",
                "lastTurnId": "t_b",
                "cwd": cwd(),
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": "workspace-write",
                "excludeTurns": true,
            }),
        );
        assert!(!s.peer().was_sent("thread/start"));
        // The shared history is replayed, once checked.
        let kinds: Vec<_> = updates.all().iter().map(|raw| raw["sessionUpdate"].clone()).collect();
        assert_eq!(kinds, ["agent_message_chunk", "agent_message_chunk"]);
        assert_eq!(session.acp_session_id(), "thr_fork");
        assert_eq!(
            session.forked_from(),
            Some(&ForkedFrom {
                session_id: "thr_src".to_owned(),
                at: Some("t_b".to_owned()),
            })
        );
        assert_eq!(session.fork_point().as_deref(), Some("t_b"));
        assert_eq!(session.workspace_roots(), Some(&[cwd()][..]));
        prompt(&session, "go on").await.unwrap();
        // The fork goes on alone: the source keeps its own turns.
        assert_eq!(threads.of("thr_fork"), ["t_a", "t_b", "turn_1"]);
        assert_eq!(threads.of("thr_src"), ["t_a", "t_b", "t_c"]);
        session.close().await.unwrap();
    });
}

/// A fork with no point at all, which the TypeScript also refuses here, is not a [`CodexFork`].
#[test]
fn refuses_a_fork_before_anything_starts_shared_or_unverified_workspace_unknown_roots_resume_no_authority() {
    let in_source = |cwd: String| CodexFork {
        source_cwd: cwd,
        ..source()
    };
    let with_roots = |roots: &[&str]| CodexFork {
        source_roots: roots.iter().map(|&root| root.to_owned()).collect(),
        ..source()
    };
    let here = cwd();
    let packages = Path::new(&here).join("packages").to_str().unwrap().to_owned();
    let parent = Path::new(&here).parent().unwrap().to_str().unwrap().to_owned();
    let denied: AuthorizeCodexFork = Rc::new(|_| {
        Box::pin(async {
            Err(OrreryError::new(
                ErrorCode::NotSupported,
                "the step has no grant for the source's secret",
            ))
        })
    });
    let cases = [
        (in_source(here.clone()), "shared-workspace"),
        (in_source(packages), "shared-workspace"),
        // A root the source could write beside its cwd counts as its workspace too.
        (
            with_roots(&[ELSEWHERE, &format!("{here}/../x")]),
            "unverified-workspace",
        ),
        (with_roots(&[ELSEWHERE, &parent]), "shared-workspace"),
        (in_source("relative/dir".to_owned()), "unverified-workspace"),
        (with_roots(&[]), "unknown-source-roots"),
        (source(), "resume-and-fork"),
        (
            CodexFork {
                session_id: " ".to_owned(),
                ..source()
            },
            "source-id",
        ),
        (
            CodexFork {
                at: " ".to_owned(),
                ..source()
            },
            "fork-point",
        ),
        (
            CodexFork {
                authorize: denied,
                ..source()
            },
            "history-authority",
        ),
    ];
    local(async {
        let s = scripted(Threads::new().codex());
        for (fork, refusal) in cases {
            let opened = open(&s, |o| {
                o.fork = Some(fork);
                o.resume_thread_id = (refusal == "resume-and-fork").then(|| "thr_src".to_owned());
            })
            .await;
            assert_fails(
                opened.map(drop),
                json!({ "code": "CONFIG_INVALID", "details": { "forkRefusal": refusal } }),
            );
        }
        assert!(s.spawns().is_empty());
    });
}

/// Calls `then` with the number of the call, and refuses the one it says no to.
fn authorizing(then: impl Fn(usize) -> bool + 'static) -> CodexFork {
    let calls = Cell::new(0);
    CodexFork {
        authorize: Rc::new(move |_| {
            calls.set(calls.get() + 1);
            let revoked = || OrreryError::new(ErrorCode::NotSupported, "grant revoked");
            let answer = then(calls.get()).then_some(()).ok_or_else(revoked);
            Box::pin(async move { answer })
        }),
        ..source()
    }
}

#[test]
fn holds_the_fork_when_authority_is_withdrawn_while_it_opens_and_copies_only_up_to_the_boundary_as_the_source_goes_on()
{
    local(async {
        // Withdrawn right before the copy: Codex is never asked to fork.
        for (refuse_at, fork_sent) in [(2, false), (3, true)] {
            let s = scripted(Threads::new().codex());
            let updates: Seen<Value> = Seen::new();
            let seen = updates.clone();
            let opened = open(&s, |o| {
                o.fork = Some(authorizing(move |call| call != refuse_at));
                o.on_update = Some(Rc::new(move |update| seen.push(to_value(&update.raw))));
            })
            .await;
            assert_fails(
                opened.map(drop),
                json!({ "code": "CONFIG_INVALID", "details": { "forkRefusal": "history-authority" } }),
            );
            assert_eq!(s.peer().was_sent("thread/fork"), fork_sent);
            assert!(updates.is_empty());
        }
        // The source takes another turn after the first check: the fork still ends at the boundary.
        let threads = Threads::new();
        let s = scripted(threads.codex());
        let updates: Seen<Value> = Seen::new();
        let (seen, source) = (updates.clone(), threads.clone());
        let session = open(&s, |o| {
            o.fork = Some(authorizing(move |call| {
                if call == 1 {
                    source.add("thr_src", "t_d");
                }
                true
            }));
            o.on_update = Some(Rc::new(move |update| seen.push(to_value(&update.raw))));
        })
        .await
        .unwrap();
        assert_eq!(threads.of("thr_fork"), ["t_a", "t_b"]);
        let said = stringify(&updates.all());
        assert!(!said.contains("t_c") && !said.contains("t_d"), "{said}");
        session.close().await.unwrap();
    });
}

#[test]
fn publishes_none_of_the_copied_history_when_the_fork_is_refused_after_codex_made_it() {
    /// A Codex whose fork keeps `turns`, answered with what `over` changes.
    fn forked(turns: &'static [&'static str], over: Value) -> Answers {
        let threads = Threads::new();
        threads.codex().on("thread/fork", move |_, _| {
            threads.set("thr_fork", turns);
            Some(thread(merged(json!({ "thread": { "id": "thr_fork" } }), over.clone())))
        })
    }
    let shared = merged(write_sandbox(), json!({ "writableRoots": [ELSEWHERE] }));
    let cases = [
        // Codex cannot fork.
        (
            Threads::new()
                .codex()
                .on("thread/fork", refusing("thread/fork", "thread not found")),
            json!({ "contextRecoveryReason": "load-failed" }),
        ),
        // The fork does not end at the turn asked for.
        (
            forked(&["t_a"], json!({})),
            json!({ "contextRecoveryReason": "load-failed" }),
        ),
        // Codex reports the fork can write a root of the source's.
        (
            forked(&["t_a", "t_b"], json!({ "sandbox": shared })),
            json!({ "forkRefusal": "shared-workspace" }),
        ),
    ];
    local(async {
        for (codex, details) in cases {
            let s = scripted(codex);
            let updates: Seen<Value> = Seen::new();
            let seen = updates.clone();
            let opened = open(&s, |o| {
                o.fork = Some(source());
                o.on_update = Some(Rc::new(move |update| seen.push(to_value(&update.raw))));
            })
            .await;
            assert_fails(opened.map(drop), json!({ "details": details }));
            assert!(updates.is_empty());
            assert!(!s.peer().was_sent("thread/start"));
        }
    });
}
