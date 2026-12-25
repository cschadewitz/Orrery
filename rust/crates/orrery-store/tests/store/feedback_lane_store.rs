//! Feedback lanes and sealed batches (#452; experimental `feedback-triggers`, #1852): compare-and-swap
//! on the generation, a fence a stale writer cannot pass, and write-once batches.

use std::rc::Rc;

use futures_util::future::join;
use orrery_base::{ErrorCode, OrreryError, json};
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackDispatchIntent, FeedbackDispatchIntentCommand,
    FeedbackDispatchIntentCommandVars, FeedbackDispatchIntentReceipt, FeedbackEventKind, FeedbackLane, FeedbackLaneKey,
    FeedbackLaneQuota, FeedbackLaneState,
};
use orrery_store::{
    Document, FeedbackBatchContent, FeedbackLanePage, FeedbackLaneStore, FeedbackLaneWriter, InMemoryDocumentStore,
    JsonFileDocumentStore, feedback_batch_id, stored_feedback_batch_schema, stored_feedback_intent_schema,
    stored_feedback_lane_schema,
};
use pretty_assertions::assert_eq;

use crate::refusal::assert_refused;
use crate::support::TempDir;

const AT: &str = "2026-12-10T12:00:00.000Z";

/// Run `test` on every backend. The SQLite one is tested with the SQLite stores.
async fn each(test: impl AsyncFn(FeedbackLaneStore)) {
    fn memory<T: Document>() -> Rc<InMemoryDocumentStore<T>> {
        Rc::new(InMemoryDocumentStore::new())
    }
    test(FeedbackLaneStore::new(memory(), memory(), Some(memory()))).await;
    let dir = TempDir::new();
    test(FeedbackLaneStore::new(
        Rc::new(JsonFileDocumentStore::new(
            dir.join("lanes.json"),
            stored_feedback_lane_schema,
        )),
        Rc::new(JsonFileDocumentStore::new(
            dir.join("batches.json"),
            stored_feedback_batch_schema,
        )),
        Some(Rc::new(JsonFileDocumentStore::new(
            dir.join("intents.json"),
            stored_feedback_intent_schema,
        ))),
    ))
    .await;
}

fn key(pr_number: i64) -> FeedbackLaneKey {
    FeedbackLaneKey {
        workspace_id: "ws_1".to_owned(),
        repository_id: 7001,
        pr_number,
    }
}

fn lane(generation: i64, fence: i64) -> FeedbackLane {
    FeedbackLane {
        key: key(42),
        generation,
        fence,
        state: FeedbackLaneState::Idle,
        reason: None,
        active_batch_id: None,
        last_sequence: 0,
        pending: vec![],
        pending_first_at: None,
        pending_last_at: None,
        rounds: 0,
        quota: FeedbackLaneQuota {
            day: "2026-12-10".to_owned(),
            batches: 0,
        },
        updated_at: AT.to_owned(),
    }
}

fn digest(c: &str) -> String {
    format!("sha256:{}", c.repeat(64))
}

/// A batch under the id of its content.
fn sealed(batch: FeedbackBatch) -> FeedbackBatch {
    let batch_id = feedback_batch_id(&FeedbackBatchContent::of(&batch));
    FeedbackBatch { batch_id, ..batch }
}

fn batch() -> FeedbackBatch {
    sealed(FeedbackBatch {
        batch_id: String::new(),
        lane: key(42),
        sequence: 1,
        head_sha: "a".repeat(40),
        binding_id: "fb-1".to_owned(),
        binding_revision: 1,
        profile_digest: digest("d"),
        rule_version: 1,
        events: vec![FeedbackBatchEvent {
            event_id: "fev_1".to_owned(),
            kind: FeedbackEventKind::Review,
            native_id: 1,
            content_digest: digest("b"),
        }],
        sealed_at: AT.to_owned(),
    })
}

fn intent_for(batch_id: String) -> FeedbackDispatchIntent {
    FeedbackDispatchIntent {
        batch_id: batch_id.clone(),
        lane: key(42),
        idempotency_key: "feedback-1".to_owned(),
        principal_id: "feedback-trigger.fb-1".to_owned(),
        command: FeedbackDispatchIntentCommand {
            workflow_id: "address-feedback".to_owned(),
            expected_workflow_revision: "rev-1".to_owned(),
            git_ref: "refs/heads/feature".to_owned(),
            expected_git_ref_object: "a".repeat(40),
            vars: FeedbackDispatchIntentCommandVars {
                batch_id,
                repository_id: 7001,
                pr_number: 42,
            },
        },
        created_at: AT.to_owned(),
        receipt: None,
    }
}

fn intent() -> FeedbackDispatchIntent {
    intent_for(batch().batch_id)
}

fn receipt(admission: Option<(&str, &str)>) -> FeedbackDispatchIntentReceipt {
    FeedbackDispatchIntentReceipt {
        operation_id: "op_1".to_owned(),
        admission_id: admission.map(|(id, _)| id.to_owned()),
        run_id: admission.map(|(_, run)| run.to_owned()),
    }
}

fn writer(fence: i64) -> FeedbackLaneWriter {
    FeedbackLaneWriter { fence, guard: None }
}

#[tokio::test(flavor = "local")]
async fn creates_a_lane_at_generation_0_and_moves_it_one_generation_per_write() {
    each(async |store| {
        store.write(lane(0, 1), None, &writer(1)).await.unwrap();
        let accumulating = FeedbackLane {
            state: FeedbackLaneState::Accumulating,
            pending: vec!["e".to_owned()],
            pending_first_at: Some(AT.to_owned()),
            pending_last_at: Some(AT.to_owned()),
            ..lane(1, 1)
        };
        let written = store.write(accumulating.clone(), Some(0), &writer(1)).await.unwrap();
        assert_eq!(written, accumulating);
        assert_eq!(store.get(&key(42)).await.unwrap(), Some(accumulating.clone()));
        assert_eq!(store.list().await.unwrap(), [accumulating]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn pages_lanes_in_id_order_at_most_limit_per_page_with_a_cursor_to_the_next() {
    each(async |store| {
        for pr_number in [43, 41, 45, 42, 44] {
            let lane = FeedbackLane {
                key: key(pr_number),
                ..lane(0, 1)
            };
            store.write(lane, None, &writer(1)).await.unwrap();
        }
        let numbers = |page: &FeedbackLanePage| page.lanes.iter().map(|l| l.key.pr_number).collect::<Vec<_>>();
        let first = store.page(2, None).await.unwrap();
        assert_eq!(numbers(&first), [41, 42]);
        let second = store.page(2, first.next).await.unwrap();
        assert_eq!(numbers(&second), [43, 44]);
        let last = store.page(2, second.next).await.unwrap();
        assert_eq!((numbers(&last), last.next), (vec![45], None));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_a_write_at_a_generation_it_did_not_read() {
    each(async |store| {
        store.write(lane(0, 1), None, &writer(1)).await.unwrap();
        let refused = store.write(lane(0, 1), None, &writer(1)).await;
        let error = assert_refused(refused, ErrorCode::RevisionStale, json!({ "reason": "moved" }));
        assert_eq!(error.message(), "lane lane:ws_1:7001:42 is at generation 0, not none");
        store.write(lane(1, 1), Some(0), &writer(1)).await.unwrap();
        let refused = store.write(lane(1, 1), Some(0), &writer(1)).await;
        assert_refused(refused, ErrorCode::RevisionStale, json!({ "generation": 1 }));
        let refused = store.write(lane(3, 1), Some(1), &writer(1)).await;
        assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_a_writer_whose_fence_is_lower_than_the_lanes() {
    each(async |store| {
        store.write(lane(0, 2), None, &writer(2)).await.unwrap();
        let refused = store.write(lane(1, 1), Some(0), &writer(1)).await;
        let details = json!({ "reason": "fenced", "fence": 2 });
        assert_refused(refused, ErrorCode::RevisionStale, details);
        let refused = store.write(lane(1, 2), Some(0), &writer(3)).await;
        assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
        store.write(lane(1, 3), Some(0), &writer(3)).await.unwrap();
        assert_eq!(store.get(&key(42)).await.unwrap(), Some(lane(1, 3)));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn writes_nothing_when_the_writers_guard_refuses_a_lease_that_was_lost() {
    each(async |store| {
        let lost = FeedbackLaneWriter {
            fence: 1,
            guard: Some(Rc::new(|_| Box::pin(async { Err(OrreryError::plain("lease lost")) }))),
        };
        let refused = store.write(lane(0, 1), None, &lost).await;
        assert_eq!(refused.unwrap_err().message(), "lease lost");
        let refused = store.put_batch(batch(), &lost).await;
        assert_eq!(refused.unwrap_err().message(), "lease lost");
        assert_eq!(store.get(&key(42)).await.unwrap(), None);
        assert_eq!(store.get_batch(&batch().batch_id).await.unwrap(), None);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn writes_inside_a_guard_that_holds() {
    each(async |store| {
        let holding = FeedbackLaneWriter {
            fence: 1,
            guard: Some(Rc::new(|write| write())),
        };
        store.write(lane(0, 1), None, &holding).await.unwrap();
        assert_eq!(store.get(&key(42)).await.unwrap(), Some(lane(0, 1)));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn lets_one_of_two_writers_at_one_generation_win() {
    each(async |store| {
        store.write(lane(0, 1), None, &writer(1)).await.unwrap();
        let round = async |rounds| {
            let lane = FeedbackLane { rounds, ..lane(1, 1) };
            store.write(lane, Some(0), &writer(1)).await.is_ok()
        };
        let (a, b) = join(round(1), round(2)).await;
        assert!(a != b);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn stores_a_batch_once_by_the_digest_of_its_content() {
    each(async |store| {
        assert_eq!(store.put_batch(batch(), &writer(1)).await.unwrap(), batch());
        // The same batch sealed again later is the stored one.
        let later = FeedbackBatch {
            sealed_at: "2026-12-10T13:00:00.000Z".to_owned(),
            ..batch()
        };
        assert_eq!(store.put_batch(later, &writer(1)).await.unwrap(), batch());
        let other = FeedbackBatch {
            head_sha: "c".repeat(40),
            ..batch()
        };
        let refused = store.put_batch(other, &writer(1)).await;
        assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
        assert_eq!(store.get_batch(&batch().batch_id).await.unwrap(), Some(batch()));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn stores_a_dispatch_intent_once_another_intent_for_the_batch_conflicts() {
    each(async |store| {
        let id = batch().batch_id;
        assert_eq!(store.get_intent(&id).await.unwrap(), None);
        store.put_intent(intent(), &writer(1)).await.unwrap();
        // The same intent again, even built later, is a no-op that answers the stored one.
        let later = FeedbackDispatchIntent {
            created_at: "2026-12-10T12:05:00.000Z".to_owned(),
            ..intent()
        };
        assert_eq!(store.put_intent(later, &writer(1)).await.unwrap(), intent());
        let mut changed = intent();
        changed.command.expected_workflow_revision = "rev-2".to_owned();
        let refused = store.put_intent(changed, &writer(1)).await;
        assert_refused(refused, ErrorCode::RetryConflict, json!({}));
        assert_eq!(store.get_intent(&id).await.unwrap(), Some(intent()));
        // An intent is stored before any receipt exists.
        let with_receipt = FeedbackDispatchIntent {
            receipt: Some(receipt(None)),
            ..intent_for(digest("e"))
        };
        let refused = store.put_intent(with_receipt, &writer(1)).await;
        assert_refused(refused, ErrorCode::ConfigInvalid, json!({}));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn fills_a_receipt_once_it_gains_what_it_lacked_and_never_changes_what_it_said() {
    each(async |store| {
        let id = batch().batch_id;
        let record = async |receipt| store.record_receipt(&id, receipt, &writer(1)).await;
        assert_refused(record(receipt(None)).await, ErrorCode::ConfigInvalid, json!({}));
        store.put_intent(intent(), &writer(1)).await.unwrap();
        record(receipt(None)).await.unwrap();
        let full = receipt(Some(("adm_1", "run_1")));
        assert_eq!(record(full.clone()).await.unwrap().receipt, Some(full.clone()));
        // The same receipt, or part of it, again is a no-op.
        assert_eq!(record(receipt(None)).await.unwrap().receipt, Some(full.clone()));
        let another = record(receipt(Some(("adm_1", "run_2")))).await;
        assert_refused(another, ErrorCode::RetryConflict, json!({}));
        // A receipt on the intent does not make the intent itself a different one.
        let with_receipt = FeedbackDispatchIntent {
            receipt: Some(full),
            ..intent()
        };
        assert_eq!(store.put_intent(intent(), &writer(1)).await.unwrap(), with_receipt);
        assert_eq!(store.get_intent(&id).await.unwrap(), Some(with_receipt));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn a_store_without_intents_says_so() {
    let store = FeedbackLaneStore::new(
        Rc::new(InMemoryDocumentStore::new()),
        Rc::new(InMemoryDocumentStore::new()),
        None,
    );
    let error = assert_refused(store.get_intent("x").await, ErrorCode::NotSupported, json!({}));
    assert_eq!(error.message(), "this lane store keeps no dispatch intents");
}

#[test]
fn a_batch_id_changes_with_any_part_of_the_content_and_not_with_the_seal_time() {
    let id = batch().batch_id;
    // What `feedbackBatchId` of the TypeScript store gives.
    assert_eq!(
        id,
        "sha256:1801876ceed0b703d50ee2b4f70d9cec8f57b8991c281dd46132db3243eaefd0"
    );
    let mut other_event = batch();
    other_event.events[0].content_digest = digest("f");
    for changed in [
        FeedbackBatch { sequence: 2, ..batch() },
        FeedbackBatch {
            head_sha: "c".repeat(40),
            ..batch()
        },
        FeedbackBatch {
            binding_revision: 2,
            ..batch()
        },
        FeedbackBatch {
            profile_digest: digest("e"),
            ..batch()
        },
        FeedbackBatch {
            rule_version: 2,
            ..batch()
        },
        other_event,
    ] {
        assert_ne!(sealed(changed).batch_id, id);
    }
    let later = FeedbackBatch {
        sealed_at: "2026-12-10T13:00:00.000Z".to_owned(),
        ..batch()
    };
    assert_eq!(sealed(later).batch_id, id);
}
