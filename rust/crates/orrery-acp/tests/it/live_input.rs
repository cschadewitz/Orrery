//! From packages/agents/test/live-input-session.test.ts: a real ACP process keeps its prompt open at
//! permission asks, and whatever ends the turn invalidates those callbacks.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, PromptOptions};
use orrery_testkit::{local, settle, until};
use serde_json::json;

use crate::common::{Here, asks_wait, json_of, node_agent, open, options, turn};

fn live(env: &[(&str, &str)]) -> OpenSessionOptions {
    let spec = json!({ "permissions": { "default": "ask" } });
    options(&Here::new(), node_agent("live", "live-input", env, spec))
}

#[test]
fn delivers_an_explicit_answer_to_the_same_prompt_and_mints_a_new_invocation_even_for_the_same_tool_id() {
    local(async {
        let mut options = live(&[]);
        let waits = asks_wait(&mut options);
        let session = open(options).await;
        let output: Rc<RefCell<String>> = Rc::default();
        let said = output.clone();
        let _hears = session.on_update(Box::new(move |event| {
            said.borrow_mut()
                .push_str(event.summary.text.as_deref().unwrap_or_default());
        }));
        let first = turn(&session, "go", PromptOptions::default());
        until(|| waits.borrow().len() == 1).await;
        settle().await;
        assert!(!first.is_finished());
        assert!(!waits.borrow()[0].invocation.signal.aborted());
        waits.borrow()[0].answer.resolve(Ok(Some("yes".to_owned())));
        assert_eq!(first.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        assert!(output.borrow().contains(r#""optionId":"yes""#), "{output:?}");
        assert!(waits.borrow()[0].invocation.signal.aborted());

        let second = turn(&session, "again", PromptOptions::default());
        until(|| waits.borrow().len() == 2).await;
        waits.borrow()[1].answer.resolve(Ok(Some("no".to_owned())));
        second.await.unwrap().unwrap();
        let waits = waits.take();
        let (first, second) = (&waits[0].invocation, &waits[1].invocation);
        assert_eq!(second.session_id, first.session_id);
        assert_ne!(second.turn_id, first.turn_id);
        assert_ne!(second.invocation_id, first.invocation_id);
        session.close().await.unwrap();
    });
}

/// A pending callback expires on what `ends` does, even if the host never answers.
fn expires_a_pending_callback(timeout_ms: Option<i64>, ends: impl AsyncFnOnce(&Rc<dyn AgentSession>)) {
    local(async {
        let mut options = live(&[]);
        let waits = asks_wait(&mut options);
        let session = open(options).await;
        let limit = PromptOptions {
            timeout_ms,
            ..PromptOptions::default()
        };
        let turn = turn(&session, "go", limit);
        until(|| waits.borrow().len() == 1).await;
        ends(&session).await;
        until(|| waits.borrow()[0].invocation.signal.aborted()).await;
        // A turn that a closed session cut off fails; the others are cancelled.
        let _ = turn.await.unwrap();
        session.close().await.unwrap();
    });
}

#[test]
fn expires_a_pending_callback_on_cancel_even_if_the_host_never_answers() {
    expires_a_pending_callback(None, async |session| session.cancel().await.unwrap());
}

#[test]
fn expires_a_pending_callback_on_timeout_even_if_the_host_never_answers() {
    expires_a_pending_callback(Some(100), async |_| ());
}

#[test]
fn expires_a_pending_callback_on_close_even_if_the_host_never_answers() {
    expires_a_pending_callback(None, async |session| session.close().await.unwrap());
}

#[test]
fn propagates_a_host_parking_error_to_the_original_prompt_without_translating_it_to_agent_protocol() {
    local(async {
        let mut options = live(&[]);
        options.ask_permission = Some(Rc::new(|_, _, _| {
            Box::pin(async { Err(OrreryError::new(ErrorCode::HumanInputPending, "standing write failed")) })
        }));
        let session = open(options).await;
        let error = session.prompt("go".into(), PromptOptions::default()).await.unwrap_err();
        assert!(error.is(ErrorCode::HumanInputPending), "{error:?}");
        assert_eq!(error.message(), "standing write failed");
        session.close().await.unwrap();
    });
}

#[test]
fn checks_session_load_capability_and_reports_an_honest_fallback() {
    local(async {
        let cases: [(&[(&str, &str)], _, _); 3] = [
            (&[], "fresh", "load-unsupported"),
            (&[("LOAD", "1")], "loaded", "load-supported"),
            (&[("LOAD", "1"), ("FAIL_LOAD", "1")], "fresh", "load-failed"),
        ];
        for (env, mode, reason) in cases {
            let mut options = live(env);
            options.resume_session_id = Some("previous".to_owned());
            let continuity = Rc::new(Cell::new(None));
            let told = continuity.clone();
            options.on_session_continuity = Some(Rc::new(move |state| told.set(Some(json_of(&state)))));
            let session = open(options).await;
            assert_eq!(continuity.take(), Some(json!({ "mode": mode, "reason": reason })));
            let id = if mode == "loaded" { "previous" } else { "fresh" };
            assert_eq!(session.acp_session_id(), id);
            session.close().await.unwrap();
        }
    });
}

#[test]
fn agent_death_expires_the_callback_without_waiting_for_a_ui_response() {
    local(async {
        let mut options = live(&[("DIE", "1")]);
        let waits = asks_wait(&mut options);
        let session = open(options).await;
        let error = session.prompt("go".into(), PromptOptions::default()).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentProtocol), "{error:?}");
        assert!(waits.borrow()[0].invocation.signal.aborted());
        session.close().await.unwrap();
    });
}

#[test]
fn a_rejected_host_response_from_a_cancelled_turn_cannot_cancel_the_next_turn() {
    local(async {
        let mut options = live(&[]);
        let waits = asks_wait(&mut options);
        let session = open(options).await;
        let first = turn(&session, "first", PromptOptions::default());
        until(|| waits.borrow().len() == 1).await;
        session.cancel().await.unwrap();
        first.await.unwrap().unwrap();
        let second = turn(&session, "second", PromptOptions::default());
        until(|| waits.borrow().len() == 2).await;
        let late = OrreryError::plain("late host failure");
        waits.borrow()[0].answer.resolve(Err(late));
        settle().await;
        waits.borrow()[1].answer.resolve(Ok(Some("yes".to_owned())));
        assert_eq!(second.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}
