//! The intake journal (#450; feedback triggers #1852, experimental flag `feedback-triggers`): the
//! ninth store seam, on the [`DurableInbox`] base. It records what a source observed at a provider,
//! one log per source repository, and the checkpoint of the last complete scan in the same log.
//!
//! - **Identity.** An observation is unique on `(repositoryId, bindingId, kind, nativeId,
//!   contentDigest)`. The same observation again (a replay, a rescan) is a no-op that returns the
//!   stored one; a different `contentDigest` for the same `(kind, nativeId)` is a new observation of
//!   the same event (an edit). `eventId` is derived from that identity, so it is the same on every
//!   backend and never recycled. A deleted event gets a tombstone; nothing is observed for it after
//!   that. The binding is part of the identity because what an observation records (its state, its
//!   baseline membership) is that binding's decision: two bindings on one repository in one store
//!   each keep their own observations, sharing only the log and the content-addressed payloads.
//! - **Order.** `observationSeq` numbers a source's observations gap-free from 0 (the inbox's
//!   `streamSeq` for the `observation` stream); `observedAt` is the store's clock at the write.
//!   Neither ever decides whether something is new.
//! - **Checkpoint after records.** A checkpoint is a record of the same log (`checkpoint` stream),
//!   numbered by `generation` from 1, so it is ordered after every observation it covers by
//!   construction. A writer names the generation it read; another writer that got there first is
//!   `RETRY_CONFLICT` and nothing is written. A scan that read the same pull requests at the same
//!   heads as the last checkpoint appends nothing and gets that checkpoint back, so a quiet source,
//!   polled every minute, does not grow its log toward the inbox's bound.
//! - **Baseline.** Enrollment records what already existed as `baseline` observations, then one
//!   write-once baseline record per binding (`baseline` stream): the open pull requests it read in
//!   full and the highest pull request number at enrollment. A pull request at or below that number
//!   that was not in the baseline is adopted (its existing feedback baselined) the first time a scan
//!   reads it in full, and the adoption is recorded in the same stream. The binding is enrolling
//!   until its baseline record exists.
//! - **Consumers and fencing** are the inbox's: named consumers with their own cursors (the router
//!   is one, a coordinator could be another), and a fence that refuses a writer that lost its lease.
//! - **Another writer's unsettled tail.** A write the inbox refuses because another writer left a
//!   complete record without its newline (`tail-unsettled`: it wrote the record and lost its
//!   acknowledgement) settles that record with the caller's own fence and guard (`settle_tail`) and
//!   is decided again against the log that now includes it. With the caller's `expected_seq`, the
//!   settled record moved past it, so that write is `REVISION_STALE` (`moved`), as for any write.
//! - **Readers never write.** Every read is a read of the log; nothing is cached or repaired.
//! - **No prose.** Records carry ids, digests, states and reason codes. Reviewer text lives in
//!   protected storage, named by `payloadRef`.
//!
//! Files: `<store>/intake/github-<repositoryId>.jsonl` on every durable backend (SQLite included),
//! so no table, migration or store format epoch. See docs/contracts/store-contracts-v1.md.

use std::collections::BTreeSet;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json as js;
use orrery_js::regexp;
use orrery_model::feedback_triggers::refine_feedback_event;
use orrery_model::js::RefineCtx;
use orrery_model::{FeedbackEvent, FeedbackEventKind, FeedbackEventState, FeedbackReasonCode};

use crate::durable_inbox::{
    DurableInbox, InboxAppend, InboxAppended, InboxFence, InboxFenceOptions, InboxGuard, InboxItem, InboxItemQuery,
    InboxRecord, InboxState, InboxWriteOptions, JsonlDurableInbox, JsonlDurableInboxOptions, inbox_digest, is_stale,
    settling_tail,
};
pub use crate::generated::intake_journal::{
    IntakeBaseline, IntakeCheckpoint, IntakeCheckpointPrs, IntakeRecord, StoredAdoption, StoredBaseline,
    StoredCheckpoint, StoredObservation,
};
use crate::store_contracts::{MAX_SAFE_INTEGER, document_version};

/// The store subdirectory every durable backend keeps intake logs in.
pub const INTAKE_JOURNAL_DIR: &str = "intake";
/// At most this many pull requests in one checkpoint: the tracked-PR bound with room to spare.
pub const INTAKE_CHECKPOINT_MAX_PRS: usize = 200;
/// At most this many pull requests in one baseline.
pub const INTAKE_BASELINE_MAX_PRS: usize = 1_000;

const OBSERVATION: &str = "observation";
const CHECKPOINT: &str = "checkpoint";
const BASELINE: &str = "baseline";

/// What a writer supplies for one observation: the event envelope without `eventId`,
/// `observationSeq` and `observedAt`. `state` is `baseline`, `accepted` or `suppressed`.
pub type IntakeObservation = StoredObservation;

/// One observation as read, with its position in the source's log.
#[derive(Clone, Debug, PartialEq)]
pub struct IntakeEntry {
    /// The inbox `seq`: what a consumer's cursor names.
    pub seq: i64,
    pub event: FeedbackEvent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IntakeQuery {
    /// Only entries after this `seq` (exclusive).
    pub after: Option<i64>,
    /// At most this many, oldest first.
    pub limit: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeState {
    /// How many observations the source has.
    pub observations: i64,
    /// The last checkpoint's generation; 0 before the first.
    pub generation: i64,
    /// The inbox's next `seq`.
    pub next_seq: i64,
    pub cursors: IndexMap<String, i64>,
    pub fence: Option<InboxFence>,
}

/// `fence` and `guard` are the inbox's. `expected_seq` is the caller's own revision: the inbox `seq`
/// (`state().next_seq`) its decision was made against. With it, the write happens only at exactly
/// that `seq` (else `REVISION_STALE`, reason `moved`) and is never retried here. Without it, the
/// journal makes its own compare-and-swap: it re-reads the log and decides again on each attempt.
pub type IntakeWriteOptions = InboxWriteOptions;

/// What a write of an observation stored or replayed.
#[derive(Clone, Debug, PartialEq)]
pub struct IntakeObserved {
    pub event: FeedbackEvent,
    pub fresh: bool,
}

/// The event a tombstone is for, and why it is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeTombstone {
    pub repository_id: i64,
    pub binding_id: String,
    pub kind: FeedbackEventKind,
    pub native_id: i64,
    pub reason: FeedbackReasonCode,
}

/// The checkpoint a scan writes, without its generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeScan {
    pub repository_id: i64,
    pub binding_id: String,
    pub completed_at: String,
    pub prs: Vec<IntakeCheckpointPrs>,
}

/// A binding's baseline as read: the record, and the pull requests adopted since.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeBaselineView {
    pub baseline: IntakeBaseline,
    /// Sorted.
    pub adopted: Vec<i64>,
}

/// What `write_baseline` stored or replayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeBaselined {
    pub baseline: IntakeBaseline,
    pub fresh: bool,
}

/// The pull request whose existing feedback was baselined after the baseline itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeAdoption {
    pub repository_id: i64,
    pub binding_id: String,
    pub pr_number: i64,
}

#[async_trait(?Send)]
pub trait IntakeJournal {
    /// Record one observation once; see the module comment.
    async fn observe(&self, observation: IntakeObservation, options: IntakeWriteOptions) -> Result<IntakeObserved>;
    /// Record that `(kind, native_id)` is gone at the provider, as a tombstone of the binding's last
    /// observation of it. `None` when the binding never observed it: there is nothing to tombstone.
    async fn tombstone(&self, target: IntakeTombstone, options: IntakeWriteOptions) -> Result<Option<IntakeObserved>>;
    /// The source's observations, oldest first.
    async fn events(&self, repository_id: i64, query: IntakeQuery) -> Result<Vec<IntakeEntry>>;
    /// The observations after `consumer`'s cursor, at most `limit` of them.
    async fn pending(&self, repository_id: i64, consumer: &str, limit: Option<i64>) -> Result<Vec<IntakeEntry>>;
    /// Move `consumer`'s cursor to `seq` (an entry's `seq`), forward only.
    async fn advance(&self, repository_id: i64, consumer: &str, seq: i64, options: IntakeWriteOptions) -> Result<()>;
    /// Every observation of one event, oldest first: the last is its current one. With `binding_id`,
    /// that binding's only (each binding has its own).
    async fn history(
        &self,
        repository_id: i64,
        kind: FeedbackEventKind,
        native_id: i64,
        binding_id: Option<&str>,
    ) -> Result<Vec<FeedbackEvent>>;
    /// The last checkpoint, if any.
    async fn checkpoint(&self, repository_id: i64) -> Result<Option<IntakeCheckpoint>>;
    /// Write the next checkpoint. `expected_generation` is the generation the writer read (0 for
    /// none); the new one is the next. Another checkpoint written since is `RETRY_CONFLICT`. When the
    /// last one is the same binding's with the same pull requests and heads, nothing is appended and
    /// it is returned as it is, `completedAt` included, once the fence and the guard passed.
    async fn write_checkpoint(
        &self,
        scan: IntakeScan,
        expected_generation: i64,
        options: IntakeWriteOptions,
    ) -> Result<IntakeCheckpoint>;
    /// The binding's baseline, if it was completed. Until then the binding is enrolling.
    async fn baseline(&self, repository_id: i64, binding_id: &str) -> Result<Option<IntakeBaselineView>>;
    /// Write the binding's baseline, once. A replay of the same record (whatever its `completedAt`)
    /// returns the stored one; a different one is `RETRY_CONFLICT`. The caller writes it after the
    /// observations it covers.
    async fn write_baseline(&self, baseline: IntakeBaseline, options: IntakeWriteOptions) -> Result<IntakeBaselined>;
    /// Record that a pull request at or below the baseline's number, and not in it, had its existing
    /// feedback baselined. Idempotent: whether this call wrote it. Refused without a baseline, or for
    /// a pull request that is in the baseline or above its number.
    async fn adopt(&self, target: IntakeAdoption, options: IntakeWriteOptions) -> Result<bool>;
    /// Take the source's fence; every write must present it from then on.
    ///
    /// Behind another writer's unsettled tail, the new holder settles it first only as a takeover:
    /// with its `guard`, which must pass. Without one, a fenced inbox refuses the settle
    /// (`fence-required`) and nothing changes.
    async fn acquire_fence(&self, repository_id: i64, holder: &str, guard: Option<InboxGuard>) -> Result<InboxFence>;
    async fn state(&self, repository_id: i64) -> Result<IntakeState>;
    /// The repository ids that have a log.
    async fn sources(&self) -> Result<Vec<i64>>;
}

fn is_numeric_id(id: i64) -> bool {
    (1..=MAX_SAFE_INTEGER).contains(&id)
}

/// The inbox id of a source repository's log.
pub fn intake_inbox_id(repository_id: i64) -> Result<String> {
    if !is_numeric_id(repository_id) {
        let message = "a source repository id is a positive safe integer".to_owned();
        return Err(invalid("source", message));
    }
    Ok(format!("github-{repository_id}"))
}

/// What makes an observation the one it is.
#[derive(Clone, Copy, Debug)]
pub struct IntakeEventIdentity<'a> {
    pub repository_id: i64,
    pub binding_id: &'a str,
    pub kind: FeedbackEventKind,
    pub native_id: i64,
    pub content_digest: &'a str,
    pub tombstone: bool,
}

/// The stable id of one observation: derived from its identity, the same on every backend.
pub fn intake_event_id(identity: IntakeEventIdentity<'_>) -> String {
    let version = document_version(&json!({
        "repositoryId": identity.repository_id,
        "bindingId": identity.binding_id,
        "kind": identity.kind,
        "nativeId": identity.native_id,
        "contentDigest": identity.content_digest,
        "tombstone": identity.tombstone,
    }));
    format!("iev_{}", &version[..32])
}

/// The inbox body: an observation, a checkpoint, a baseline or an adoption.
pub fn intake_record_schema(raw: Json) -> Result<IntakeRecord> {
    js::from_value(raw).map_err(OrreryError::foreign)
}

// Keys end in a fixed shape after the binding id, so two bindings' keys never coincide.
fn event_key(o: &IntakeObservation) -> String {
    format!("{}:{}:{}", o.source.binding_id, o.kind, o.native_id)
}

fn observation_key(o: &IntakeObservation) -> String {
    format!("{}:{}", event_key(o), o.content_digest)
}

fn tombstone_key(o: &IntakeObservation) -> String {
    format!("{}:tombstone", event_key(o))
}

/// What "the same observation" means under one key: the fields that identify it. A replay whose
/// subject, actor or review differs from the stored one is a conflict, not a no-op.
fn identity_digest(o: &IntakeObservation, tombstone: bool) -> String {
    inbox_digest(&json!({
        "repositoryId": o.source.repository_id,
        "bindingId": o.source.binding_id,
        "kind": o.kind,
        "nativeId": o.native_id,
        "contentDigest": o.content_digest,
        "reviewId": o.review_id,
        "prNumber": o.subject.pr_number,
        "prNodeId": o.subject.pr_node_id,
        "actorId": o.actor.id,
        "tombstone": tombstone,
    }))
}

fn invalid(reason: &str, message: String) -> OrreryError {
    OrreryError::new(ErrorCode::InboxInvalid, message).with_details(json!({ "reason": reason }))
}

fn contended(repository_id: i64) -> OrreryError {
    OrreryError::new(
        ErrorCode::RetryConflict,
        format!("intake {repository_id} kept moving under this write; try again"),
    )
    .with_details(json!({ "reason": "contended", "repositoryId": repository_id }))
}

/// The event an observation stands for, or the paths of what makes it none.
fn event_from(observation: IntakeObservation, seq: i64, at: String) -> std::result::Result<FeedbackEvent, Vec<String>> {
    let event_id = intake_event_id(IntakeEventIdentity {
        repository_id: observation.source.repository_id,
        binding_id: &observation.source.binding_id,
        kind: observation.kind,
        native_id: observation.native_id,
        content_digest: &observation.content_digest,
        tombstone: observation.state == FeedbackEventState::Tombstoned,
    });
    let event = FeedbackEvent {
        event_id,
        source: observation.source,
        subject: observation.subject,
        kind: observation.kind,
        native_id: observation.native_id,
        review_id: observation.review_id,
        review_state: observation.review_state,
        actor: observation.actor,
        observed_at: at,
        observation_seq: seq,
        head_sha: observation.head_sha,
        content_digest: observation.content_digest,
        payload_ref: observation.payload_ref,
        state: observation.state,
        reason: observation.reason,
    };
    let mut ctx = RefineCtx::default();
    refine_feedback_event(&js::to_value(&event), &mut ctx);
    if ctx.issues.is_empty() {
        return Ok(event);
    }
    Err(ctx.issues.into_iter().map(|(path, _)| path.join(".")).collect())
}

/// The event an observation item reads as; a stored record that does not make one fails the read.
fn event_of(item: InboxItem<IntakeRecord>) -> Result<FeedbackEvent> {
    let IntakeRecord::Observation(observation) = item.body else {
        return Err(OrreryError::plain("not an observation"));
    };
    let (seq, repository_id) = (item.seq, observation.source.repository_id);
    event_from(observation, item.stream_seq, item.at).map_err(|_| {
        OrreryError::new(
            ErrorCode::InboxInvalid,
            format!("intake {repository_id}: record {seq} is not an event"),
        )
        .with_details(json!({ "reason": "unreadable", "seq": seq }))
    })
}

fn entry_of(item: InboxItem<IntakeRecord>) -> Result<IntakeEntry> {
    Ok(IntakeEntry {
        seq: item.seq,
        event: event_of(item)?,
    })
}

/// Whether two checkpoints say the same of the source: the binding, and each pull request's head.
fn same_scan(a: &IntakeCheckpoint, b: &IntakeCheckpoint) -> bool {
    let heads = |checkpoint: &IntakeCheckpoint| {
        let prs = checkpoint.prs.iter();
        let mut heads: Vec<_> = prs.map(|pr| format!("{}:{}", pr.number, pr.head_sha)).collect();
        heads.sort();
        heads
    };
    a.binding_id == b.binding_id && heads(a) == heads(b)
}

fn on_stream<'a>(
    records: &'a [InboxRecord<IntakeRecord>],
    stream: &'a str,
) -> impl DoubleEndedIterator<Item = &'a InboxItem<IntakeRecord>> {
    let items = records.iter().filter_map(InboxRecord::as_item);
    items.filter(move |item| item.stream.as_deref() == Some(stream))
}

fn keyed<'a>(records: &'a [InboxRecord<IntakeRecord>], key: &str) -> Option<&'a InboxItem<IntakeRecord>> {
    records
        .iter()
        .filter_map(InboxRecord::as_item)
        .find(|item| item.key == key)
}

/// How many times a write that depends on what it read re-reads after another writer moved the log.
const WRITE_ATTEMPTS: usize = 8;

/// How often to decide a write: once at a caller's own `expected_seq`.
fn attempts(repository_id: i64, expected_seq: Option<i64>) -> Result<usize> {
    match expected_seq {
        None => Ok(WRITE_ATTEMPTS),
        Some(seq) if (0..=MAX_SAFE_INTEGER).contains(&seq) => Ok(1),
        Some(_) => Err(invalid(
            "seq",
            format!("intake {repository_id}: an expected seq is a whole number"),
        )),
    }
}

pub struct InboxIntakeJournal {
    inbox: Rc<dyn DurableInbox<IntakeRecord>>,
}

impl InboxIntakeJournal {
    pub fn new(inbox: Rc<dyn DurableInbox<IntakeRecord>>) -> Self {
        InboxIntakeJournal { inbox }
    }

    async fn append(
        &self,
        inbox_id: &str,
        input: InboxAppend<IntakeRecord>,
        options: &IntakeWriteOptions,
    ) -> Result<InboxAppended<IntakeRecord>> {
        settling_tail(&*self.inbox, inbox_id, options, async || {
            self.inbox.append(inbox_id, input.clone(), options.clone()).await
        })
        .await
    }

    /// [`Self::append`] at the `seq` of the log a write was decided on. `None` when another writer
    /// moved the log since, and the caller presented no revision of its own.
    async fn append_at(
        &self,
        inbox_id: &str,
        input: InboxAppend<IntakeRecord>,
        read: i64,
        options: &IntakeWriteOptions,
    ) -> Result<Option<InboxAppended<IntakeRecord>>> {
        let at_read = IntakeWriteOptions {
            expected_seq: Some(options.expected_seq.unwrap_or(read)),
            ..options.clone()
        };
        match self.append(inbox_id, input, &at_read).await {
            Err(error) if options.expected_seq.is_none() && is_stale(&error, "moved") => Ok(None),
            result => result.map(Some),
        }
    }

    /// Decide against the log, then append at exactly the `seq` that decision saw. `select` makes the
    /// observation from that same read, so what is written always matches the log it extends. With
    /// the caller's `expected_seq`, that is the revision, and nothing is retried.
    async fn write(
        &self,
        repository_id: i64,
        select: impl Fn(&[InboxRecord<IntakeRecord>]) -> Option<IntakeObservation>,
        tombstone: bool,
        options: IntakeWriteOptions,
    ) -> Result<Option<IntakeObserved>> {
        let inbox_id = intake_inbox_id(repository_id)?;
        for _ in 0..attempts(repository_id, options.expected_seq)? {
            let records = self.inbox.read(&inbox_id).await?;
            let Some(observation) = select(&records) else {
                return Ok(None);
            };
            if observation.source.repository_id != repository_id {
                let message = format!("intake {repository_id}: the observation names another repository");
                return Err(invalid("observation", message));
            }
            if let Err(mut issues) = event_from(observation.clone(), 0, "1970-01-01T00:00:00.000Z".to_owned()) {
                issues.truncate(5);
                return Err(OrreryError::new(
                    ErrorCode::InboxInvalid,
                    format!("intake {repository_id}: the observation does not match the event envelope"),
                )
                .with_details(json!({ "reason": "observation", "issues": issues })));
            }
            let gone_key = tombstone_key(&observation);
            let key = if tombstone {
                gone_key.clone()
            } else {
                observation_key(&observation)
            };
            // Nothing is observed of an event after its tombstone; a replay of the tombstone is fine.
            if keyed(&records, &gone_key).is_some() && keyed(&records, &key).is_none() {
                return Err(OrreryError::new(
                    ErrorCode::RetryConflict,
                    format!(
                        "intake {repository_id}: {} {} is tombstoned",
                        observation.kind, observation.native_id
                    ),
                )
                .with_details(json!({ "reason": "tombstoned", "repositoryId": repository_id })));
            }
            let input = InboxAppend {
                key,
                digest: Some(identity_digest(&observation, tombstone)),
                body: IntakeRecord::Observation(observation),
                stream: Some(OBSERVATION.to_owned()),
            };
            let read = records.len() as i64;
            if let Some(InboxAppended { item, fresh }) = self.append_at(&inbox_id, input, read, &options).await? {
                let event = event_of(item)?;
                return Ok(Some(IntakeObserved { event, fresh }));
            }
        }
        Err(contended(repository_id))
    }

    async fn stream(
        &self,
        repository_id: i64,
        stream: &str,
        query: IntakeQuery,
    ) -> Result<Vec<InboxItem<IntakeRecord>>> {
        let query = InboxItemQuery {
            after: query.after,
            limit: query.limit,
            stream: Some(stream.to_owned()),
        };
        self.inbox.items(&intake_inbox_id(repository_id)?, query).await
    }
}

#[async_trait(?Send)]
impl IntakeJournal for InboxIntakeJournal {
    async fn observe(&self, observation: IntakeObservation, options: IntakeWriteOptions) -> Result<IntakeObserved> {
        use FeedbackEventState::{Accepted, Baseline, Suppressed};
        if !matches!(observation.state, Baseline | Accepted | Suppressed) {
            let message = format!(
                "an observation is written as baseline, accepted or suppressed, not {}",
                observation.state
            );
            return Err(invalid("state", message));
        }
        let repository_id = observation.source.repository_id;
        let written = self
            .write(repository_id, |_| Some(observation.clone()), false, options)
            .await?;
        written.ok_or_else(|| OrreryError::plain("an observation always writes or replays"))
    }

    async fn tombstone(&self, target: IntakeTombstone, options: IntakeWriteOptions) -> Result<Option<IntakeObserved>> {
        // The observation a tombstone stands for is chosen from the very log the append extends, on
        // every attempt: an edit that lands first is the one tombstoned, never a stale read of it.
        let select = |records: &[InboxRecord<IntakeRecord>]| {
            let last = on_stream(records, OBSERVATION)
                .rev()
                .find_map(|item| match &item.body {
                    IntakeRecord::Observation(o)
                        if o.source.binding_id == target.binding_id
                            && o.kind == target.kind
                            && o.native_id == target.native_id =>
                    {
                        Some(o.clone())
                    }
                    _ => None,
                })?;
            Some(IntakeObservation {
                state: FeedbackEventState::Tombstoned,
                reason: Some(target.reason),
                payload_ref: None,
                ..last
            })
        };
        self.write(target.repository_id, select, true, options).await
    }

    async fn events(&self, repository_id: i64, query: IntakeQuery) -> Result<Vec<IntakeEntry>> {
        let items = self.stream(repository_id, OBSERVATION, query).await?;
        items.into_iter().map(entry_of).collect()
    }

    async fn pending(&self, repository_id: i64, consumer: &str, limit: Option<i64>) -> Result<Vec<IntakeEntry>> {
        let query = InboxItemQuery {
            after: None,
            limit,
            stream: Some(OBSERVATION.to_owned()),
        };
        let inbox_id = intake_inbox_id(repository_id)?;
        let items = self.inbox.pending(&inbox_id, consumer, query).await?;
        items.into_iter().map(entry_of).collect()
    }

    async fn advance(&self, repository_id: i64, consumer: &str, seq: i64, options: IntakeWriteOptions) -> Result<()> {
        let inbox_id = intake_inbox_id(repository_id)?;
        settling_tail(&*self.inbox, &inbox_id, &options, async || {
            self.inbox.advance(&inbox_id, consumer, seq, options.clone()).await
        })
        .await?;
        Ok(())
    }

    async fn history(
        &self,
        repository_id: i64,
        kind: FeedbackEventKind,
        native_id: i64,
        binding_id: Option<&str>,
    ) -> Result<Vec<FeedbackEvent>> {
        let entries = self.events(repository_id, IntakeQuery::default()).await?;
        let events = entries.into_iter().map(|entry| entry.event);
        Ok(events
            .filter(|event| {
                event.kind == kind
                    && event.native_id == native_id
                    && binding_id.is_none_or(|id| event.source.binding_id == id)
            })
            .collect())
    }

    async fn checkpoint(&self, repository_id: i64) -> Result<Option<IntakeCheckpoint>> {
        let mut items = self.stream(repository_id, CHECKPOINT, IntakeQuery::default()).await?;
        Ok(match items.pop().map(|item| item.body) {
            Some(IntakeRecord::Checkpoint(stored)) => Some(stored.checkpoint),
            _ => None,
        })
    }

    async fn write_checkpoint(
        &self,
        scan: IntakeScan,
        expected_generation: i64,
        options: IntakeWriteOptions,
    ) -> Result<IntakeCheckpoint> {
        if !(0..=MAX_SAFE_INTEGER).contains(&expected_generation) {
            let message = "an expected checkpoint generation is a whole number".to_owned();
            return Err(invalid("generation", message));
        }
        let repository_id = scan.repository_id;
        if !is_numeric_id(repository_id) || scan.prs.len() > INTAKE_CHECKPOINT_MAX_PRS {
            let message = format!("intake {repository_id}: the checkpoint is not valid");
            return Err(invalid("checkpoint", message));
        }
        let checkpoint = IntakeCheckpoint {
            generation: expected_generation + 1,
            repository_id,
            binding_id: scan.binding_id,
            completed_at: scan.completed_at,
            prs: scan.prs,
        };
        let inbox_id = intake_inbox_id(repository_id)?;
        // The key is the generation: two writers that read the same one cannot both write the next.
        let key = format!("checkpoint:{}", checkpoint.generation);
        for _ in 0..attempts(repository_id, options.expected_seq)? {
            let records = self.inbox.read(&inbox_id).await?;
            let stored = keyed(&records, &key).is_some();
            let current = on_stream(&records, CHECKPOINT).count() as i64;
            // A replay of the stored checkpoint returns it; anything else must extend exactly the last one.
            if !stored && current != expected_generation {
                return Err(OrreryError::new(
                    ErrorCode::RetryConflict,
                    format!("intake {repository_id}: the checkpoint moved since it was read"),
                )
                .with_details(json!({
                    "reason": "checkpoint-moved",
                    "repositoryId": repository_id,
                    "expectedGeneration": expected_generation,
                    "generation": current,
                })));
            }
            // Nothing new to say: replay the last checkpoint instead, which the inbox authorizes
            // (fence, then guard) like any write and appends nothing for.
            let unchanged = on_stream(&records, CHECKPOINT).next_back().filter(|last| {
                !stored
                    && matches!(&last.body, IntakeRecord::Checkpoint(last) if same_scan(&last.checkpoint, &checkpoint))
            });
            let (key, body) = match unchanged {
                Some(last) => (last.key.clone(), last.body.clone()),
                None => {
                    let checkpoint = checkpoint.clone();
                    (key.clone(), StoredCheckpoint { checkpoint }.into())
                }
            };
            let input = InboxAppend {
                stream: Some(CHECKPOINT.to_owned()),
                ..InboxAppend::new(key, body)
            };
            let read = records.len() as i64;
            if let Some(appended) = self.append_at(&inbox_id, input, read, &options).await? {
                return match appended.item.body {
                    IntakeRecord::Checkpoint(stored) => Ok(stored.checkpoint),
                    _ => Err(OrreryError::plain("not a checkpoint")),
                };
            }
        }
        Err(contended(repository_id))
    }

    async fn baseline(&self, repository_id: i64, binding_id: &str) -> Result<Option<IntakeBaselineView>> {
        let mut baseline = None;
        let mut adopted = vec![];
        for item in self.stream(repository_id, BASELINE, IntakeQuery::default()).await? {
            match item.body {
                IntakeRecord::Baseline(stored) if stored.baseline.binding_id == binding_id => {
                    baseline = Some(stored.baseline);
                }
                IntakeRecord::Adoption(adoption) if adoption.binding_id == binding_id => {
                    adopted.push(adoption.pr_number);
                }
                _ => {}
            }
        }
        adopted.sort_unstable();
        Ok(baseline.map(|baseline| IntakeBaselineView { baseline, adopted }))
    }

    async fn write_baseline(&self, baseline: IntakeBaseline, options: IntakeWriteOptions) -> Result<IntakeBaselined> {
        let repository_id = baseline.repository_id;
        if !is_numeric_id(repository_id)
            || baseline.max_pr_number < 0
            || baseline.pr_numbers.len() > INTAKE_BASELINE_MAX_PRS
        {
            let message = format!("intake {repository_id}: the baseline is not valid");
            return Err(invalid("baseline", message));
        }
        let pr_numbers = BTreeSet::from_iter(baseline.pr_numbers).into_iter().collect();
        let baseline = IntakeBaseline { pr_numbers, ..baseline };
        // The same baseline taken again (a resumed enrollment) is a replay, whenever it finished.
        let mut same = js::to_value(&baseline);
        same["completedAt"] = Json::Null;
        let input = InboxAppend {
            key: format!("baseline:{}", baseline.binding_id),
            body: StoredBaseline { baseline }.into(),
            digest: Some(inbox_digest(&same)),
            stream: Some(BASELINE.to_owned()),
        };
        let appended = self.append(&intake_inbox_id(repository_id)?, input, &options).await?;
        match appended.item.body {
            IntakeRecord::Baseline(stored) => Ok(IntakeBaselined {
                baseline: stored.baseline,
                fresh: appended.fresh,
            }),
            _ => Err(OrreryError::plain("not a baseline")),
        }
    }

    async fn adopt(&self, target: IntakeAdoption, options: IntakeWriteOptions) -> Result<bool> {
        let IntakeAdoption {
            repository_id,
            binding_id,
            pr_number,
        } = target;
        if !is_numeric_id(pr_number) {
            let message = format!("intake {repository_id}: the adoption is not valid");
            return Err(invalid("adoption", message));
        }
        // The baseline is write-once, so what is checked here cannot change before the append.
        let Some(IntakeBaselineView { baseline, .. }) = self.baseline(repository_id, &binding_id).await? else {
            let message = format!("intake {repository_id}: binding {binding_id} has no baseline to adopt into");
            return Err(invalid("no-baseline", message));
        };
        if pr_number > baseline.max_pr_number || baseline.pr_numbers.contains(&pr_number) {
            return Err(OrreryError::new(
                ErrorCode::InboxInvalid,
                format!("intake {repository_id}: pull request {pr_number} is not adopted by a baseline"),
            )
            .with_details(json!({ "reason": "not-adoptable", "prNumber": pr_number })));
        }
        let key = format!("adoption:{binding_id}:{pr_number}");
        let input = InboxAppend {
            stream: Some(BASELINE.to_owned()),
            ..InboxAppend::new(key, StoredAdoption { binding_id, pr_number }.into())
        };
        let appended = self.append(&intake_inbox_id(repository_id)?, input, &options).await?;
        Ok(appended.fresh)
    }

    async fn acquire_fence(&self, repository_id: i64, holder: &str, guard: Option<InboxGuard>) -> Result<InboxFence> {
        let inbox_id = intake_inbox_id(repository_id)?;
        let options = IntakeWriteOptions {
            guard: guard.clone(),
            ..Default::default()
        };
        settling_tail(&*self.inbox, &inbox_id, &options, async || {
            let options = InboxFenceOptions {
                expected_seq: None,
                guard: guard.clone(),
            };
            self.inbox.acquire_fence(&inbox_id, holder, options).await
        })
        .await
    }

    async fn state(&self, repository_id: i64) -> Result<IntakeState> {
        let inbox_id = intake_inbox_id(repository_id)?;
        let records = self.inbox.read(&inbox_id).await?;
        let InboxState {
            next_seq,
            cursors,
            fence,
        } = self.inbox.state(&inbox_id).await?;
        Ok(IntakeState {
            observations: on_stream(&records, OBSERVATION).count() as i64,
            generation: on_stream(&records, CHECKPOINT).count() as i64,
            next_seq,
            cursors,
            fence,
        })
    }

    async fn sources(&self) -> Result<Vec<i64>> {
        let ids = self.inbox.list().await?;
        let mut sources: Vec<i64> = ids
            .iter()
            .filter(|id| regexp!("^github-[0-9]+$").test(id))
            .filter_map(|id| id.strip_prefix("github-")?.parse().ok())
            .filter(|id| is_numeric_id(*id))
            .collect();
        sources.sort_unstable();
        Ok(sources)
    }
}

/// The intake journal under `<store_dir>/intake`, on any durable backend.
pub fn jsonl_intake_journal(store_dir: &str, options: JsonlDurableInboxOptions) -> InboxIntakeJournal {
    let dir = orrery_sys::path::join(&[store_dir, INTAKE_JOURNAL_DIR]);
    InboxIntakeJournal::new(Rc::new(JsonlDurableInbox::new(dir, intake_record_schema, options)))
}
