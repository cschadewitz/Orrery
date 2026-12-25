//! The trigger reads `orrery serve` answers with the flag on (#1852, #2152; experimental flag
//! `feedback-triggers`): `triggers.list` and `triggers.get` over the stores the pipeline writes
//! (`feedback_files`), instead of only a test's fake source.
//!
//! Reader paths never write. Every method here reads a file whole and parses it (the binding store,
//! the lane, batch and intent documents, the effect outbox's and the intake journal's logs); none
//! takes a lock, repairs a torn tail, creates a directory or moves a cursor. The poller's health is
//! the poller's own in-memory record, and changes are what this process's pipeline reports after a
//! cycle, ids only. A source health is `unknown` until this process has polled it.
//!
//! Experimental, not a certified guard: each read lists its store whole (none is paged on disk), so
//! a read costs what the stores hold.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Listeners, Result, Subscription};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackDispatchIntent, FeedbackEffectIntent, FeedbackEffectOutcome,
    FeedbackEventState, FeedbackLane, FeedbackLaneKey,
};
use orrery_protocol::generated::triggers::TriggerEventCountsView;
use orrery_store::generated::feedback_lane_store::{StoredFeedbackBatch, StoredFeedbackIntent};
use orrery_store::{
    DocumentStore as _, EffectOutbox, FeedbackLaneStore, FileFeedbackBindingStore, IntakeJournal, IntakeQuery,
    JsonFileDocumentStore, feedback_outbox_id,
};

use crate::feedback_files::{feedback_batches, feedback_intents, feedback_lane_store, feedback_outbox_inbox};
use crate::github::{IntakeHealth, IntakeHealthState};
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
            listeners: Listeners::new(),
            health: RefCell::default(),
        }))
    }

    pub fn source(&self) -> Rc<dyn TriggersReadSource> {
        self.0.clone()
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

/// The stores of one workspace, read as they are at each call.
struct StoredTriggers {
    workspace_id: String,
    bindings: Rc<FileFeedbackBindingStore>,
    journal: Rc<dyn IntakeJournal>,
    lanes: FeedbackLaneStore,
    batches: JsonFileDocumentStore<StoredFeedbackBatch>,
    intents: JsonFileDocumentStore<StoredFeedbackIntent>,
    outbox: EffectOutbox<FeedbackEffectIntent, FeedbackEffectOutcome>,
    listeners: Listeners<TriggerChange>,
    health: RefCell<Option<ReadIntakeHealth>>,
}

#[async_trait(?Send)]
impl TriggersReadSource for StoredTriggers {
    async fn bindings(&self) -> Result<Vec<FeedbackBinding>> {
        let mut bindings = self.bindings.list().await?;
        bindings.retain(|binding| binding.workspace_id == self.workspace_id);
        Ok(bindings)
    }

    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        let binding = self.bindings.get(binding_id).await?;
        Ok(binding.filter(|binding| binding.workspace_id == self.workspace_id))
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
        let Some(binding) = self.binding(binding_id).await? else {
            return Ok(counts);
        };
        // The latest observation of each event decides its state.
        let entries = self
            .journal
            .events(binding.repository_id, IntakeQuery::default())
            .await?;
        let mut latest = HashMap::new();
        for event in entries.into_iter().map(|entry| entry.event) {
            if event.source.binding_id != binding_id {
                continue;
            }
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
