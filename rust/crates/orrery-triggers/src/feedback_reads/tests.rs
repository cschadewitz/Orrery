//! packages/cli/test/feedback-reads-2152.test.ts: the trigger reads over the stores the pipeline
//! writes, read without writing, with the poller's health. Its first case runs the whole pipeline
//! under a daemon; here the same answers are checked over stores written by hand.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use orrery_base::ErrorCode;
use orrery_model::{
    FeedbackBindingPrincipal, FeedbackDispatchIntentReceipt, FeedbackEffectIntentPush, FeedbackEffectOutcomeKind,
    FeedbackEffectOutcomePush, FeedbackEvent, FeedbackEventKind, FeedbackLaneState, FeedbackReasonCode,
};
use orrery_protocol::generated::subscriptions::TriggersChangedParamsKind;
use orrery_protocol::generated::triggers::{TriggersGetParams, TriggersListParams};
use orrery_store::{
    FeedbackBatchContent, InboxFence, InboxGuard, InboxWriteOptions, IntakeAdoption, IntakeBaseline,
    IntakeBaselineView, IntakeBaselined, IntakeCheckpoint, IntakeEntry, IntakeObservation, IntakeObserved, IntakeScan,
    IntakeState, IntakeTombstone, IntakeWriteOptions, JsonlDurableInboxOptions, ProtectedIntakePayloadStore,
    feedback_batch_id, jsonl_intake_journal,
};
use pretty_assertions::assert_eq;

use super::*;
use crate::github::{ReconcileCounts, Saturated};
use crate::testing::intake::{SHA_A, SHA_B, any};
use crate::testing::lanes::{AT, batch_for, binding, digest, intent_for, key_of, lane_with, review_event, unguarded};
use crate::triggers_model::TriggersModel;

fn reads(root: &Path, workspace_id: &str) -> FeedbackReads {
    let root = root.to_str().unwrap();
    let store_dir = format!("{root}/store");
    let journal = jsonl_intake_journal(&store_dir, JsonlDurableInboxOptions::default());
    FeedbackReads::new(FeedbackReadsWiring {
        store_dir,
        workspace_id: workspace_id.to_owned(),
        bindings: Rc::new(FileFeedbackBindingStore::for_config_dir(root)),
        journal: Rc::new(journal),
        payloads: Rc::new(ProtectedIntakePayloadStore::new(&format!("{root}/store"))),
    })
}

/// Every file under `dir` with its size and modification time: what a write would change.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
        let (path, found) = (entry.path(), entry.metadata().unwrap());
        if found.is_dir() {
            files.extend(snapshot(&path));
        } else {
            files.insert(path, (found.len(), found.modified().unwrap()));
        }
    }
    files
}

/// What the journal is given for `event`.
fn observation(event: FeedbackEvent) -> IntakeObservation {
    IntakeObservation {
        review_state: event.review_state,
        payload_ref: event.payload_ref,
        reason: event.reason,
        ..IntakeObservation::new(
            event.source,
            event.subject,
            event.kind,
            event.native_id,
            event.actor,
            event.head_sha,
            event.content_digest,
            event.state,
        )
    }
}

/// Two bindings of repository 7001, in two workspaces that share the store; `ws_1`'s lane is held on
/// its second batch, whose run pushed and does not know how that ended.
struct Written {
    root: tempfile::TempDir,
    batches: [FeedbackBatch; 2],
    push: FeedbackEffectIntentPush,
    outcome: FeedbackEffectOutcomePush,
}

impl Written {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = root.path().join("store").to_str().unwrap().to_owned();
        let bindings = FileFeedbackBindingStore::for_config_dir(root.path().to_str().unwrap());
        for (binding_id, workspace_id) in [("fb-1", "ws_1"), ("fb-2", "ws_2")] {
            let enrolled = FeedbackBinding {
                binding_id: binding_id.to_owned(),
                workspace_id: workspace_id.to_owned(),
                revision: 1,
                ..binding()
            };
            bindings.create(enrolled).await.unwrap();
        }

        let journal = jsonl_intake_journal(&store, JsonlDurableInboxOptions::default());
        let mut suppressed = review_event(7, 902);
        suppressed.state = FeedbackEventState::Suppressed;
        suppressed.reason = Some(FeedbackReasonCode::PrDraft);
        let mut elsewhere = review_event(7, 901);
        elsewhere.source.binding_id = "fb-2".to_owned();
        for event in [review_event(7, 901), suppressed, elsewhere] {
            journal.observe(observation(event), any()).await.unwrap();
        }
        let gone = IntakeTombstone {
            repository_id: 7001,
            binding_id: "fb-1".to_owned(),
            kind: FeedbackEventKind::Review,
            native_id: 901,
            reason: FeedbackReasonCode::EventDeleted,
        };
        journal
            .tombstone(gone, any())
            .await
            .unwrap()
            .expect("nothing to delete");

        let (lanes, writer) = (feedback_lane_store(&store), unguarded(1));
        let first = batch_for(&key_of(7));
        let mut second = FeedbackBatch {
            sequence: 2,
            ..first.clone()
        };
        second.batch_id = feedback_batch_id(&FeedbackBatchContent::of(&second));
        for batch in [&first, &second] {
            lanes.put_batch(batch.clone(), &writer).await.unwrap();
        }
        let other = batch_for(&key_of(8));
        lanes.put_batch(other, &writer).await.unwrap();
        lanes.write(held(&second), None, &writer).await.unwrap();
        lanes.put_intent(intent_for(&second), &writer).await.unwrap();
        let receipt = FeedbackDispatchIntentReceipt {
            operation_id: "op-1".to_owned(),
            admission_id: None,
            run_id: Some("run-1".to_owned()),
        };
        let recorded = lanes.record_receipt(&second.batch_id, receipt, &writer).await;
        recorded.unwrap();

        let outbox = EffectOutbox::new(feedback_outbox_inbox(&store));
        let outbox_id = feedback_outbox_id(7001).unwrap();
        let push = FeedbackEffectIntentPush {
            effect_id: "push-2".to_owned(),
            batch_id: second.batch_id.clone(),
            run_id: "run-1".to_owned(),
            lane: second.lane.clone(),
            created_at: AT.to_owned(),
            r#ref: "refs/heads/feature/x".to_owned(),
            expected_head: SHA_A.to_owned(),
            candidate: SHA_B.to_owned(),
        };
        let earlier = FeedbackEffectIntentPush {
            effect_id: "push-1".to_owned(),
            batch_id: first.batch_id.clone(),
            ..push.clone()
        };
        for intent in [earlier, push.clone()] {
            let intent = FeedbackEffectIntent::Push(intent);
            let written = outbox.record_intent(&outbox_id, intent, InboxWriteOptions::default());
            written.await.unwrap();
        }
        let outcome = FeedbackEffectOutcomePush {
            effect_id: "push-2".to_owned(),
            outcome: FeedbackEffectOutcomeKind::Uncertain,
            reason: Some(FeedbackReasonCode::EffectUncertain),
            at: AT.to_owned(),
            remote_head: None,
        };
        let uncertain = FeedbackEffectOutcome::Push(outcome.clone());
        let written = outbox.record_outcome(&outbox_id, uncertain, InboxWriteOptions::default());
        written.await.unwrap();
        Written {
            root,
            batches: [first, second],
            push,
            outcome,
        }
    }
}

/// The lane of `batch`, whose push waits for a person.
fn held(batch: &FeedbackBatch) -> FeedbackLane {
    FeedbackLane {
        reason: Some(FeedbackReasonCode::VerifyProvisional),
        ..lane_with(batch, FeedbackLaneState::Held)
    }
}

fn counts(accepted: i64, suppressed: i64, tombstoned: i64) -> TriggerEventCountsView {
    TriggerEventCountsView {
        baseline: 0,
        accepted,
        suppressed,
        superseded: 0,
        tombstoned,
    }
}

#[tokio::test(flavor = "local")]
async fn shows_a_lane_with_its_batches_run_and_effects_from_the_stores_and_writes_nothing() {
    let written = Written::new().await;
    let before = snapshot(written.root.path());
    let [first, second] = written.batches;
    let source = reads(written.root.path(), "ws_1").source();

    let bindings = source.bindings().await.unwrap();
    let [enrolled] = &bindings[..] else {
        panic!("{bindings:?}")
    };
    assert_eq!(source.binding("fb-1").await.unwrap().as_ref(), Some(enrolled));
    assert_eq!(source.binding("fb-2").await.unwrap(), None);
    let lanes = source.lanes(enrolled).await.unwrap();
    assert_eq!(lanes, [held(&second)]);

    // Newest first, and only this pull request's.
    let key = key_of(7);
    let newest = std::slice::from_ref(&second);
    assert_eq!(source.batches(&key, 1).await.unwrap(), newest);
    assert_eq!(source.batches(&key, 9).await.unwrap(), [second.clone(), first.clone()]);

    let dispatched = source.dispatch(&second.batch_id).await.unwrap().unwrap();
    assert_eq!(dispatched.receipt.unwrap().run_id.as_deref(), Some("run-1"));
    assert_eq!(source.dispatch(&first.batch_id).await.unwrap(), None);
    let effect = TriggerEffectRecord {
        intent: FeedbackEffectIntent::Push(written.push),
        outcome: Some(FeedbackEffectOutcome::Push(written.outcome)),
    };
    assert_eq!(source.effects(&second.batch_id).await.unwrap(), [effect]);
    let earlier = source.effects(&first.batch_id).await.unwrap();
    assert_eq!(earlier.iter().map(|e| &e.outcome).collect::<Vec<_>>(), [&None]);

    assert_eq!(source.event_counts("fb-1").await.unwrap(), counts(1, 1, 1));
    assert_eq!(source.event_counts("fb-2").await.unwrap(), counts(0, 0, 0));
    // A run is a trigger's only when a dispatch intent recorded it as its admitted run.
    let run = RunTriggerView {
        binding_id: "fb-1".to_owned(),
        repository_id: 7001,
        pr_number: 7,
        batch_id: second.batch_id.clone(),
    };
    let runs = source.run_triggers(&["run-unrelated", "run-1"]).await.unwrap();
    assert_eq!(runs, IndexMap::from([("run-1".to_owned(), run)]));

    // The workspace that shares the store sees its own binding, and nothing of this one's.
    let other = reads(written.root.path(), "ws_2").source();
    let theirs = other.binding("fb-2").await.unwrap().unwrap();
    assert_eq!(other.lanes(&theirs).await.unwrap(), []);
    assert_eq!(other.effects(&second.batch_id).await.unwrap(), []);
    assert_eq!(other.event_counts("fb-2").await.unwrap(), counts(1, 0, 0));
    assert!(other.run_triggers(&["run-1"]).await.unwrap().is_empty());

    // Reader paths never write.
    assert_eq!(snapshot(written.root.path()), before);
}

#[tokio::test(flavor = "local")]
async fn reads_empty_stores_as_empty_and_creates_nothing() {
    let root = tempfile::tempdir().unwrap();
    let source = reads(root.path(), "ws_1").source();
    let model = TriggersModel::new(source.clone(), None);
    let listed = model.list(&TriggersListParams::default()).await.unwrap();
    assert_eq!(listed.triggers, []);
    let missing = model.get(&TriggersGetParams::new("fb_none".to_owned())).await;
    let missing = missing.unwrap_err();
    assert!(missing.is(ErrorCode::TriggerNotFound), "{missing:?}");
    assert_eq!(source.effects(&digest("a")).await.unwrap(), []);
    assert!(source.run_triggers(&["run-1"]).await.unwrap().is_empty());
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

fn polled(state: IntakeHealthState) -> IntakeHealth {
    IntakeHealth {
        binding_id: "fb-1".to_owned(),
        repository_id: 1,
        state,
        reason: None,
        error_kind: None,
        last_scan_at: None,
        last_complete_at: None,
        next_scan_at: AT.to_owned(),
        failures: 0,
        counts: None,
        saturated: None,
    }
}

#[tokio::test(flavor = "local")]
async fn says_the_pollers_health_in_the_protocols_words_unknown_until_it_has_polled() {
    let healthy = TriggerSourceHealth {
        state: TriggerSourceState::Healthy,
        reason: None,
        last_complete_scan_at: None,
        last_scan_at: None,
        dropped: 0,
        saturated_prs: 0,
    };
    for (state, expected) in [
        (IntakeHealthState::Ok, TriggerSourceState::Healthy),
        (IntakeHealthState::Enrolling, TriggerSourceState::Healthy),
        (IntakeHealthState::Backoff, TriggerSourceState::Backoff),
        (IntakeHealthState::Saturated, TriggerSourceState::Saturated),
        (IntakeHealthState::Blocked, TriggerSourceState::Failing),
    ] {
        let expected = TriggerSourceHealth {
            state: expected,
            ..healthy.clone()
        };
        assert_eq!(trigger_source_health(polled(state)), expected, "{state:?}");
    }
    let scanned = IntakeHealth {
        reason: Some(FeedbackReasonCode::SourceSecretUnavailable),
        last_scan_at: Some("b".to_owned()),
        last_complete_at: Some("a".to_owned()),
        counts: Some(ReconcileCounts {
            dropped: 3,
            ..ReconcileCounts::default()
        }),
        saturated: Some(Saturated {
            pull_requests: false,
            pr_numbers: vec![4, 5],
        }),
        ..polled(IntakeHealthState::Ok)
    };
    let expected = TriggerSourceHealth {
        reason: Some(FeedbackReasonCode::SourceSecretUnavailable),
        last_complete_scan_at: Some("a".to_owned()),
        last_scan_at: Some("b".to_owned()),
        dropped: 3,
        saturated_prs: 2,
        ..healthy.clone()
    };
    assert_eq!(trigger_source_health(scanned), expected);

    let root = tempfile::tempdir().unwrap();
    let reads = reads(root.path(), "ws_1");
    let source = reads.source();
    assert_eq!(source.health("fb-1").await.unwrap(), None);
    reads.attach_health(Rc::new(|| vec![polled(IntakeHealthState::Ok)]));
    assert_eq!(source.health("fb-1").await.unwrap(), Some(healthy));
    assert_eq!(source.health("fb-2").await.unwrap(), None);
}

#[test]
fn tells_its_listeners_of_a_change_until_they_leave() {
    let root = tempfile::tempdir().unwrap();
    let reads = reads(root.path(), "ws_1");
    let heard: Rc<RefCell<Vec<TriggerChange>>> = Rc::default();
    let log = heard.clone();
    let listening = reads.source().on_change(Rc::new(move |change| {
        log.borrow_mut().push(change.clone());
    }));
    let change = TriggerChange::new("fb-1", TriggersChangedParamsKind::Lane, AT);
    reads.changed(&change);
    listening.end();
    reads.changed(&change);
    assert_eq!(*heard.borrow(), [change]);
}

/// A journal with nothing in it, during whose next reads the binding is written.
struct Meanwhile {
    bindings: Rc<FileFeedbackBindingStore>,
    writes: Cell<usize>,
    reads: Cell<usize>,
}

#[async_trait(?Send)]
impl IntakeJournal for Meanwhile {
    async fn events(&self, _: i64, _: IntakeQuery) -> Result<Vec<IntakeEntry>> {
        self.reads.set(self.reads.get() + 1);
        if self.writes.get() > 0 {
            self.writes.set(self.writes.get() - 1);
            let now = self.bindings.get("fb-1").await?.unwrap();
            self.bindings.update("fb-1", now.revision, |same| same).await?;
        }
        Ok(vec![])
    }

    // Nothing else is called.
    async fn observe(&self, _: IntakeObservation, _: IntakeWriteOptions) -> Result<IntakeObserved> {
        unreachable!()
    }
    async fn tombstone(&self, _: IntakeTombstone, _: IntakeWriteOptions) -> Result<Option<IntakeObserved>> {
        unreachable!()
    }
    async fn pending(&self, _: i64, _: &str, _: Option<i64>) -> Result<Vec<IntakeEntry>> {
        unreachable!()
    }
    async fn advance(&self, _: i64, _: &str, _: i64, _: IntakeWriteOptions) -> Result<()> {
        unreachable!()
    }
    async fn history(&self, _: i64, _: FeedbackEventKind, _: i64, _: Option<&str>) -> Result<Vec<FeedbackEvent>> {
        unreachable!()
    }
    async fn checkpoint(&self, _: i64) -> Result<Option<IntakeCheckpoint>> {
        unreachable!()
    }
    async fn write_checkpoint(&self, _: IntakeScan, _: i64, _: IntakeWriteOptions) -> Result<IntakeCheckpoint> {
        unreachable!()
    }
    async fn baseline(&self, _: i64, _: &str) -> Result<Option<IntakeBaselineView>> {
        unreachable!()
    }
    async fn write_baseline(&self, _: IntakeBaseline, _: IntakeWriteOptions) -> Result<IntakeBaselined> {
        unreachable!()
    }
    async fn adopt(&self, _: IntakeAdoption, _: IntakeWriteOptions) -> Result<bool> {
        unreachable!()
    }
    async fn acquire_fence(&self, _: i64, _: &str, _: Option<InboxGuard>) -> Result<InboxFence> {
        unreachable!()
    }
    async fn state(&self, _: i64) -> Result<IntakeState> {
        unreachable!()
    }
    async fn sources(&self) -> Result<Vec<i64>> {
        unreachable!()
    }
}

/// packages/cli/test/feedback-control-454.test.ts, "answers a snapshot only of a binding that did not
/// change while its journal was read".
#[tokio::test(flavor = "local")]
async fn answers_a_snapshot_only_of_a_binding_that_did_not_change_while_its_journal_was_read() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_str().unwrap();
    let bindings = Rc::new(FileFeedbackBindingStore::for_config_dir(dir));
    let enrolled = FeedbackBinding {
        binding_id: "fb-1".to_owned(),
        workspace_id: "ws_1".to_owned(),
        revision: 1,
        ..binding()
    };
    bindings.create(enrolled.clone()).await.unwrap();
    let journal = Rc::new(Meanwhile {
        bindings: bindings.clone(),
        writes: Cell::new(0),
        reads: Cell::new(0),
    });
    let store_dir = format!("{dir}/store");
    let intake = FeedbackReads::new(FeedbackReadsWiring {
        workspace_id: "ws_1".to_owned(),
        bindings: bindings.clone(),
        payloads: Rc::new(ProtectedIntakePayloadStore::new(&store_dir)),
        journal: journal.clone(),
        store_dir,
    })
    .intake();
    let held = async || intake.binding("fb-1").await.unwrap();
    let first = held().await.unwrap();
    // Written once during the read: read again, and the later generation is the answer.
    journal.writes.set(1);
    let snapshot = intake.current("fb-1", "iev_none").await.unwrap();
    assert_eq!(journal.reads.get(), 2);
    assert_eq!((snapshot.binding, snapshot.event), (held().await, None));
    assert_ne!(held().await.unwrap().generation, first.generation);
    // Written on every read: refused, never answered from two states.
    journal.writes.set(100);
    let refused = intake.current("fb-1", "iev_none").await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale), "{refused}");
    // Removed and enrolled again under the same id, at a revision seen before: another generation.
    let later = held().await.unwrap();
    let FeedbackBinding { revision, .. } = bindings.get("fb-1").await.unwrap().unwrap();
    bindings.remove("fb-1", revision).await.unwrap();
    let gone = intake.current("fb-1", "iev_none").await.unwrap();
    assert_eq!((gone.binding, gone.event), (None, None));
    let principal = FeedbackBindingPrincipal {
        id: "feedback-trigger.fb-1".to_owned(),
        credential_id: "cred_other".to_owned(),
    };
    let again = FeedbackBinding {
        principal: Some(principal),
        ..enrolled
    };
    bindings.create(again).await.unwrap();
    let again = held().await.unwrap();
    let generations = HashSet::from([first.generation, later.generation, again.generation]);
    assert_eq!(generations.len(), 3);
}
