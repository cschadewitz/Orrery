//! The coordinator's live sessions (#1881) without a daemon around them: idle close, the
//! `max_live_sessions` bound with eviction of the least recently used idle session, and restart
//! recovery of a call left unanswered.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{FakeClock, OrreryError, Promise, json};
use orrery_coordinator::coordinator_model::{CoordinatorChange, CoordinatorModel as _};
use orrery_js::json::to_value;
use orrery_protocol::{CoordinatorUpdateItem, ProtocolFault, ProtocolOnlyErrorCode};
use orrery_store::CoordinatorJournal;
use orrery_testkit::{local, local_paused};
use pretty_assertions::assert_eq;

use crate::rig::{Parts, Rig, me};
use crate::scripted::Step;
use crate::support::{
    START_MS, TestJournal, agent_config, assert_includes, coordinator_on, discovery, from_agent, from_daemon,
    from_person, not_supported, typed,
};

const MINUTE: Duration = Duration::from_secs(60);

/// No operator reads here: the gateway offers nothing, which is enough for these turns.
fn served(journal: Option<Rc<TestJournal>>) -> Rig {
    let parts = Parts {
        journal,
        answer: |_| {
            Err(OrreryError::foreign(ProtocolFault::new(
                ProtocolOnlyErrorCode::ProtocolMethod,
                "no",
            )))
        },
        ..Parts::default()
    };
    parts.start()
}

fn slots_held(at: &Rig) -> Vec<(&'static str, i64)> {
    at.slots.reserved_in_use().into_iter().collect()
}

#[test]
fn closes_a_session_idle_for_idle_close_minutes_and_keeps_its_thread() {
    local_paused(async {
        let _on = coordinator_on();
        let at = served(None);
        let thread = at.open().await;
        at.turn(&thread, "hi").await;
        assert_eq!(at.closed(), [false]);
        assert_eq!(slots_held(&at), [("coordinator", 1)]);
        tokio::time::sleep(9 * MINUTE).await;
        assert_eq!(at.closed(), [false]);
        tokio::time::sleep(MINUTE).await;
        assert_eq!(at.closed(), [true]);
        assert_eq!(slots_held(&at), []);
        // The next turn opens a new session for the same thread.
        at.turn(&thread, "hi").await;
        assert_eq!(at.script.opened(), 2);
        assert_eq!(at.journal.thread_json(&thread).await["status"], "open");
        at.service.shutdown().await;
    });
}

#[test]
fn reports_the_configured_agent_and_the_model_its_session_named_kept_after_the_session_closes() {
    local_paused(async {
        let _on = coordinator_on();
        let parts = Parts {
            model: Some("model-a"),
            ..Parts::default()
        };
        let at = parts.start();
        let thread = at.open().await;
        let host = async || {
            let read = typed(json!({ "threadId": thread, "limit": 1 }));
            let read = at.service.get(read, Some(&me())).await.unwrap();
            read.thread.host.map(|host| to_value(&host))
        };
        // Nothing has opened yet: the agent is known, its model is not.
        assert_eq!(host().await, Some(json!({ "agentId": "coord" })));
        let listed = at
            .service
            .list(typed(json!({ "limit": 10 })), Some(&me()))
            .await
            .unwrap();
        assert_eq!(to_value(&listed.host), json!({ "agentId": "coord" }));
        at.turn(&thread, "hi").await;
        let known = Some(json!({ "agentId": "coord", "model": "model-a" }));
        assert_eq!(host().await, known);
        tokio::time::sleep(10 * MINUTE).await;
        assert_eq!(at.closed(), [true]);
        assert_eq!(host().await, known);
        // Another agent configured: the last one's model is not its.
        at.config.borrow_mut().host.agent = Some("other".to_owned());
        assert_eq!(host().await, Some(json!({ "agentId": "other" })));
        at.config.borrow_mut().host.agent = None;
        assert_eq!(host().await, Some(json!({})));
        // A closed thread has nothing that answers.
        let close = typed(json!({ "threadId": thread }));
        let closed = at.service.close(close, Some(&me())).await.unwrap();
        assert_eq!(closed.thread.host, None);
        assert_eq!(host().await, None);
        at.service.shutdown().await;
    });
}

#[test]
fn holds_max_live_sessions_closing_the_least_recently_used_idle_session_for_another_thread() {
    local_paused(async {
        let _on = coordinator_on();
        let at = served(None);
        let a = at.open().await;
        let b = at.open().await;
        at.turn(&a, "hi").await;
        at.turn(&b, "hi").await;
        assert_eq!(at.closed(), [true, false]);
        assert_eq!(slots_held(&at), [("coordinator", 1)]);
        at.service.shutdown().await;
        assert_eq!(at.closed(), [true, true]);
    });
}

#[test]
fn threads_that_go_on_side_by_side_each_get_the_slot_of_an_idle_session() {
    const SIDE_BY_SIDE: usize = 8;
    local(async {
        let _on = coordinator_on();
        let mut config = agent_config();
        config.host.max_live_sessions = SIDE_BY_SIDE as i64;
        let at = Parts {
            config,
            ..Parts::default()
        }
        .start();
        at.script.takes_to_end.set(Duration::from_millis(5));
        for apart in 0..12 {
            let threads = futures_util::future::join_all((0..SIDE_BY_SIDE).map(|_| at.open())).await;
            let turns = threads.iter().enumerate().map(async |(i, thread)| {
                tokio::time::sleep(Duration::from_millis(i as u64 * apart)).await;
                at.turn(thread, "hi").await
            });
            futures_util::future::join_all(turns).await;
            for thread in &threads {
                let turns = at.journal.thread_json(thread).await["turns"].clone();
                let ended: Vec<_> = turns
                    .as_object()
                    .unwrap()
                    .values()
                    .map(|turn| turn["status"].clone())
                    .collect();
                assert_eq!(ended, ["completed"], "{apart} ms apart: {turns}");
            }
        }
        assert_eq!(slots_held(&at), [("coordinator", SIDE_BY_SIDE as i64)]);
        at.service.shutdown().await;
    });
}

#[test]
fn recovery_answers_a_call_left_unanswered_as_interrupted_then_the_turn() {
    local(async {
        let _on = coordinator_on();
        let journal = TestJournal::new(&FakeClock::at(START_MS));
        let thread = "thr_01J0000000000000000000000A";
        let laptop = || from_person("laptop");
        journal
            .add(
                thread,
                "thread.opened",
                laptop(),
                json!({ "threadId": thread, "owner": "laptop" }),
            )
            .await;
        journal
            .add(thread, "message.user", laptop(), json!({ "text": "x" }))
            .await;
        let started = json!({ "turnId": "turn_1", "cause": "message", "sessionId": "sess_1" });
        journal.add(thread, "turn.started", from_daemon(), started).await;
        let digest = format!("sha256:{}", "0".repeat(64));
        let called = json!({ "turnId": "turn_1", "callId": "call_1", "tool": "list_runs", "argsDigest": digest });
        journal.add(thread, "tool.called", from_agent("sess_1"), called).await;
        let first = served(Some(journal.clone()));
        first.service.ready().await;
        let recovered = journal.thread_json(thread).await;
        assert_includes(
            &recovered["toolCalls"]["call_1"]["result"],
            json!({ "outcome": "error", "code": "interrupted" }),
        );
        assert_includes(
            &recovered["turns"]["turn_1"],
            json!({ "status": "interrupted", "code": "daemon-restart" }),
        );
        // Read back once more, nothing is written twice.
        let written = journal.read(thread).await.unwrap().len();
        let again = served(Some(journal.clone()));
        again.service.ready().await;
        assert_eq!(journal.read(thread).await.unwrap().len(), written);
        let turns = journal.thread_json(thread).await["turns"].clone();
        assert_eq!(turns.as_object().unwrap().len(), 1);
    });
}

#[test]
fn the_owner_hears_of_a_call_that_was_recorded_only_after_its_turn_ended() {
    local(async {
        let _on = coordinator_on();
        let (held, recorded) = Promise::with_resolver();
        let journal = TestJournal::new(&FakeClock::at(START_MS));
        *journal.holds_calls.borrow_mut() = Some(held);
        let parts = Parts {
            turns: vec![vec![Step::CallAside("discover_orrery".to_owned(), json!({}))]],
            journal: Some(journal.clone()),
            answer: |call| match call.method.as_str() {
                "operator.discover" => Ok(discovery(&["operator.discover"])),
                _ => Err(not_supported(&call.method)),
            },
            ..Parts::default()
        };
        let at = parts.start();
        let thread = at.open().await;
        at.turn(&thread, "hi").await;
        let heard = || {
            let changes = at.changes.borrow();
            let updates = changes.iter().filter_map(|change| match change {
                CoordinatorChange::Update { updates, .. } => Some(updates.clone()),
                _ => None,
            });
            updates.flatten().collect::<Vec<_>>()
        };
        assert_eq!(heard().len(), 0);
        recorded.resolve(());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let heard = heard();
        assert!(
            matches!(&heard[..], [CoordinatorUpdateItem::Tool(call)] if call.tool == "discover_orrery"),
            "{heard:?}"
        );
        assert_eq!(journal.count(&thread, "tool.called").await, 1);
        at.service.shutdown().await;
    });
}
