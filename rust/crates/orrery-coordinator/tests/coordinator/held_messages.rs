//! How a `message_agent` that waited for an ACP step's next prompt came out (#1888).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result, Subscription, json};
use orrery_coordinator::held_messages::{
    HeldMessageOutcome as Outcome, HeldMessageResolution, held_for_next_prompt, read_held_message, resolve_held_message,
};
use orrery_coordinator::watches::CoordinatorWatchSource;
use orrery_model::OrreryEvent;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::typed;

/// The events of a log, numbered from 1.
fn log(events: Vec<(&str, Json)>) -> Vec<OrreryEvent> {
    let numbered = events.into_iter().enumerate().map(|(n, (kind, payload))| {
        typed(json!({
            "id": format!("evt_{n}"),
            "schemaVersion": 1,
            "type": kind,
            "seq": n + 1,
            "at": "2026-12-11T00:00:00.000Z",
            "runId": "run_1",
            "payload": payload,
        }))
    });
    numbered.collect()
}

fn steer_of(guidance: Option<&str>, action: &str, step: &str) -> (&'static str, Json) {
    let mut payload = json!({
        "stepRunId": step,
        "sessionId": "sess_1",
        "control": "steer",
        "record": "x",
        "actor": { "principalId": "casey", "via": { "coordinator": "thr_1", "action": action } },
        "route": "coordinator",
    });
    if let Some(guidance) = guidance {
        payload["guidance"] = guidance.into();
    }
    ("agent.session.controlled", payload)
}

fn steer(guidance: &str) -> (&'static str, Json) {
    steer_of(Some(guidance), "act_1", "step_1")
}

/// A step that moves on, or a run that ends.
fn moved(kind: &'static str, step: &str) -> (&'static str, Json) {
    let payload = match kind {
        "step.started" => {
            json!({ "stepRunId": step, "stepId": "s", "iteration": 0, "attempt": 2, "inputArtifactIds": [] })
        }
        "step.completed" => json!({ "stepRunId": step, "result": { "artifactIds": [], "data": {} } }),
        "step.failed" => json!({ "stepRunId": step, "error": { "code": "X", "message": "x" }, "willRetry": false }),
        "step.waiting" => json!({ "stepRunId": step, "on": "human" }),
        "step.cancelled" => json!({ "stepRunId": step }),
        _ => json!({}),
    };
    (kind, payload)
}

fn resolve(events: Vec<(&str, Json)>) -> Option<HeldMessageResolution> {
    resolve_held_message(&log(events), "step_1", "act_1")
}

fn resolved(outcome: Outcome, event_seq: i64) -> Option<HeldMessageResolution> {
    Some(HeldMessageResolution {
        outcome,
        event_seq: Some(event_seq),
    })
}

#[test]
fn is_sent_only_on_the_messages_own_sent_record() {
    let events = vec![steer("held"), steer_of(Some("sent"), "act_2", "step_1"), steer("sent")];
    assert_eq!(resolve(events), resolved(Outcome::Sent, 3));
}

#[test]
fn is_dropped_on_its_dropped_record() {
    assert_eq!(
        resolve(vec![steer("held"), steer("dropped")]),
        resolved(Outcome::Dropped, 2)
    );
}

#[test]
fn is_unconfirmed_on_its_unconfirmed_record() {
    assert_eq!(
        resolve(vec![steer("held"), steer("unconfirmed")]),
        resolved(Outcome::Unconfirmed, 2)
    );
}

#[test]
fn is_unconfirmed_when_the_step_or_run_moved_on_with_no_outcome_record() {
    // A step waiting on a turn or a person still holds its session: not moved on.
    assert_eq!(resolve(vec![steer("held"), moved("step.waiting", "step_1")]), None);
    for kind in [
        "step.completed",
        "step.failed",
        "step.started",
        "step.cancelled",
        "run.cancelled",
    ] {
        assert_eq!(
            resolve(vec![steer("held"), moved(kind, "step_1")]),
            resolved(Outcome::Unconfirmed, 2),
            "{kind}"
        );
    }
    // A record after the step moved on does not change it: the first answer stands.
    assert_eq!(
        resolve(vec![steer("held"), moved("step.completed", "step_1"), steer("sent")]),
        resolved(Outcome::Unconfirmed, 2)
    );
}

#[test]
fn still_waits_while_another_step_moves_or_nothing_is_said() {
    assert_eq!(resolve(vec![steer("held"), moved("step.completed", "step_2")]), None);
    assert_eq!(resolve(vec![]), None);
    // Another action's or another step's records say nothing of this one.
    let other_action = |guidance| steer_of(Some(guidance), "act_2", "step_1");
    assert_eq!(resolve(vec![other_action("held"), other_action("dropped")]), None);
    assert_eq!(resolve(vec![steer_of(Some("held"), "act_1", "step_2")]), None);
}

#[test]
fn is_unconfirmed_when_the_route_held_the_words_itself() {
    assert_eq!(
        resolve(vec![steer_of(None, "act_1", "step_1")]),
        resolved(Outcome::Unconfirmed, 1)
    );
}

/// A run's log, or one that never ends.
struct Log(Option<Vec<OrreryEvent>>);

#[async_trait(?Send)]
impl CoordinatorWatchSource for Log {
    fn subscribe(&self, _: Rc<dyn Fn(&OrreryEvent)>, _: Option<&str>) -> Subscription {
        unreachable!("a held message is read, never waited for")
    }
    async fn events_range(&self, _: &str, after: Option<i64>, limit: Option<usize>) -> Result<Vec<OrreryEvent>> {
        let Some(events) = &self.0 else {
            return Ok(log(vec![update(); 500]));
        };
        let later = events.iter().filter(|event| event.seq > after.unwrap_or(0));
        Ok(later.take(limit.unwrap_or(500)).cloned().collect())
    }
}

fn update() -> (&'static str, Json) {
    let said = json!({ "kind": "message", "text": "x" });
    (
        "agent.update",
        json!({ "stepRunId": "step_1", "sessionId": "sess_1", "update": said }),
    )
}

#[test]
fn reads_the_log_in_pages_and_a_log_too_long_to_read_is_unconfirmed() {
    local(async {
        let mut events = vec![steer("held")];
        events.extend(vec![update(); 1200]);
        events.push(steer("sent"));
        let read = read_held_message(&Log(Some(log(events))), "run_1", "step_1", "act_1").await;
        assert_eq!(read.unwrap(), resolved(Outcome::Sent, 1202));
        let endless = read_held_message(&Log(None), "run_1", "step_1", "act_1").await;
        let unconfirmed = HeldMessageResolution {
            outcome: Outcome::Unconfirmed,
            event_seq: None,
        };
        assert_eq!(endless.unwrap(), Some(unconfirmed));
    });
}

#[test]
fn waits_for_the_next_prompt_only_when_message_agent_says_so() {
    let answer = |outcome: &str| json!({ "delivery": { "outcome": outcome } });
    assert!(held_for_next_prompt("message_agent", Some(&answer("next-prompt"))));
    assert!(!held_for_next_prompt("message_agent", Some(&answer("steered"))));
    assert!(!held_for_next_prompt(
        "set_session_control",
        Some(&answer("next-prompt"))
    ));
    assert!(!held_for_next_prompt("message_agent", None));
}
