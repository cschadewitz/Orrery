//! The step and artifact index of one run. The TypeScript has no suite of its own for it: what
//! packages/daemon/test/mobile-facade.test.ts checks of `mobile.run` through a daemon is held here at
//! the store.

use async_trait::async_trait;
use orrery_base::{FakeClock, Json, OrreryError, Subscription, json};
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_store::{EventFilter, EventListener, InMemoryEventStore};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::*;

const RUN: &str = "run-a";

struct Log {
    store: InMemoryEventStore,
    clock: FakeClock,
}

impl Log {
    fn new() -> Self {
        let clock = FakeClock::new();
        Log {
            store: InMemoryEventStore::new(Rc::new(clock.clone())),
            clock,
        }
    }
    /// One event, a second after the one before it.
    async fn append(&self, kind: &str, payload: Json) -> OrreryEvent {
        self.clock.advance(1000);
        let input = json!({ "type": kind, "runId": RUN, "payload": payload });
        let input: OrreryEventInput = orrery_js::json::from_value(input).expect("an event");
        self.store.append(input).await.expect("appended")
    }
    async fn scheduled(&self, step: &str, node: &str) -> OrreryEvent {
        let payload = json!({ "stepRunId": step, "nodeId": node, "nodeType": "agent", "attempt": 1 });
        self.append("step.scheduled", payload).await
    }
    async fn started(&self, step: &str) -> OrreryEvent {
        let payload = json!({ "stepRunId": step, "inputArtifactIds": [] });
        self.append("step.started", payload).await
    }
    async fn recorded(&self, id: &str, step: &str) -> OrreryEvent {
        let artifact = json!({
            "id": id,
            "kind": "spec",
            "name": "CANARY-NAME",
            "path": "/tmp/CANARY-PATH.md",
            "mediaType": "text/markdown",
            "contentHash": format!("hash-{id}"),
            "size": 9,
            "version": 2,
            "producedBy": { "runId": RUN, "stepRunId": step, "agentId": "claude" },
            "parents": [],
            "data": { "secret": "CANARY-DATA" },
            "createdAt": "1970-01-01T00:00:00.000Z",
        });
        self.append("artifact.recorded", json!({ "stepRunId": step, "artifact": artifact }))
            .await
    }
    async fn index(&self, limit: usize) -> RunDetailIndex {
        let index = run_detail_index(&self.store, RUN, limit).await;
        index.expect("read").expect("a run")
    }
}

fn statuses(index: &RunDetailIndex) -> Vec<(&str, &str)> {
    let row = |step: &'_ RunStepIndexRow| step.status.as_str();
    index
        .steps
        .iter()
        .map(|step| (step.step_run_id.as_str(), row(step)))
        .collect()
}

#[test]
fn a_run_with_no_log_has_no_head_and_no_index() {
    local(async {
        let log = Log::new();
        assert_eq!(run_head(&log.store, RUN).await.expect("read"), None);
        assert_eq!(run_detail_index(&log.store, RUN, 100).await.expect("read"), None);
    });
}

#[test]
fn indexes_steps_and_artifact_references_as_statuses_and_ids_only() {
    local(async {
        let log = Log::new();
        log.append("run.started", json!({})).await;
        log.scheduled("sr-gate", "gate").await;
        let asked = log
            .append(
                "step.waiting",
                json!({ "stepRunId": "sr-gate", "on": "human-input", "detail": "CANARY-DETAIL" }),
            )
            .await;
        log.scheduled("sr-build", "build").await;
        log.started("sr-build").await;
        log.recorded("art-report", "sr-build").await;
        let failed = log
            .append(
                "step.failed",
                json!({
                    "stepRunId": "sr-build",
                    "error": { "code": "AGENT_TRANSPORT", "message": "CANARY-ERROR" },
                    "willRetry": false,
                }),
            )
            .await;
        // A step the log never scheduled is no step of the index.
        log.started("sr-unknown").await;
        let last = log.append("run.paused", json!({ "reason": "CANARY-REASON" })).await;

        let index = log.index(100).await;
        assert_eq!(
            index,
            RunDetailIndex {
                head: RunHead {
                    observed_seq: last.seq,
                    updated_at: last.at.clone(),
                },
                steps: vec![
                    RunStepIndexRow {
                        step_run_id: "sr-gate".to_owned(),
                        node_id: "gate".to_owned(),
                        status: DisplayStatus::Waiting,
                        updated_at: asked.at,
                    },
                    RunStepIndexRow {
                        step_run_id: "sr-build".to_owned(),
                        node_id: "build".to_owned(),
                        status: DisplayStatus::Failed,
                        updated_at: failed.at,
                    },
                ],
                steps_truncated: false,
                artifacts: vec![RunArtifactIndexRow {
                    artifact_id: "art-report".to_owned(),
                    step_run_id: "sr-build".to_owned(),
                    media_type: "text/markdown".to_owned(),
                    version: 2,
                    content_hash: Some("hash-art-report".to_owned()),
                }],
                artifacts_truncated: false,
            }
        );
        assert!(!format!("{index:?}").contains("CANARY"));
        assert_eq!(run_head(&log.store, RUN).await.expect("read"), Some(index.head));
    });
}

#[test]
fn folds_every_step_event_with_the_protocols_mapping() {
    local(async {
        let log = Log::new();
        let result = json!({ "status": "success", "data": {}, "artifactIds": [] });
        for (step, kind, payload) in [
            ("scheduled", None, json!({})),
            ("running", Some("step.started"), json!({ "inputArtifactIds": [] })),
            ("human", Some("step.waiting"), json!({ "on": "human-input" })),
            ("slot", Some("step.waiting"), json!({ "on": "agent-slot" })),
            ("turn", Some("step.waiting"), json!({ "on": "agent-turn" })),
            ("completed", Some("step.completed"), json!({ "result": result })),
            ("cancelled", Some("step.cancelled"), json!({})),
            ("skipped", Some("step.skipped"), json!({ "reason": "not taken" })),
        ] {
            log.scheduled(step, "node").await;
            if let Some(kind) = kind {
                let mut payload = payload;
                payload["stepRunId"] = step.into();
                log.append(kind, payload).await;
            }
        }
        // What a step waited on goes with the wait.
        log.scheduled("resumed", "node").await;
        log.append("step.waiting", json!({ "stepRunId": "resumed", "on": "human-input" }))
            .await;
        log.started("resumed").await;
        assert_eq!(
            statuses(&log.index(100).await),
            [
                ("scheduled", "blocked"),
                ("running", "running"),
                ("human", "waiting"),
                ("slot", "blocked"),
                ("turn", "running"),
                ("completed", "succeeded"),
                ("cancelled", "cancelled"),
                ("skipped", "cancelled"),
                ("resumed", "running"),
            ]
        );
    });
}

#[test]
fn keeps_the_steps_changed_last_and_the_latest_artifacts_in_their_own_order() {
    local(async {
        let log = Log::new();
        for step in ["a", "b", "c", "d"] {
            log.scheduled(step, "node").await;
        }
        for id in ["art-1", "art-2", "art-3"] {
            log.recorded(id, "a").await;
        }
        log.started("a").await;
        let index = log.index(2).await;
        // `a` changed last and `d` was scheduled after the others: both in the order scheduled.
        assert_eq!(statuses(&index), [("a", "running"), ("d", "blocked")]);
        assert!(index.steps_truncated);
        let ids: Vec<_> = index.artifacts.iter().map(|row| row.artifact_id.as_str()).collect();
        assert_eq!(ids, ["art-2", "art-3"]);
        assert!(index.artifacts_truncated);

        let exact = log.index(4).await;
        assert_eq!((exact.steps.len(), exact.steps_truncated), (4, false));
        assert_eq!((exact.artifacts.len(), exact.artifacts_truncated), (3, false));
    });
}

#[test]
fn steps_changed_at_one_time_are_kept_latest_scheduled_first() {
    local(async {
        let log = Log::new();
        for step in ["a", "b", "c"] {
            log.clock.advance(-1000);
            log.scheduled(step, "node").await;
        }
        assert_eq!(statuses(&log.index(2).await), [("b", "blocked"), ("c", "blocked")]);
    });
}

#[test]
fn reads_past_one_page_of_the_log() {
    local(async {
        let log = Log::new();
        for index in 0..130 {
            log.scheduled(&format!("sr-{index}"), "node").await;
            log.started(&format!("sr-{index}")).await;
        }
        let index = log.index(200).await;
        assert_eq!(index.steps.len(), 130);
        assert!(index.steps.iter().all(|step| step.status == DisplayStatus::Running));
        assert_eq!(index.head.observed_seq, 259);
    });
}

/// A run that goes on while it is indexed: one more step is scheduled after each read of its log.
struct Moving(Log);

#[async_trait(?Send)]
impl EventStore for Moving {
    async fn append(&self, _: OrreryEventInput) -> Result<OrreryEvent> {
        Err(OrreryError::plain("the index never writes"))
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        let read = self.0.store.read(run_id).await;
        self.0.scheduled(&format!("later-{}", self.0.clock_ms()), "node").await;
        read
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.0.store.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.0.store.subscribe(listener, filter)
    }
}

impl Log {
    fn clock_ms(&self) -> i64 {
        orrery_base::Clock::now(&self.clock)
    }
}

#[test]
fn stops_at_the_runs_last_event_when_the_index_was_asked_for() {
    local(async {
        let log = Log::new();
        let first = log.scheduled("first", "node").await;
        let index = run_detail_index(&Moving(log), RUN, 100).await;
        let index = index.expect("read").expect("a run");
        assert_eq!(statuses(&index), [("first", "blocked")]);
        assert_eq!(
            index.head,
            RunHead {
                observed_seq: first.seq,
                updated_at: first.at,
            }
        );
    });
}
