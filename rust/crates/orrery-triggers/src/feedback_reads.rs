//! The trigger reads `orrery serve` answers with the flag on (#1852, #2152; experimental flag
//! `feedback-triggers`): `triggers.list` and `triggers.get` over the stores the pipeline writes
//! (`feedback_files`), and `intake.list` and `intake.get` over the intake journal and its protected
//! payloads (#454).
//!
//! Reader paths never write. Every method here reads a file whole and parses it (the binding store,
//! the lane, batch and intent documents, the effect outbox's and the intake journal's logs); none
//! takes a lock, repairs a torn tail, creates a directory or moves a cursor. The poller's health is
//! the poller's own in-memory record, and changes are what this process's pipeline reports after a
//! cycle, ids only. A source health is `unknown` until this process has polled it.
//!
//! The intake reads show a binding and its observation as they stood at one moment (`current`),
//! though they are in two files: the binding is read before and after the journal, and the answer
//! is given only when both reads found the same generation. A generation is the digest of the whole
//! stored binding, its revision and its credential's id included, so it changes with every write and
//! a binding enrolled again under the same id never repeats one: equal at both ends means unchanged
//! between them, when the journal was read.
//!
//! Experimental, not a certified guard: each read lists its store whole (none is paged on disk), so
//! a read costs what the stores hold.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Listeners, OrreryError, Result, Subscription, json};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackDispatchIntent, FeedbackEffectIntent, FeedbackEffectOutcome, FeedbackEvent,
    FeedbackEventState, FeedbackLane, FeedbackLaneKey,
};
use orrery_protocol::generated::triggers::TriggerEventCountsView;
use orrery_store::generated::feedback_lane_store::{StoredFeedbackBatch, StoredFeedbackIntent};
use orrery_store::generated::intake_payloads::FeedbackPayload;
use orrery_store::{
    DocumentStore as _, EffectOutbox, FeedbackLaneStore, FileFeedbackBindingStore, IntakeJournal, IntakePayloadStore,
    IntakeQuery, JsonFileDocumentStore, document_version, feedback_content_digest, feedback_outbox_id,
};

use crate::feedback_files::{feedback_batches, feedback_intents, feedback_lane_store, feedback_outbox_inbox};
use crate::github::{IntakeHealth, IntakeHealthState};
use crate::intake_model::{IntakeBinding, IntakePayload, IntakeReadSource, IntakeSnapshot};
use crate::triggers_control::TriggerHeldRun;
use crate::triggers_model::{
    RunTriggerView, TriggerChange, TriggerChangeListener, TriggerEffectRecord, TriggerSourceHealth, TriggerSourceState,
    TriggersReadSource,
};

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct FeedbackReadsWiring {
    pub store_dir: String,
    pub workspace_id: String,
    /// Only `list` and `get` are called.
    pub bindings: Rc<FileFeedbackBindingStore>,
    /// Only `events` is called.
    pub journal: Rc<dyn IntakeJournal>,
    /// The protected payloads behind the journal; only `get` is called.
    pub payloads: Rc<dyn IntakePayloadStore>,
}

/// Every source's health now, as the poller records it.
pub type ReadIntakeHealth = Rc<dyn Fn() -> Vec<IntakeHealth>>;

/// The read source, with the seams the running poller and pipeline fill in once they start. Clones
/// are the same reads.
#[derive(Clone)]
pub struct FeedbackReads(Rc<StoredTriggers>);

impl FeedbackReads {
    pub fn new(wiring: FeedbackReadsWiring) -> Self {
        let store_dir = &wiring.store_dir;
        FeedbackReads(Rc::new(StoredTriggers {
            lanes: feedback_lane_store(store_dir),
            batches: feedback_batches(store_dir),
            intents: feedback_intents(store_dir),
            outbox: EffectOutbox::new(feedback_outbox_inbox(store_dir)),
            workspace_id: wiring.workspace_id,
            bindings: wiring.bindings,
            journal: wiring.journal,
            payloads: wiring.payloads,
            listeners: Listeners::new(),
            health: RefCell::default(),
        }))
    }

    pub fn source(&self) -> Rc<dyn TriggersReadSource> {
        self.0.clone()
    }

    pub fn workspace_id(&self) -> &str {
        &self.0.workspace_id
    }

    /// What `intake.list` and `intake.get` read.
    pub fn intake(&self) -> Rc<dyn IntakeReadSource> {
        self.0.clone()
    }

    /// The runs the binding's lanes hold now, for a pause that also cancels: each lane's active batch
    /// whose dispatch intent recorded its admitted run. A run that has ended may still be among them.
    pub async fn held_runs(&self, binding: &FeedbackBinding) -> Result<Vec<TriggerHeldRun>> {
        let stores = &self.0;
        let mut held = Vec::new();
        for lane in stores.lanes(binding).await? {
            let Some(batch_id) = lane.active_batch_id else { continue };
            let batch = stores.lanes.get_batch(&batch_id).await?;
            let intent = stores.lanes.get_intent(&batch_id).await?;
            let run_id = intent
                .and_then(|intent| intent.receipt)
                .and_then(|receipt| receipt.run_id);
            let (Some(batch), Some(run_id)) = (batch, run_id) else {
                continue;
            };
            if batch.binding_id == binding.binding_id {
                held.push(TriggerHeldRun {
                    run_id,
                    binding_id: batch.binding_id,
                    batch_id: batch.batch_id,
                    binding_revision: batch.binding_revision,
                });
            }
        }
        Ok(held)
    }

    /// The poller whose health the reads show; until then every source is `unknown`.
    pub fn attach_health(&self, health: ReadIntakeHealth) {
        self.0.health.replace(Some(health));
    }

    /// Tell `triggers.changed` subscribers about a change this process made.
    pub fn changed(&self, change: &TriggerChange) {
        self.0.listeners.emit(change);
    }
}

/// The poller's record as the read model takes it: its state in the protocol's words.
pub fn trigger_source_health(health: IntakeHealth) -> TriggerSourceHealth {
    TriggerSourceHealth {
        state: match health.state {
            IntakeHealthState::Blocked => TriggerSourceState::Failing,
            IntakeHealthState::Backoff => TriggerSourceState::Backoff,
            IntakeHealthState::Saturated => TriggerSourceState::Saturated,
            IntakeHealthState::Ok | IntakeHealthState::Enrolling => TriggerSourceState::Healthy,
        },
        reason: health.reason,
        last_complete_scan_at: health.last_complete_at,
        last_scan_at: health.last_scan_at,
        dropped: health.counts.map_or(0, |counts| counts.dropped),
        saturated_prs: health
            .saturated
            .map_or(0, |saturated| saturated.pr_numbers.len() as i64),
    }
}

/// How often `current` reads again when the binding was written while it read.
const SNAPSHOT_ATTEMPTS: usize = 5;

/// The binding as the intake reads hold it; see the module comment for its generation.
fn intake_binding(binding: &FeedbackBinding) -> IntakeBinding {
    IntakeBinding {
        repository_id: binding.repository_id,
        generation: document_version(binding),
    }
}

/// The stores of one workspace, read as they are at each call.
struct StoredTriggers {
    workspace_id: String,
    bindings: Rc<FileFeedbackBindingStore>,
    journal: Rc<dyn IntakeJournal>,
    payloads: Rc<dyn IntakePayloadStore>,
    lanes: FeedbackLaneStore,
    batches: JsonFileDocumentStore<StoredFeedbackBatch>,
    intents: JsonFileDocumentStore<StoredFeedbackIntent>,
    outbox: EffectOutbox<FeedbackEffectIntent, FeedbackEffectOutcome>,
    listeners: Listeners<TriggerChange>,
    health: RefCell<Option<ReadIntakeHealth>>,
}

impl StoredTriggers {
    /// The binding, by id, when it is this workspace's.
    async fn ours(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        let binding = self.bindings.get(binding_id).await?;
        Ok(binding.filter(|binding| binding.workspace_id == self.workspace_id))
    }

    /// Every observation under the binding, in the journal's order.
    async fn observations(&self, binding: &FeedbackBinding) -> Result<impl Iterator<Item = FeedbackEvent>> {
        let query = IntakeQuery::default();
        let entries = self.journal.events(binding.repository_id, query).await?;
        let events = entries.into_iter().map(|entry| entry.event);
        Ok(events.filter(|event| event.source.binding_id == binding.binding_id))
    }
}

#[async_trait(?Send)]
impl IntakeReadSource for StoredTriggers {
    async fn binding(&self, binding_id: &str) -> Result<Option<IntakeBinding>> {
        Ok(self.ours(binding_id).await?.as_ref().map(intake_binding))
    }

    async fn events(&self, binding_id: &str, after: Option<i64>, limit: usize) -> Result<Vec<FeedbackEvent>> {
        let Some(binding) = self.ours(binding_id).await? else {
            return Ok(vec![]);
        };
        let observations = self.observations(&binding).await?;
        let later = observations.filter(|event| after.is_none_or(|after| event.observation_seq > after));
        Ok(later.take(limit).collect())
    }

    async fn current(&self, binding_id: &str, event_id: &str) -> Result<IntakeSnapshot> {
        let mut before = self.ours(binding_id).await?;
        for _ in 0..SNAPSHOT_ATTEMPTS {
            let Some(binding) = before else {
                return Ok(IntakeSnapshot {
                    binding: None,
                    event: None,
                });
            };
            let event = self
                .observations(&binding)
                .await?
                .find(|event| event.event_id == event_id);
            let after = self.ours(binding_id).await?;
            let held = intake_binding(&binding);
            if after.as_ref().map(intake_binding).as_ref() == Some(&held) {
                return Ok(IntakeSnapshot {
                    binding: Some(held),
                    event,
                });
            }
            before = after;
        }
        let message = format!("{binding_id} kept changing while it was read; read it again");
        let details = json!({ "bindingId": binding_id, "eventId": event_id });
        Err(OrreryError::new(ErrorCode::RevisionStale, message).with_details(details))
    }

    async fn payload(&self, event: &FeedbackEvent) -> Result<Option<IntakePayload>> {
        // The store refuses a payload that is not this event's own, or not of its digest.
        let Some(payload) = self.payloads.get(event).await? else {
            return Ok(None);
        };
        let content_digest = feedback_content_digest(&payload);
        let (body, path, line) = match payload {
            FeedbackPayload::ReviewComment(comment) => (comment.body, Some(comment.path), comment.line),
            FeedbackPayload::Review(review) => (review.body, None, None),
            FeedbackPayload::IssueComment(comment) => (comment.body, None, None),
        };
        Ok(Some(IntakePayload {
            content_digest,
            body,
            path,
            line,
        }))
    }
}

#[async_trait(?Send)]
impl TriggersReadSource for StoredTriggers {
    async fn bindings(&self) -> Result<Vec<FeedbackBinding>> {
        let mut bindings = self.bindings.list().await?;
        bindings.retain(|binding| binding.workspace_id == self.workspace_id);
        Ok(bindings)
    }

    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        self.ours(binding_id).await
    }

    async fn lanes(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackLane>> {
        let mut lanes = self.lanes.list().await?;
        lanes.retain(|FeedbackLane { key, .. }| {
            key.workspace_id == self.workspace_id && key.repository_id == binding.repository_id
        });
        Ok(lanes)
    }

    async fn batches(&self, lane: &FeedbackLaneKey, limit: usize) -> Result<Vec<FeedbackBatch>> {
        let sealed = self.batches.list().await?.into_iter().map(|stored| stored.batch);
        let mut batches: Vec<_> = sealed.filter(|batch| batch.lane == *lane).collect();
        batches.sort_by_key(|batch| Reverse(batch.sequence));
        batches.truncate(limit);
        Ok(batches)
    }

    async fn dispatch(&self, batch_id: &str) -> Result<Option<FeedbackDispatchIntent>> {
        self.lanes.get_intent(batch_id).await
    }

    async fn effects(&self, batch_id: &str) -> Result<Vec<TriggerEffectRecord>> {
        let batch = self.lanes.get_batch(batch_id).await?;
        let Some(batch) = batch.filter(|batch| batch.lane.workspace_id == self.workspace_id) else {
            return Ok(vec![]);
        };
        // The outbox keeps one log per repository; its views are in the order their intents were
        // written.
        let mut views = self.outbox.list(&feedback_outbox_id(batch.lane.repository_id)?).await?;
        views.retain(|view| view.intent.batch_id() == batch_id);
        let record = |view: orrery_store::EffectView<_, _>| TriggerEffectRecord {
            intent: view.intent,
            outcome: view.outcome.or(view.uncertain),
        };
        Ok(views.into_iter().map(record).collect())
    }

    async fn health(&self, binding_id: &str) -> Result<Option<TriggerSourceHealth>> {
        let read = self.health.borrow().clone();
        let records = read.map_or_else(Vec::new, |read| read());
        let mut records = records.into_iter();
        let record = records.find(|record| record.binding_id == binding_id);
        Ok(record.map(trigger_source_health))
    }

    async fn event_counts(&self, binding_id: &str) -> Result<TriggerEventCountsView> {
        let mut counts = TriggerEventCountsView {
            baseline: 0,
            accepted: 0,
            suppressed: 0,
            superseded: 0,
            tombstoned: 0,
        };
        let Some(binding) = self.ours(binding_id).await? else {
            return Ok(counts);
        };
        // The latest observation of each event decides its state.
        let mut latest = HashMap::new();
        for event in self.observations(&binding).await? {
            let seen = latest
                .entry(event.event_id)
                .or_insert((event.observation_seq, event.state));
            if seen.0 < event.observation_seq {
                *seen = (event.observation_seq, event.state);
            }
        }
        for (_, state) in latest.into_values() {
            *match state {
                FeedbackEventState::Baseline => &mut counts.baseline,
                FeedbackEventState::Accepted => &mut counts.accepted,
                FeedbackEventState::Suppressed => &mut counts.suppressed,
                FeedbackEventState::Superseded => &mut counts.superseded,
                FeedbackEventState::Tombstoned => &mut counts.tombstoned,
            } += 1;
        }
        Ok(counts)
    }

    async fn run_triggers(&self, run_ids: &[&str]) -> Result<IndexMap<String, RunTriggerView>> {
        let mut triggers = IndexMap::new();
        if run_ids.is_empty() {
            return Ok(triggers);
        }
        // Only a run a dispatch intent recorded as its admitted run, with the batch that intent names.
        for StoredFeedbackIntent { intent, .. } in self.intents.list().await? {
            let admitted = intent.receipt.and_then(|receipt| receipt.run_id);
            let admitted = admitted.filter(|run_id| run_ids.contains(&run_id.as_str()));
            let Some(run_id) = admitted.filter(|_| intent.lane.workspace_id == self.workspace_id) else {
                continue;
            };
            let sealed = self.lanes.get_batch(&intent.batch_id).await?;
            let Some(sealed) = sealed.filter(|sealed| sealed.lane == intent.lane) else {
                continue;
            };
            let trigger = RunTriggerView {
                binding_id: sealed.binding_id,
                repository_id: intent.lane.repository_id,
                pr_number: intent.lane.pr_number,
                batch_id: intent.batch_id,
            };
            triggers.insert(run_id, trigger);
        }
        Ok(triggers)
    }

    fn on_change(&self, listener: TriggerChangeListener) -> Subscription {
        self.listeners.subscribe(move |change| listener(change))
    }
}
