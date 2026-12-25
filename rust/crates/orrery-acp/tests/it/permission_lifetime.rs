//! From packages/agents/test/acp-permission-lifetime.test.ts: the answer to an ask belongs to the turn
//! that asked. Once that turn has ended, a late answer or a late failure changes nothing, and does not
//! reach the next turn.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{OrreryError, Promise, Resolver, Result, spawn};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{PermissionInvocation, PromptOptions};
use orrery_testkit::{local, settle, until};
use serde_json::json;

use crate::common::{Here, node_agent, open, options};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Timeout,
    Cancel,
    LateFailure,
}

struct Wait {
    answer: Resolver<Result<Option<String>>>,
    invocation: PermissionInvocation,
}

fn invalidates_the_old_callback(mode: Mode) {
    local(async move {
        let waits: Rc<RefCell<Vec<Wait>>> = Rc::default();
        let decisions: Rc<RefCell<Vec<String>>> = Rc::default();
        let source = "permission-lifetime";
        let spec = json!({ "permissions": { "default": "ask" }, "cancelGraceMs": 1000 });
        let mut options = options(
            &Here::new(),
            node_agent("permission-lifetime-fixture", source, &[], spec),
        );
        let asked = waits.clone();
        options.ask_permission = Some(Rc::new(move |_, invocation, _| {
            let (answered, answer) = Promise::with_resolver();
            let invocation = invocation.expect("an invocation");
            asked.borrow_mut().push(Wait { answer, invocation });
            Box::pin(answered)
        }));
        let decided = decisions.clone();
        options.on_permission = Some(Rc::new(move |info| decided.borrow_mut().push(info.decision)));
        let session = open(options).await;
        let activity = Rc::new(Cell::new(0));
        let counts = activity.clone();
        let _hears = session.on_update(Box::new(move |_| counts.set(counts.get() + 1)));

        let limit = PromptOptions {
            timeout_ms: (mode == Mode::Timeout).then_some(500),
            ..PromptOptions::default()
        };
        let prompted = session.clone();
        let first = spawn(async move { prompted.prompt("first synthetic turn".into(), limit).await });
        until(|| waits.borrow().len() == 1).await;
        if mode != Mode::Timeout {
            session.cancel().await.unwrap();
        }
        assert_eq!(first.await.unwrap().unwrap().stop_reason, StopReason::Cancelled);
        until(|| *decisions.borrow() == ["ask:expired"]).await;
        assert!(waits.borrow()[0].invocation.signal.aborted());
        if mode == Mode::Timeout {
            assert!(activity.get() > 0);
        }

        let prompted = session.clone();
        let next = spawn(async move {
            prompted
                .prompt("new synthetic turn".into(), PromptOptions::default())
                .await
        });
        until(|| waits.borrow().len() == 2).await;
        let mut both = waits.take().into_iter();
        let (old, current) = (both.next().unwrap(), both.next().unwrap());
        assert_eq!(current.invocation.session_id, old.invocation.session_id);
        assert_ne!(current.invocation.turn_id, old.invocation.turn_id);
        assert_ne!(current.invocation.invocation_id, old.invocation.invocation_id);
        old.answer.resolve(match mode {
            Mode::LateFailure => Err(OrreryError::plain("Old disconnected callback failed")),
            Mode::Timeout | Mode::Cancel => Ok(Some("once".to_owned())),
        });
        // What the old answer sets off runs out, the way a failed ask would take a turn with it included.
        settle().await;
        assert!(!next.is_finished());
        assert!(!current.invocation.signal.aborted());
        assert_eq!(*decisions.borrow(), ["ask:expired"]);
        current.answer.resolve(Ok(Some("once".to_owned())));
        assert_eq!(next.await.unwrap().unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(*decisions.borrow(), ["ask:expired", "ask:allow_once"]);
        assert!(current.invocation.signal.aborted());
        session.close().await.unwrap();
    });
}

#[test]
fn a_timeout_invalidates_the_old_callback_without_authorizing_or_cancelling_the_next_turn() {
    invalidates_the_old_callback(Mode::Timeout);
}

#[test]
fn a_cancel_invalidates_the_old_callback_without_authorizing_or_cancelling_the_next_turn() {
    invalidates_the_old_callback(Mode::Cancel);
}

#[test]
fn a_late_failure_does_not_reach_the_next_turn() {
    invalidates_the_old_callback(Mode::LateFailure);
}
