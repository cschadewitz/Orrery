//! Feedback lanes and sealed batches (#452; experimental flag `feedback-triggers`, #1852): one lane
//! document per `(workspaceId, repositoryId, prNumber)` and one immutable record per sealed batch.
//! Design: docs/feedback-triggers.md, "Lane and batch".
//!
//! Both sit on a [`VersionedDocumentStore`] (memory, file or SQLite), so every write is a
//! compare-and-swap on the stored version, atomic across processes where the backend is.
//!
//! - **Lanes.** A write names the generation it read (`None`: the lane must not exist yet) and
//!   stores `generation + 1`. It also presents the writer's fence token: a token lower than the
//!   one the lane was last written under is refused (`REVISION_STALE`, reason `fenced`), so a
//!   dispatcher that lost its lease cannot write a lane its successor has written. The writer's
//!   `guard` wraps the write (the lease store's `with_ownership`), so a stale holder is refused even
//!   for a lane its successor has not reached yet.
//! - **Batches.** Write-once by `batchId`, which is the digest of the batch's content. The same
//!   batch again is a no-op; another batch under that id is `RETRY_CONFLICT`.
//! - **Dispatch intents.** One per batch, written before the admission call: the exact command
//!   and idempotency key, write-once (another intent for the batch is `RETRY_CONFLICT`). Its
//!   receipt is filled once from the admission's answer and never changed afterwards.
//! - **Readers never write.**

use std::rc::Rc;

use futures_util::future::LocalBoxFuture;
use orrery_base::{ErrorCode, Json, OrreryError, Result, Work, carry, json};
use orrery_js::json as js;
use orrery_model::feedback_triggers::{refine_feedback_batch, refine_feedback_dispatch_intent, refine_feedback_lane};
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackDispatchIntent, FeedbackDispatchIntentReceipt, FeedbackLane,
    FeedbackLaneKey,
};

use crate::document_store::Document;
pub use crate::generated::feedback_lane_store::{StoredFeedbackBatch, StoredFeedbackIntent, StoredFeedbackLane};
use crate::refined::{Refine, refined};
use crate::store_contracts::{ConditionalWriteResult, DocumentQuery, VersionedDocumentStore, document_version};

/// The document id of a lane.
pub fn feedback_lane_id(key: &FeedbackLaneKey) -> String {
    format!("lane:{}:{}:{}", key.workspace_id, key.repository_id, key.pr_number)
}

impl Document for StoredFeedbackLane {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Document for StoredFeedbackBatch {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Document for StoredFeedbackIntent {
    fn id(&self) -> &str {
        &self.id
    }
}

/// Reads a stored document whose `field` has rules of its own.
fn stored<T: serde::de::DeserializeOwned>(raw: Json, field: &str, refine: Refine) -> Result<T> {
    let checked = refined(raw.get(field).cloned().unwrap_or_default(), refine);
    let document = js::from_value(raw).map_err(OrreryError::foreign)?;
    checked.map(|_| document)
}

/// A lane as stored: its document id and the lane.
pub fn stored_feedback_lane_schema(raw: Json) -> Result<StoredFeedbackLane> {
    stored(raw, "lane", refine_feedback_lane)
}

/// A batch as stored: its document id (the batch id) and the batch.
pub fn stored_feedback_batch_schema(raw: Json) -> Result<StoredFeedbackBatch> {
    stored(raw, "batch", refine_feedback_batch)
}

/// A dispatch intent as stored: its document id (the batch id) and the intent.
pub fn stored_feedback_intent_schema(raw: Json) -> Result<StoredFeedbackIntent> {
    stored(raw, "intent", refine_feedback_dispatch_intent)
}

/// Runs the write it is given, or fails to refuse it. The lease store's `with_ownership`, typically.
pub type FeedbackLaneGuard = Rc<dyn for<'a> Fn(Work<'a>) -> LocalBoxFuture<'a, Result<()>>>;

/// Who is writing: its fence token, and the wrapper that checks it still holds its lease.
#[derive(Clone)]
pub struct FeedbackLaneWriter {
    pub fence: i64,
    pub guard: Option<FeedbackLaneGuard>,
}

impl FeedbackLaneWriter {
    /// `write` under the writer's guard, if it has one.
    pub async fn run<T>(&self, write: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        match &self.guard {
            Some(guard) => carry(write, async |write| guard(write).await).await,
            None => write().await,
        }
    }
}

/// One page of lanes.
#[derive(Clone, Debug, PartialEq)]
pub struct FeedbackLanePage {
    pub lanes: Vec<FeedbackLane>,
    /// The cursor for the page after; `None` once the last page is read.
    pub next: Option<String>,
}

fn stale(message: String, details: Json) -> OrreryError {
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(details)
}

fn invalid(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

fn conflict(message: String) -> OrreryError {
    OrreryError::new(ErrorCode::RetryConflict, message)
}

/// A generation as an error names it.
fn or_none(generation: Option<i64>) -> String {
    generation.map_or("none".to_owned(), |generation| generation.to_string())
}

#[derive(Clone)]
pub struct FeedbackLaneStore {
    lanes: Rc<dyn VersionedDocumentStore<StoredFeedbackLane>>,
    batches: Rc<dyn VersionedDocumentStore<StoredFeedbackBatch>>,
    intents: Option<Rc<dyn VersionedDocumentStore<StoredFeedbackIntent>>>,
}

impl FeedbackLaneStore {
    pub fn new(
        lanes: Rc<dyn VersionedDocumentStore<StoredFeedbackLane>>,
        batches: Rc<dyn VersionedDocumentStore<StoredFeedbackBatch>>,
        intents: Option<Rc<dyn VersionedDocumentStore<StoredFeedbackIntent>>>,
    ) -> Self {
        FeedbackLaneStore {
            lanes,
            batches,
            intents,
        }
    }

    fn intent_store(&self) -> Result<&dyn VersionedDocumentStore<StoredFeedbackIntent>> {
        let unsupported = || OrreryError::new(ErrorCode::NotSupported, "this lane store keeps no dispatch intents");
        self.intents.as_deref().ok_or_else(unsupported)
    }

    pub async fn get_intent(&self, batch_id: &str) -> Result<Option<FeedbackDispatchIntent>> {
        let stored = self.intent_store()?.get(batch_id).await?;
        Ok(stored.map(|stored| stored.intent))
    }

    /// Store the dispatch intent for its batch once, before the admission call. The same intent again
    /// (whenever it was built) returns the stored one, with any receipt it has; a different one is
    /// `RETRY_CONFLICT`.
    pub async fn put_intent(
        &self,
        intent: FeedbackDispatchIntent,
        writer: &FeedbackLaneWriter,
    ) -> Result<FeedbackDispatchIntent> {
        let intent = refined(intent, refine_feedback_dispatch_intent)?;
        if intent.receipt.is_some() {
            return Err(invalid("an intent is stored before its receipt exists"));
        }
        let write = async || {
            let document = StoredFeedbackIntent {
                id: intent.batch_id.clone(),
                intent: intent.clone(),
            };
            let current = match self.intent_store()?.put_if_version(document, None).await? {
                ConditionalWriteResult::Written(_) => return Ok(intent.clone()),
                ConditionalWriteResult::Conflict { current } => current,
            };
            match current.map(|current| current.doc.intent) {
                Some(existing) if intent_command(&existing) == intent_command(&intent) => Ok(existing),
                _ => Err(conflict(format!(
                    "another dispatch intent is stored for batch {}",
                    intent.batch_id
                ))),
            }
        };
        writer.run(write).await
    }

    /// Record the admission's receipt on a batch's intent, once. The same receipt again is a no-op.
    pub async fn record_receipt(
        &self,
        batch_id: &str,
        receipt: FeedbackDispatchIntentReceipt,
        writer: &FeedbackLaneWriter,
    ) -> Result<FeedbackDispatchIntent> {
        let write = async || {
            let store = self.intent_store()?;
            let Some(current) = store.get_versioned(batch_id).await? else {
                return Err(invalid(format!("no dispatch intent for batch {batch_id}")));
            };
            let mut intent = current.doc.intent;
            if let Some(stored) = &intent.receipt {
                // A receipt only ever gains what it lacked; nothing it says is replaced.
                let differs = |stored: &Option<String>, given: &Option<String>| {
                    stored.is_some() && given.is_some() && stored != given
                };
                if stored.operation_id != receipt.operation_id
                    || differs(&stored.admission_id, &receipt.admission_id)
                    || differs(&stored.run_id, &receipt.run_id)
                {
                    let message = format!("batch {batch_id}'s receipt already names another admission");
                    return Err(conflict(message));
                }
                let known = |stored: &Option<String>, given: &Option<String>| given.is_none() || stored.is_some();
                if known(&stored.admission_id, &receipt.admission_id) && known(&stored.run_id, &receipt.run_id) {
                    return Ok(intent);
                }
            }
            let had = intent.receipt.take();
            let (admission_id, run_id) = had.map_or((None, None), |had| (had.admission_id, had.run_id));
            intent.receipt = Some(FeedbackDispatchIntentReceipt {
                operation_id: receipt.operation_id,
                admission_id: receipt.admission_id.or(admission_id),
                run_id: receipt.run_id.or(run_id),
            });
            let document = StoredFeedbackIntent {
                id: batch_id.to_owned(),
                intent: intent.clone(),
            };
            let written = store.put_if_version(document, Some(&current.version)).await?;
            if !written.ok() {
                let message = format!("batch {batch_id}'s intent moved while its receipt was written");
                return Err(stale(message, json!({ "reason": "moved" })));
            }
            Ok(intent)
        };
        writer.run(write).await
    }

    pub async fn get(&self, key: &FeedbackLaneKey) -> Result<Option<FeedbackLane>> {
        let stored = self.lanes.get(&feedback_lane_id(key)).await?;
        Ok(stored.map(|stored| stored.lane))
    }

    /// Every lane. `list({ workspaceId, repositoryId })` is this and a filter.
    pub async fn list(&self) -> Result<Vec<FeedbackLane>> {
        let all = self.lanes.list().await?;
        Ok(all.into_iter().map(|stored| stored.lane).collect())
    }

    /// At most `limit` lanes, in lane-id order after the cursor `after` (a `next` this returned
    /// earlier), and the cursor for the page after. Reads at most `limit` documents, whatever their
    /// state.
    pub async fn page(&self, limit: i64, after: Option<String>) -> Result<FeedbackLanePage> {
        let query = DocumentQuery {
            limit: Some(limit),
            after,
            ..Default::default()
        };
        let page = self.lanes.query(query).await?;
        Ok(FeedbackLanePage {
            lanes: page.items.into_iter().map(|stored| stored.lane).collect(),
            next: page.next,
        })
    }

    /// Write `lane`, which must be at generation `expected + 1` (`0` when `expected` is `None`), only
    /// while the stored lane is still at `expected` and was not written under a higher fence.
    pub async fn write(
        &self,
        lane: FeedbackLane,
        expected: Option<i64>,
        writer: &FeedbackLaneWriter,
    ) -> Result<FeedbackLane> {
        let next = refined(lane, refine_feedback_lane)?;
        let id = feedback_lane_id(&next.key);
        if next.generation != expected.map_or(0, |expected| expected + 1) {
            return Err(invalid(format!("a lane write moves its generation by one (lane {id})")));
        }
        let fence = writer.fence;
        if next.fence != fence {
            return Err(invalid(format!(
                "a lane is written under the writer's own fence (lane {id})"
            )));
        }
        let write = async || {
            let current = self.lanes.get_versioned(&id).await?;
            let generation = current.as_ref().map(|current| current.doc.lane.generation);
            if generation != expected {
                let (at, not) = (or_none(generation), or_none(expected));
                return Err(stale(
                    format!("lane {id} is at generation {at}, not {not}"),
                    json!({ "reason": "moved", "generation": generation }),
                ));
            }
            if let Some(current) = &current
                && current.doc.lane.fence > fence
            {
                let written = current.doc.lane.fence;
                return Err(stale(
                    format!("lane {id} was written under fence {written}; fence {fence} is stale"),
                    json!({ "reason": "fenced", "fence": written }),
                ));
            }
            let document = StoredFeedbackLane {
                id: id.clone(),
                lane: next.clone(),
            };
            let version = current.as_ref().map(|current| current.version.as_str());
            if !self.lanes.put_if_version(document, version).await?.ok() {
                let message = format!("lane {id} moved while it was written");
                return Err(stale(message, json!({ "reason": "moved" })));
            }
            Ok(next)
        };
        writer.run(write).await
    }

    pub async fn get_batch(&self, batch_id: &str) -> Result<Option<FeedbackBatch>> {
        let stored = self.batches.get(batch_id).await?;
        Ok(stored.map(|stored| stored.batch))
    }

    /// Store a sealed batch once. Its id must be the digest of its content.
    pub async fn put_batch(&self, batch: FeedbackBatch, writer: &FeedbackLaneWriter) -> Result<FeedbackBatch> {
        let sealed = refined(batch, refine_feedback_batch)?;
        let id = sealed.batch_id.clone();
        if id != feedback_batch_id(&FeedbackBatchContent::of(&sealed)) {
            return Err(invalid("a batch's id is the digest of its content"));
        }
        let write = async || {
            let document = StoredFeedbackBatch {
                id: id.clone(),
                batch: sealed.clone(),
            };
            let current = match self.batches.put_if_version(document, None).await? {
                ConditionalWriteResult::Written(_) => return Ok(sealed),
                ConditionalWriteResult::Conflict { current } => current,
            };
            match current.map(|current| current.doc.batch) {
                Some(existing) if feedback_batch_id(&FeedbackBatchContent::of(&existing)) == id => Ok(existing),
                _ => Err(conflict(format!("another batch is stored as {id}"))),
            }
        };
        writer.run(write).await
    }
}

/// What makes an intent this intent: everything but when it was built and what it got back.
fn intent_command(intent: &FeedbackDispatchIntent) -> String {
    let mut command = js::to_value(intent);
    if let Json::Object(fields) = &mut command {
        fields.shift_remove("receipt");
        fields.shift_remove("createdAt");
    }
    document_version(&command)
}

/// Everything that makes a batch this batch: not when it was sealed.
#[derive(Clone, Copy, Debug)]
pub struct FeedbackBatchContent<'a> {
    pub lane: &'a FeedbackLaneKey,
    pub sequence: i64,
    pub head_sha: &'a str,
    pub binding_id: &'a str,
    pub binding_revision: i64,
    pub profile_digest: &'a str,
    pub rule_version: i64,
    /// In order, with their digests.
    pub events: &'a [FeedbackBatchEvent],
}

impl<'a> FeedbackBatchContent<'a> {
    pub fn of(batch: &'a FeedbackBatch) -> Self {
        FeedbackBatchContent {
            lane: &batch.lane,
            sequence: batch.sequence,
            head_sha: &batch.head_sha,
            binding_id: &batch.binding_id,
            binding_revision: batch.binding_revision,
            profile_digest: &batch.profile_digest,
            rule_version: batch.rule_version,
            events: &batch.events,
        }
    }
}

/// A batch's id: the digest of its content.
pub fn feedback_batch_id(content: &FeedbackBatchContent<'_>) -> String {
    let version = document_version(&json!({
        "lane": content.lane,
        "sequence": content.sequence,
        "headSha": content.head_sha,
        "bindingId": content.binding_id,
        "bindingRevision": content.binding_revision,
        "profileDigest": content.profile_digest,
        "ruleVersion": content.rule_version,
        "events": content.events,
    }));
    format!("sha256:{version}")
}
