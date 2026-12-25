//! From packages/daemon/test/live-input-notifications.test.ts: what tells the observers that a waiting
//! question has gone. Which of them hear it (the run and the methods they asked for, what they may read)
//! is a subscription's to say, and has its tests with the server.

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{AbortController, Subscription, json};
use orrery_control::live_input_notifications::{LiveInputChangeSource, live_input_invalidated};
use orrery_protocol::{InputInvalidatedParams, LiveDecisionTarget};
use orrery_run::live_input::{LiveHumanInput, LiveInputState};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use support::asks::ask;

type Told = Rc<RefCell<Vec<InputInvalidatedParams>>>;

/// An observer that is told of every question that has gone.
fn observe(port: &dyn LiveInputChangeSource, subscription_id: &'static str) -> (Told, Subscription) {
    let told = Told::default();
    let log = told.clone();
    let tell = move |target: &LiveDecisionTarget| {
        let told = live_input_invalidated(target, subscription_id, None);
        log.borrow_mut().push(told);
    };
    let listening = port.on_invalidated(Box::new(tell));
    (told, listening)
}

#[test]
fn sends_no_fake_cursor_and_detaches_without_consuming_work() {
    local(async {
        let port = Rc::new(LiveHumanInput::new("boot").unwrap());
        let abort = AbortController::new();
        let pending = ask(&port, abort.signal(), "run", "ask");
        let (told, _listening) = observe(&*port, "sub");
        let (detached, listening) = observe(&*port, "sub");
        drop(listening);
        assert_eq!(port.inspect(&pending.target), LiveInputState::Pending);
        abort.abort("lease lost");
        pending.expired().await;
        assert_eq!(told.borrow().len(), 1);
        let told = orrery_js::json::to_value(&told.borrow()[0]);
        let target = json!({
            "instanceId": "boot", "sessionId": "session", "turnId": "turn", "invocationId": "ask",
            "runId": "run", "stepRunId": "step", "requestId": "ask",
        });
        assert_eq!(told["subscriptionId"], json!("sub"));
        assert_eq!(told["runId"], json!("run"));
        assert_eq!(told["target"], target);
        assert_eq!(told.get("seq"), None);
        assert!(detached.borrow().is_empty());
    });
}

#[test]
fn tells_of_an_invalidation_at_once_and_never_of_an_expired_identity_again() {
    local(async {
        let port = Rc::new(LiveHumanInput::new("boot").unwrap());
        let abort = AbortController::new();
        let pending = ask(&port, abort.signal(), "run", "ask");
        let target = pending.target.clone();
        let (told, listening) = observe(&*port, "sub");
        abort.abort("timeout");
        assert_eq!(told.borrow().len(), 1);
        drop(listening);
        pending.expired().await;
        let (reconnected, _listening) = observe(&*port, "next");
        assert_eq!(port.inspect(&target), LiveInputState::Expired);
        assert!(reconnected.borrow().is_empty());
    });
}
