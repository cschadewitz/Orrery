//! Opening a delegated session, following its run and bringing its report back. From the cases of
//! packages/cli/test/delegation-883.test.ts that need no second real daemon.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortSignal, ErrorCode, Json, OrreryError, Promise, json};
use orrery_contracts::acp::{PermissionOptionKind, StopReason};
use orrery_contracts::agents::{AgentSession, AskPermission, PromptOptions, TurnResult};
use orrery_delegation::daemon_session::{
    DELEGATION_METHODS, DelegationRefusalReason, records_origin, takes_bridge, takes_git_ref, takes_sensitive_vars,
};
use orrery_delegation::receipts::{DelegationReceiptOutcome as Outcome, DelegationReceiptState as State};
use orrery_model::AgentSpec;
use orrery_protocol::{HelloResult, PEERS_BRIDGE_METHODS};
use orrery_schema::Parse;
use orrery_testkit::{local, until};
use tokio::task::{JoinHandle, spawn_local};
use tokio::time::sleep;

use crate::member::refusal;
use crate::worker::{Fault, PRINCIPAL, Parent, Tunnel, Worker, agent, ask, binding, for_turn, notes};

pub fn prompt(session: &Rc<dyn AgentSession>, options: PromptOptions) -> JoinHandle<orrery_base::Result<TurnResult>> {
    let session = session.clone();
    spawn_local(async move { session.prompt("ignored".into(), options).await })
}

/// Answers every forwarded question with `option`, and keeps what was asked.
fn answering(option: &'static str) -> (AskPermission, Rc<RefCell<Vec<Json>>>) {
    let asked: Rc<RefCell<Vec<Json>>> = Rc::default();
    let seen = asked.clone();
    let ask: AskPermission = Rc::new(move |request, invocation, _| {
        assert!(invocation.is_some());
        seen.borrow_mut().push(json!(request));
        Box::pin(async move { Ok(Some(option.to_owned())) })
    });
    (ask, asked)
}

fn delegated(notes: &Rc<RefCell<Vec<String>>>) -> bool {
    notes.borrow().iter().any(|note| note.starts_with("Delegated to"))
}

#[test]
fn runs_a_step_as_a_run_on_the_worker_and_brings_its_report_back() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        assert_eq!(session.agent_id(), "remote");
        assert_eq!(session.host_id(), "local");
        assert_eq!(
            session.acp_session_id(),
            format!("orrery-daemon:direct:{}", session.id())
        );
        let notes = notes(&session);
        let done = session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!(done.stop_reason, StopReason::EndTurn);
        assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        assert_eq!(
            *notes.borrow(),
            [
                "Delegated to direct as run run_remote_1.\n",
                "direct: step write started.\n"
            ]
        );
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!(
            (receipt.state, receipt.outcome),
            (State::Settled, Some(Outcome::Succeeded))
        );
        assert_eq!(receipt.remote_run_id.as_deref(), Some("run_remote_1"));
        // Exactly what was asked for, in the TypeScript's order.
        let sent = worker.sent("runs.admit").remove(0);
        let scope = json!({ "workspaceId": crate::worker::WORKSPACE, "principalId": PRINCIPAL });
        assert_eq!(
            sent.to_string(),
            json!({
                "workflowId": "remote-task", "vars": { "prompt": "task run_1" }, "idempotencyKey": receipt.key,
                "expectedScope": scope,
            })
            .to_string()
        );

        // Asked again for a deliverable that is missing, it starts no second run.
        let mut again = parent.turn("run_1");
        again.follow_up = 1;
        let done = session.prompt("ignored".into(), for_turn(again)).await.unwrap();
        assert_eq!((done.stop_reason, done.duration_ms), (StopReason::EndTurn, 0));
        assert!(notes.borrow().last().unwrap().contains("direct is not asked again"));
        assert_eq!(worker.sent("runs.admit").len(), 1);
        session.close().await.unwrap();
        session.terminated().unwrap().await.unwrap();
        session.closed().await;
    });
}

#[test]
fn takes_workflow_steps_only_and_has_no_options() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        let error = session
            .prompt("hello".into(), PromptOptions::default())
            .await
            .unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        assert!(session.config_options().is_empty());
        let error = session.set_config_option("model", "x".into()).await.unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        // Nothing to cancel.
        session.cancel().await.unwrap();
        assert!(worker.made_no_run());
    });
}

#[test]
fn fails_the_step_with_what_its_run_failed_with() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.slow.set(true);
        let session = parent.open(&worker, "remote-task").await;
        let notes = notes(&session);
        let named = Rc::new(Cell::new(false));
        let any = named.clone();
        let _hearing = session.on_update(Box::new(move |event| {
            let told = event.summary.media.is_some() || event.summary.media_omitted.is_some();
            any.set(any.get() || told || !event.media.is_empty());
        }));
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| delegated(&notes)).await;
        worker.log(
            "run_remote_1",
            "step.failed",
            json!({ "stepRunId": "s", "willRetry": true, "error": { "code": "INTERNAL", "message": "no" } }),
        );
        // What the remote run kept is named by its own id, in its own store (#2536): the parent is not told.
        let media = json!([{
            "id": "med_01JF0000000000000000000000", "mediaType": "image/png", "size": 1, "contentHash": "0".repeat(64),
        }]);
        let omitted = json!([{ "reason": "tooLarge", "detail": "Left out." }]);
        let update = json!({
            "kind": "agent_message_chunk", "text": "Working on it", "media": media, "mediaOmitted": omitted,
        });
        worker.log(
            "run_remote_1",
            "agent.update",
            json!({ "stepRunId": "s", "sessionId": "sess_1", "update": update }),
        );
        worker.log("run_remote_1", "run.paused", json!({}));
        worker.end_run("run_remote_1", "failed");
        let error = running.await.unwrap().unwrap_err();
        assert!(error.is(ErrorCode::DelegatedRunFailed));
        assert_eq!(error.message(), "the remote run run_remote_1 on direct failed");
        assert_eq!(
            json!(error.details().unwrap()),
            json!({
                "profile": "direct", "remoteRunId": "run_remote_1", "outcome": "failed",
                "remoteError": { "code": "STEP_TIMEOUT", "message": "its agent timed out" },
            })
        );
        assert_eq!(
            notes.borrow()[2..],
            [
                "direct: a step failed and will be retried.\n",
                "Working on it",
                "direct: the run is waiting for an answer.\n",
            ]
        );
        assert!(!named.get());
        assert_eq!(parent.receipt("run_1").unwrap().outcome, Some(Outcome::Failed));

        // A retry is new work, under a key of its own.
        worker.slow.set(false);
        let mut retry = parent.turn("run_1");
        retry.attempt = 2;
        session.prompt("ignored".into(), for_turn(retry)).await.unwrap();
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.generation, receipt.outcome), (1, Some(Outcome::Succeeded)));
        assert_eq!(receipt.remote_run_id.as_deref(), Some("run_remote_2"));
        assert_ne!(worker.run("run_remote_1").admit["idempotencyKey"], json!(receipt.key));
    });
}

#[test]
fn forwards_a_gate_to_the_parent_and_sends_its_answer_back() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let (ask_permission, asked) = answering("ship");
        let session = parent
            .open_with(&worker, "remote-gated", |options| {
                options.ask_permission = Some(ask_permission)
            })
            .await
            .unwrap();
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        // Asked once, however often it was read.
        let asked = asked.take();
        assert_eq!(asked.len(), 1);
        let request = &asked[0];
        assert_eq!(request["sessionId"], session.acp_session_id());
        assert_eq!(
            request["toolCall"].to_string(),
            json!({
                "toolCallId": "remote:ask_of_run_remote_1", "title": "direct: Ship the report?", "kind": "other",
                "status": "pending",
                "rawInput": {
                    "remoteRunId": "run_remote_1", "remoteRequestId": "ask_of_run_remote_1", "kind": "decision",
                },
            })
            .to_string()
        );
        assert_eq!(
            request["options"],
            json!([
                { "optionId": "ship", "name": "Ship", "kind": PermissionOptionKind::AllowOnce },
                { "optionId": "hold", "name": "Hold", "kind": PermissionOptionKind::RejectOnce },
            ])
        );
        assert_eq!(
            worker.sent("inputs.answer"),
            [json!({
                "requestId": "ask_of_run_remote_1", "runId": "run_remote_1", "optionId": "ship", "resume": true,
            })]
        );
    });
}

// From packages/cli/test/delegation-lost-connection-2606.test.ts, with the refusals that decide nothing.
#[test]
fn sends_an_answer_again_until_the_worker_has_taken_it() {
    for fault in [
        Fault::Drop,
        Fault::LoseAnswer,
        Fault::Refuse("RUN_LEASED_ELSEWHERE", "busy"),
        Fault::Refuse("STORE_LOCK_TIMEOUT", "busy"),
    ] {
        local(async {
            let taken = matches!(fault, Fault::LoseAnswer);
            let (worker, parent) = (Worker::start(), Parent::new());
            worker.next("inputs.answer", fault);
            let (ask_permission, asked) = answering("ship");
            let session = parent
                .open_with(&worker, "remote-gated", |options| {
                    options.ask_permission = Some(ask_permission)
                })
                .await
                .unwrap();
            let turn = for_turn(parent.turn("run_1"));
            session.prompt("ignored".into(), turn).await.unwrap();
            assert_eq!(asked.borrow().len(), 1);
            let sent = worker.sent("inputs.answer");
            assert_eq!(sent.len(), if taken { 1 } else { 2 });
            assert!(sent.iter().all(|answer| *answer == sent[0]));
        });
    }
}

// An answer resumes the worker's run: none is sent once the turn cancels it, however late the parent gives it and
// whether or not the worker can be reached.
#[test]
fn sends_no_answer_once_it_cancels() {
    #[derive(Clone, Copy, PartialEq)]
    enum By {
        Signal,
        Cancel,
        Timeout,
    }
    for by in [By::Signal, By::Cancel, By::Timeout] {
        for (reachable, lost_before) in [(true, false), (false, false), (true, true)] {
            local(async {
                let (worker, parent) = (Worker::start(), Parent::new());
                let (answer, resolver) = Promise::<()>::with_resolver();
                let asked: Rc<RefCell<Option<AbortSignal>>> = Rc::default();
                let seen = asked.clone();
                let session = parent
                    .open_with(&worker, "remote-gated", |options| {
                        options.ask_permission = Some(Rc::new(move |_, invocation, _| {
                            *seen.borrow_mut() = Some(invocation.unwrap().signal);
                            let answer = answer.clone();
                            Box::pin(async move {
                                answer.await;
                                Ok(Some("ship".to_owned()))
                            })
                        }));
                    })
                    .await
                    .unwrap();
                worker.every("inputs.answer", Fault::Drop);
                // The cancel is not confirmed yet while the late answer comes.
                worker.every("runs.cancel", Fault::Drop);
                let stop = AbortController::new();
                let mut options = for_turn(parent.turn("run_1"));
                options.signal = Some(stop.signal());
                if by == By::Timeout {
                    options.timeout_ms = Some(300);
                }
                let running = prompt(&session, options);
                until(|| asked.borrow().is_some()).await;
                if lost_before {
                    resolver.resolve(());
                    until(|| !worker.sent("inputs.answer").is_empty()).await;
                }
                if !reachable {
                    worker.cut();
                }
                let cancelling = match by {
                    By::Signal => {
                        stop.abort_default();
                        None
                    }
                    By::Cancel => {
                        let session = session.clone();
                        Some(spawn_local(async move { session.cancel().await }))
                    }
                    By::Timeout => None,
                };
                until(|| asked.borrow().as_ref().unwrap().aborted()).await;
                let sent = worker.sent("inputs.answer").len();
                resolver.resolve(());
                sleep(Duration::from_millis(30)).await;
                worker.answers_again("inputs.answer");
                worker.answers_again("runs.cancel");
                worker.restore();
                let ended = running.await.unwrap();
                match by {
                    By::Timeout => assert!(ended.unwrap_err().is(ErrorCode::StepTimeout)),
                    _ => assert_eq!(ended.unwrap().stop_reason, StopReason::Cancelled),
                }
                if let Some(cancelling) = cancelling {
                    cancelling.await.unwrap().unwrap();
                }
                assert_eq!(worker.sent("inputs.answer").len(), sent);
                assert_eq!(worker.only_run().status, "cancelled");
            });
        }
    }
}

#[test]
fn sends_an_answer_that_was_refused_for_good_once() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.every("inputs.answer", Fault::Refuse("INPUT_INVALID", "no"));
        let (ask_permission, _) = answering("ship");
        let session = parent
            .open_with(&worker, "remote-gated", |options| {
                options.ask_permission = Some(ask_permission)
            })
            .await
            .unwrap();
        let notes = notes(&session);
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        let refused = "direct did not take the answer to \"Ship the report?\".\n";
        until(|| notes.borrow().iter().any(|note| note == refused)).await;
        let reads = worker.sent("inputs.list").len();
        until(|| worker.sent("inputs.list").len() > reads + 3).await;
        assert_eq!(worker.sent("inputs.answer").len(), 1);
        session.cancel().await.unwrap();
        running.await.unwrap().unwrap();
    });
}

#[test]
fn asks_a_question_later_whose_run_could_not_be_read() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.slow.set(true);
        *worker.children.borrow_mut() = [("run_child", "run_remote_1".to_owned())].into();
        *worker.asks.borrow_mut() = vec![ask("ask_child", "run_child", "From a child?")];
        worker.next("runs.get", Fault::Drop);
        let (ask_permission, asked) = answering("ship");
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.ask_permission = Some(ask_permission)
            })
            .await
            .unwrap();
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| !worker.sent("inputs.answer").is_empty()).await;
        worker.end_run("run_remote_1", "succeeded");
        running.await.unwrap().unwrap();
        assert_eq!(asked.borrow().len(), 1);
    });
}

#[test]
fn answers_only_questions_of_its_run_and_that_runs_children() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.slow.set(true);
        let (ask_permission, asked) = answering("ship");
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.ask_permission = Some(ask_permission)
            })
            .await
            .unwrap();
        let children = [("run_child", "run_remote_1"), ("run_other_child", "run_elsewhere")];
        *worker.children.borrow_mut() = children.map(|(child, parent)| (child, parent.to_owned())).into();
        *worker.asks.borrow_mut() = vec![
            ask("ask_child", "run_child", "From a child?"),
            ask("ask_unknown", "run_unknown", "From nobody?"),
        ];
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| !worker.sent("inputs.answer").is_empty()).await;
        // Read a few times more: the unknown run's question is neither asked nor asked for again.
        let reads = worker.sent("inputs.list").len();
        until(|| worker.sent("inputs.list").len() > reads + 3).await;
        assert_eq!(asked.borrow().len(), 1);
        assert_eq!(asked.borrow()[0]["toolCall"]["title"], "direct: From a child?");
        worker.end_run("run_remote_1", "succeeded");
        running.await.unwrap().unwrap();
        assert_eq!(worker.sent("inputs.answer").len(), 1);
    });
}

#[test]
fn cancels_the_run_when_the_parent_cannot_take_its_question() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent
            .open_with(&worker, "remote-gated", |options| {
                options.ask_permission = Some(Rc::new(|_, _, _| Box::pin(async { Err(OrreryError::plain("parked")) })));
            })
            .await
            .unwrap();
        let error = session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap_err();
        assert_eq!(error.message(), "parked");
        assert_eq!(worker.only_run().status, "cancelled");
        let reason = "the delegating step stopped on a forwarded question";
        assert_eq!(worker.sent("runs.cancel")[0]["reason"], reason);
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!(
            (receipt.state, receipt.outcome),
            (State::Settled, Some(Outcome::Cancelled))
        );
    });
}

#[test]
fn fails_with_the_question_that_stopped_it_whatever_another_comes_to_while_it_cancels() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.slow.set(true);
        *worker.children.borrow_mut() = [("run_child", "run_remote_1".to_owned())].into();
        *worker.asks.borrow_mut() = vec![
            ask("ask_first", "run_remote_1", "First?"),
            ask("ask_second", "run_child", "Second?"),
        ];
        let (cancelling, resolver) = Promise::<()>::with_resolver();
        worker.as_it_passes("runs.cancel", move || resolver.resolve(()));
        let session = parent
            .open_with(&worker, "remote-task", |options| {
                options.ask_permission = Some(Rc::new(move |request, _, _| {
                    let second = json!(request)["toolCall"]["title"] == "direct: Second?";
                    let cancelling = cancelling.clone();
                    Box::pin(async move {
                        if !second {
                            return Err(OrreryError::plain("the first question"));
                        }
                        cancelling.await;
                        Err(OrreryError::plain("the second question"))
                    })
                }));
            })
            .await
            .unwrap();
        let turn = for_turn(parent.turn("run_1"));
        let error = session.prompt("ignored".into(), turn).await.unwrap_err();
        assert_eq!(error.message(), "the first question");
        assert_eq!(worker.sent("runs.cancel").len(), 1);
    });
}

#[test]
fn says_where_to_answer_a_question_nobody_here_can_be_asked() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-gated").await;
        let notes = notes(&session);
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| notes.borrow().len() > 3).await;
        assert_eq!(
            *notes.borrow().last().unwrap(),
            "direct asks \"Ship the report?\"; answer it on that daemon.\n"
        );
        worker.end_run("run_remote_1", "succeeded");
        running.await.unwrap().unwrap();
    });
}

#[test]
fn cancels_the_remote_run_when_the_step_is_cancelled() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-gated").await;
        for (run_id, by_signal) in [("run_1", true), ("run_2", false)] {
            let abort = AbortController::new();
            let notes = notes(&session);
            let options = PromptOptions {
                signal: Some(abort.signal()),
                ..for_turn(parent.turn(run_id))
            };
            let running = prompt(&session, options);
            until(|| delegated(&notes)).await;
            match by_signal {
                true => abort.abort_default(),
                false => session.cancel().await.unwrap(),
            }
            assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
            let receipt = parent.receipt(run_id).unwrap();
            assert_eq!(
                (receipt.state, receipt.outcome),
                (State::Settled, Some(Outcome::Cancelled))
            );
            assert_eq!(
                worker.run(receipt.remote_run_id.as_deref().unwrap()).status,
                "cancelled"
            );
        }
        assert_eq!(worker.sent("runs.cancel").len(), 2);
    });
}

#[test]
fn cancels_a_run_that_outlives_the_turn() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-gated").await;
        let options = PromptOptions {
            timeout_ms: Some(30),
            ..for_turn(parent.turn("run_1"))
        };
        let error = session.prompt("ignored".into(), options).await.unwrap_err();
        assert!(error.is(ErrorCode::StepTimeout));
        assert_eq!(worker.sent("runs.cancel")[0]["reason"], "the delegating step timed out");
        assert_eq!(parent.receipt("run_1").unwrap().outcome, Some(Outcome::Cancelled));
    });
}

#[test]
fn reattaches_to_the_same_run_after_the_connection_drops() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.slow.set(true);
        let session = parent.open(&worker, "remote-task").await;
        let notes = notes(&session);
        let running = prompt(&session, for_turn(parent.turn("run_1")));
        until(|| delegated(&notes)).await;
        worker.cut();
        until(|| {
            notes
                .borrow()
                .iter()
                .any(|note| note.starts_with("Lost the connection"))
        })
        .await;
        worker.restore();
        until(|| notes.borrow().iter().any(|note| note.starts_with("Reattached"))).await;
        worker.end_run("run_remote_1", "succeeded");
        assert_eq!(running.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        let lost = notes.borrow().iter().filter(|note| note.starts_with("Lost")).count();
        assert_eq!(lost, 1);

        // The same turn again (a retried call after a lost answer) admits nothing new, and neither does a later
        // attempt of the step: the delegation's succeeded run is its result.
        for attempt in [1, 2] {
            let file = &parent.turn("run_1").deliverables[0].path;
            std::fs::remove_file(file).unwrap();
            let mut turn = parent.turn("run_1");
            turn.attempt = attempt;
            turn.step_run_id = format!("run_1_step{attempt}");
            session.prompt("ignored".into(), for_turn(turn)).await.unwrap();
            assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        }
        assert_eq!(worker.sent("runs.admit").len(), 1);
        let receipt = parent.receipt("run_1").unwrap();
        assert_eq!((receipt.state, receipt.generation), (State::Settled, 0));
    });
}

#[test]
fn keeps_a_seen_end_until_the_result_is_read() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        // The first read of the run's result is lost on the way.
        worker.next("runs.get", Fault::Drop);
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        // The end was read once, and only the result was asked for again.
        assert_eq!(worker.sent("runs.events").len(), 1);
    });
}

#[test]
fn reads_a_log_again_that_was_being_written() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        let notes = notes(&session);
        worker.next("runs.events", Fault::Refuse("RUN_STATE", "the log is being written"));
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert!(!notes.borrow().iter().any(|note| note.starts_with("Lost")));
        // Any other refusal ends the turn.
        worker.next("runs.events", Fault::Refuse("INTERNAL", "broken"));
        let error = session
            .prompt("ignored".into(), for_turn(parent.turn("run_2")))
            .await
            .unwrap_err();
        assert!(error.is(ErrorCode::AgentProtocol));
        assert_eq!(
            error.message(),
            "The remote daemon refused runs.events: runs.events: INTERNAL: broken"
        );
        assert_eq!(
            json!(error.details().unwrap()),
            json!({ "profile": "direct", "remoteCode": "INTERNAL" })
        );
    });
}

#[test]
fn reattaches_a_retried_step_to_the_run_its_earlier_attempt_started() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        // Attempt 1 admits a run that waits on a gate; then this daemon goes away.
        let first = parent.open(&worker, "remote-gated").await;
        let notes = notes(&first);
        let lost = prompt(&first, for_turn(parent.turn("run_1")));
        until(|| delegated(&notes)).await;
        first.close().await.unwrap();
        let error = lost.await.unwrap().unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport));
        assert_eq!(parent.receipt("run_1").unwrap().state, State::Admitted);

        // Attempt 2, from a new session that knows only the receipts on disk.
        let (ask_permission, asked) = answering("ship");
        let second = parent
            .open_with(&worker, "remote-gated", |options| {
                options.ask_permission = Some(ask_permission)
            })
            .await
            .unwrap();
        let mut turn = parent.turn("run_1");
        turn.attempt = 2;
        turn.step_run_id = "run_1_step2".to_owned();
        second.prompt("ignored".into(), for_turn(turn)).await.unwrap();
        assert_eq!(asked.borrow().len(), 1);
        assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        assert_eq!(worker.sent("runs.admit").len(), 1);
    });
}

#[test]
fn settles_an_admitted_run_that_ended_meanwhile_before_starting_over() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let first = parent.open(&worker, "remote-gated").await;
        let notes = notes(&first);
        let lost = prompt(&first, for_turn(parent.turn("run_1")));
        until(|| delegated(&notes)).await;
        first.close().await.unwrap();
        lost.await.unwrap().unwrap_err();
        worker.end_run("run_remote_1", "failed");

        let second = parent.open(&worker, "remote-gated").await;
        let again = prompt(&second, for_turn(parent.turn("run_1")));
        until(|| worker.runs.borrow().len() == 2).await;
        worker.end_run("run_remote_2", "succeeded");
        again.await.unwrap().unwrap();
        assert_eq!(parent.receipt("run_1").unwrap().generation, 1);
    });
}

#[test]
fn refuses_an_artifact_copy_that_does_not_match_its_record() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        std::fs::remove_file(&parent.turn("run_1").deliverables[0].path).unwrap();
        let listed = worker.sent("artifacts.get")[0]["artifactId"].clone();
        let honest = worker.artifact(listed.as_str().unwrap());
        let tampered = |change: &dyn Fn(&mut Json)| {
            let mut got = honest.clone();
            change(&mut got);
            got
        };
        for (got, why) in [
            // Same length, other bytes: only the digest can tell.
            (
                tampered(&|got| got["text"] = json!("Remote rep0rt for: task run_1\n")),
                "digest",
            ),
            (tampered(&|got| got["text"] = json!("short")), "size"),
            (tampered(&|got| got["artifact"]["name"] = json!("other")), "identity"),
            (
                tampered(&|got| got["artifact"]["producedByStepRunId"] = json!("step_x")),
                "producing step",
            ),
            (
                tampered(&|got| got["artifact"]["contentHash"] = json!("0".repeat(64))),
                "no matching digest",
            ),
        ] {
            worker.next("artifacts.get", Fault::Answer(got));
            let error = session
                .prompt("ignored".into(), for_turn(parent.turn("run_1")))
                .await
                .unwrap_err();
            assert!(error.is(ErrorCode::AgentProtocol));
            assert_eq!(error.detail("mismatch"), Some(&json!(why)));
            assert_eq!(parent.report("run_1"), None);
        }
        // One whose body the worker does not show is only noted.
        let mut omitted = honest.clone();
        omitted.as_object_mut().unwrap().remove("text");
        omitted["omitted"] = json!({ "reason": "tooLarge", "detail": "too large" });
        worker.next("artifacts.get", Fault::Answer(omitted));
        let notes = notes(&session);
        session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        assert_eq!(
            *notes.borrow().last().unwrap(),
            "direct: artifact report was not brought back (tooLarge).\n"
        );
    });
}

#[test]
fn brings_back_only_what_a_step_asked_for() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let session = parent.open(&worker, "remote-task").await;
        // By kind when it has no name; nothing for a name the run has none of.
        let mut turn = parent.turn("run_1");
        turn.deliverables[0].name = None;
        let mut other = turn.deliverables[0].clone();
        other.name = Some("review".to_owned());
        other.path = parent.work.join("out/review.md").display().to_string();
        turn.deliverables.push(other);
        session.prompt("ignored".into(), for_turn(turn)).await.unwrap();
        assert_eq!(parent.work.list("out"), ["run_1.md"]);
        // Without deliverables, nothing is asked for.
        let (listed, mut turn) = (worker.sent("artifacts.list").len(), parent.turn("run_2"));
        turn.deliverables.clear();
        session.prompt("ignored".into(), for_turn(turn)).await.unwrap();
        assert_eq!(worker.sent("artifacts.list").len(), listed);
    });
}

// ---------------------------------------------------------------------- opening

#[test]
fn reports_the_workers_session_cap_only_once_it_is_the_enrolled_one() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let caps: Rc<RefCell<Vec<Option<i64>>>> = Rc::default();
        let open = |principal: &str| {
            let (caps, principal) = (caps.clone(), principal.to_owned());
            parent.open_with(&worker, "remote-task", move |options| {
                options.on_capacity = Some(Rc::new(move |cap| caps.borrow_mut().push(cap)));
                options.binding.principal_id = principal;
            })
        };
        open(PRINCIPAL).await.unwrap().close().await.unwrap();
        worker.hello.borrow_mut()["sessionSlots"] = json!({ "maxAgentSessions": 2, "inUse": 0, "queued": 0 });
        open(PRINCIPAL).await.unwrap().close().await.unwrap();
        assert_eq!(caps.take(), [None, Some(2)]);

        // A daemon that names another principal than the enrolled one is refused before anything is admitted,
        // and never sets the cap that sessions are counted against.
        let (code, reason, message) = refusal(open("someone-else").await.map(|session| session.id().to_owned()));
        assert_eq!(
            (code.as_str(), &reason),
            ("DELEGATION_REFUSED", &json!("scope-changed"))
        );
        assert!(message.contains("names a different principal"), "{message}");
        assert!(caps.take().is_empty());
        assert!(worker.made_no_run());
    });
}

/// Opens a session that is refused: its `details` and message, with the tunnel closed after it.
async fn refused_open(worker: &Rc<Worker>, agent: impl FnOnce(&mut AgentSpec)) -> (Json, String) {
    let parent = Parent::new();
    let tunnel = Tunnel::to(worker);
    let opened = parent
        .open_with(worker, "remote-task", |options| {
            agent(&mut options.agent);
            options.transport = tunnel.clone();
        })
        .await;
    let error = opened.err().unwrap();
    assert!(error.is(ErrorCode::DelegationRefused), "{error:?}");
    assert!(tunnel.closed.get());
    (json!(error.details().unwrap()), error.message().to_owned())
}

#[test]
fn refuses_a_daemon_it_cannot_delegate_to() {
    local(async {
        let worker = Worker::start();
        let honest = worker.hello.borrow().clone();
        let with = |change: &dyn Fn(&mut Json)| {
            let mut hello = honest.clone();
            change(&mut hello);
            *worker.hello.borrow_mut() = hello;
        };

        with(&|hello| hello["protocol"] = json!({ "major": 1, "minor": 9 }));
        let (details, message) = refused_open(&worker, |_| {}).await;
        assert_eq!(
            details,
            json!({ "reason": "protocol", "profile": "direct", "remoteProtocol": "1.9" })
        );
        assert!(
            message.contains("speaks protocol 1.9, which this daemon cannot delegate to"),
            "{message}"
        );

        // Read-only, or not in token mode.
        with(&|hello| {
            let methods = hello["methods"].as_array_mut().unwrap();
            methods.retain(|method| method != "runs.admit" && method != "admissions.fence");
        });
        let (details, _) = refused_open(&worker, |_| {}).await;
        assert_eq!(details["reason"], "admission-closed");
        let missing: Vec<&str> = DELEGATION_METHODS
            .iter()
            .copied()
            .filter(|method| ["runs.admit", "admissions.fence"].contains(method))
            .collect();
        assert_eq!(details["missing"], json!(missing));

        with(&|hello| hello["identity"]["workspaceId"] = json!("33333333-3333-4333-8333-333333333333"));
        let (details, message) = refused_open(&worker, |_| {}).await;
        assert_eq!(details["reason"], "scope-changed");
        assert!(message.contains("names a different workspace"), "{message}");

        // A named ref is never dropped.
        with(&|hello| hello["admitFields"] = json!(["origin"]));
        let (details, message) = refused_open(&worker, |agent| agent.git_ref = Some("refs/heads/x".to_owned())).await;
        assert_eq!(details["reason"], "protocol");
        assert!(
            message.contains("does not take the git ref this agent names"),
            "{message}"
        );

        *worker.hello.borrow_mut() = honest;
        worker.next("operator.discover", Fault::Refuse("AUTH_INVALID", "revoked"));
        let (details, _) = refused_open(&worker, |_| {}).await;
        assert_eq!(
            details,
            json!({ "reason": "auth", "profile": "direct", "remoteCode": "AUTH_INVALID" })
        );
        assert!(worker.made_no_run());
    });
}

#[test]
fn says_what_a_dead_tunnel_failed_with() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        worker.cut();
        let tunnel = Tunnel::to(&worker);
        let open = || {
            let tunnel = tunnel.clone();
            parent.open_with(&worker, "remote-task", move |options| options.transport = tunnel)
        };
        let error = open().await.err().unwrap();
        assert!(error.is(ErrorCode::AgentTransport));
        assert_eq!(error.message(), "No answer from the remote daemon (hello).");
        tunnel.refused.set(Some(DelegationRefusalReason::Tunnel));
        let error = open().await.err().unwrap();
        assert!(error.is(ErrorCode::DelegationRefused));
        assert_eq!(error.detail("reason"), Some(&json!("tunnel")));
    });
}

#[test]
fn closes_its_tunnel_once_and_reports_how_that_went() {
    local(async {
        struct Failing(Rc<Tunnel>, Cell<usize>);
        #[async_trait::async_trait(?Send)]
        impl orrery_delegation::daemon_session::DelegationTransport for Failing {
            fn connect(&self) -> orrery_base::Result<Box<dyn orrery_protocol::remote_access::Connection>> {
                self.0.connect()
            }
            fn failed(&self) -> Option<DelegationRefusalReason> {
                None
            }
            async fn close(&self) -> orrery_base::Result<()> {
                self.1.set(self.1.get() + 1);
                Err(OrreryError::plain("ssh did not exit"))
            }
        }
        let (worker, parent) = (Worker::start(), Parent::new());
        let transport = Rc::new(Failing(Tunnel::to(&worker), Cell::default()));
        let session = parent
            .open_with(&worker, "remote-task", |options| options.transport = transport.clone())
            .await
            .unwrap();
        let (one, two) = tokio::join!(session.close(), session.close());
        one.unwrap();
        two.unwrap();
        assert_eq!(transport.1.get(), 1);
        session.closed().await;
        let error = session.terminated().unwrap().await.unwrap_err();
        assert_eq!(error.message(), "ssh did not exit");
    });
}

#[test]
fn takes_a_field_only_from_a_hello_that_lists_it() {
    let hello = |admit_fields: Json, methods: Json| {
        HelloResult::parse(&json!({
            "protocol": orrery_protocol::PROTOCOL_VERSION, "orreryVersion": "0.0.0", "capabilities": [],
            "admitFields": admit_fields, "methods": methods,
        }))
        .unwrap()
    };
    let none = hello(json!(["other"]), json!([]));
    assert!(!takes_git_ref(&none) && !records_origin(&none) && !takes_sensitive_vars(&none) && !takes_bridge(&none));
    assert!(takes_git_ref(&hello(json!(["gitRef"]), json!([]))));
    assert!(records_origin(&hello(json!(["origin"]), json!([]))));
    // Both halves of a protected task.
    assert!(!takes_sensitive_vars(&hello(json!(["sensitiveVars"]), json!([]))));
    assert!(!takes_sensitive_vars(&hello(json!(["protectedValues"]), json!([]))));
    assert!(takes_sensitive_vars(&hello(
        json!(["sensitiveVars", "protectedValues"]),
        json!([])
    )));
    // The field and every method of the bridge.
    assert!(takes_bridge(&hello(
        json!(["collaboration"]),
        json!(PEERS_BRIDGE_METHODS)
    )));
    assert!(!takes_bridge(&hello(
        json!(["collaboration"]),
        json!(&PEERS_BRIDGE_METHODS[1..])
    )));
    assert!(!takes_bridge(&hello(json!([]), json!(PEERS_BRIDGE_METHODS))));
}

#[test]
fn asks_a_pool_member_for_the_workflow_before_anything_is_admitted() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let open = |workflow: &'static str, require: bool| {
            parent.open_with(&worker, workflow, move |options| {
                options.require_workflow = require;
                options.agent = agent(workflow);
                options.binding = binding(workflow);
            })
        };
        let (code, reason, _) = refusal(open("no-such-workflow", true).await.map(|_| ()));
        assert_eq!((code.as_str(), reason), ("DELEGATION_REFUSED", json!("workflow")));
        open("remote-task", true).await.unwrap();
        assert_eq!(worker.sent("workflows.get").len(), 2);
        // Without the check (a profile: agent), the open does not ask; admission decides later.
        let session = open("no-such-workflow", false).await.unwrap();
        assert_eq!(worker.sent("workflows.get").len(), 2);
        let error = session
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap_err();
        assert_eq!(error.detail("reason"), Some(&json!("workflow")));
        assert!(worker.made_no_run());
    });
}

#[test]
fn recovers_a_bound_pool_steps_run_after_the_workflow_left_the_catalog() {
    local(async {
        let (worker, parent) = (Worker::start(), Parent::new());
        let open = |require: bool| {
            parent.open_with(&worker, "remote-task", move |options| {
                options.require_workflow = require
            })
        };
        // The first attempt picked this member from the pool.
        let picked = open(true).await.unwrap();
        picked
            .prompt("ignored".into(), for_turn(parent.turn("run_1")))
            .await
            .unwrap();
        picked.close().await.unwrap();
        worker.workflows.borrow_mut().clear();
        // A fresh pick would refuse the member now.
        let (_, reason, _) = refusal(open(true).await.map(|_| ()));
        assert_eq!(reason, json!("workflow"));
        // The retry bound to it by the receipt is no pick: it recovers the run it already admitted there.
        std::fs::remove_file(&parent.turn("run_1").deliverables[0].path).unwrap();
        let bound = open(false).await.unwrap();
        let mut turn = parent.turn("run_1");
        turn.attempt = 2;
        bound.prompt("ignored".into(), for_turn(turn)).await.unwrap();
        assert_eq!(parent.report("run_1").unwrap(), "Remote report for: task run_1\n");
        assert_eq!(worker.sent("runs.admit").len(), 1);
    });
}
