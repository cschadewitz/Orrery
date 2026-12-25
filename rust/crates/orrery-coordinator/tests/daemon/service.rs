//! The coordinator service over a daemon, from packages/daemon/test/coordinator-service-1881.test.ts:
//! the cases that ask nothing of the daemon's operator reads, which it does not have yet.

use std::rc::Rc;

use orrery_base::json;
use orrery_engine::session_slots::SessionSlots;
use orrery_model::features::only_features;
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::refused;
use crate::scripted::{ScriptedCoordinator, Step, say};
use crate::support::{assert_includes, coordinator_on, service_config};

/// An agent that says it is thinking, and goes on until it is stopped.
fn thinking() -> Service {
    Service::playing(vec![vec![say("thinking"), Step::Hang]])
}

#[test]
fn an_agent_whose_session_keeps_its_own_tools_is_refused_and_its_slot_is_freed() {
    local(async {
        let _on = coordinator_on();
        let slots = SessionSlots::default();
        let mut script = ScriptedCoordinator::default();
        script.keeps_own_tools = true;
        script.turns.replace(vec![vec![say("hi")]]);
        let script = Rc::new(script);
        let service = Service {
            slots: slots.clone(),
            ..Service::of(script.clone())
        };
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.turn(&id, "What is running?").await;
        let thread = s.thread(&id).await;
        assert_includes(&thread.turns[0], json!({ "status": "failed", "code": "NOT_SUPPORTED" }));
        let record = script.record(0);
        assert!(record.closed.get());
        assert!(record.prompts.borrow().is_empty());
        assert!(slots.reserved_in_use().is_empty());
        s.daemon.close().await;
    });
}

#[test]
fn a_running_turn_is_cancelled() {
    local(async {
        let _on = coordinator_on();
        let service = thinking();
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let turn = s.send(&id, "wait").await;
        until(|| script.opened() == 1 && script.record(0).prompts.borrow().len() == 1).await;
        let again = json!({ "threadId": id, "text": "again" });
        let again = s.call("coordinator.send", again).await;
        assert_eq!(refused(&again).1, Some("turn-running"));
        let cancel = async |turn: &str| {
            let params = json!({ "threadId": id, "turnId": turn });
            s.call("coordinator.cancelTurn", params).await.unwrap()
        };
        // Another turn id touches nothing.
        assert_includes(
            &cancel("turn_other").await,
            json!({ "cancelled": false, "reason": "unknown" }),
        );
        assert_includes(
            &cancel(&turn).await,
            json!({ "cancelled": true, "turnId": turn, "turnStatus": "cancelled" }),
        );
        let thread = s.thread(&id).await;
        assert_includes(&thread.turns[0], json!({ "id": turn, "status": "cancelled" }));
        s.daemon.close().await;
    });
}

#[test]
fn a_stop_ends_only_the_callers_own_sessions_and_turns_and_counts_only_those() {
    local(async {
        let _on = coordinator_on();
        let service = thinking();
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let turn = s.send(&id, "wait").await;
        until(|| script.opened() == 1 && script.record(0).prompts.borrow().len() == 1).await;
        // Another principal with a thread of their own stops nothing of the owner's, and hears no count
        // of it.
        let theirs = s.call_as_other("coordinator.threads.open", json!({})).await;
        assert!(theirs.is_ok(), "{theirs:?}");
        let stopped = s.call_as_other("coordinator.stop", json!({})).await.unwrap();
        assert_includes(
            &stopped,
            json!({ "sessionsClosed": 0, "turnsCancelled": 0, "mandatesEnded": 0 }),
        );
        assert_eq!(s.thread(&id).await.running_turn.as_ref(), Some(&turn));
        // The owner's own stop ends them.
        let stopped = s.call("coordinator.stop", json!({})).await.unwrap();
        assert_includes(&stopped, json!({ "sessionsClosed": 1, "turnsCancelled": 1 }));
        let thread = s.thread(&id).await;
        assert_includes(&thread.turns[0], json!({ "id": turn, "status": "cancelled" }));
        s.daemon.close().await;
    });
}

#[test]
fn with_the_flag_off_the_service_is_not_mounted_and_opens_nothing() {
    local(async {
        let _off = only_features(&[]);
        let service = Service::playing(vec![vec![say("Looking.")]]);
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let methods = s.daemon.methods(&s.owner).await;
        assert!(!methods.iter().any(|method| method == "coordinator.send"));
        let sent = json!({ "threadId": "thr_x", "text": "x" });
        assert!(s.call("coordinator.send", sent).await.is_err());
        assert_eq!(script.opened(), 0);
        s.daemon.close().await;
    });
}

#[test]
fn without_an_agent_a_message_is_recorded_and_no_turn_starts() {
    local(async {
        let _on = coordinator_on();
        let mut service = Service::playing(vec![vec![say("Looking.")]]);
        service.section.service = service_config();
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let sent = json!({ "threadId": id, "text": "hello" });
        let sent = s.call("coordinator.send", sent).await.unwrap();
        assert_eq!(sent.get("turnId"), None);
        assert_eq!(script.opened(), 0);
        s.daemon.close().await;
    });
}
