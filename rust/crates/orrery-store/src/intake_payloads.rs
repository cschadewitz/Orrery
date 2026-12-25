//! Protected payloads for the intake journal (#450; feedback triggers #1852, experimental flag
//! `feedback-triggers`): the reviewer's text, which the journal never holds.
//!
//! - **Content-addressed.** A payload's name is its content digest, the same digest the journal
//!   records ([`feedback_content_digest`]: SHA-256 of the canonical payload). Writing it again is a
//!   no-op; two observations with the same content share one file.
//! - **Protected.** Each payload is an authenticated, encrypted, owner-only, write-once record
//!   (`orrery_sys::protected_file`), synced with its directory before `put` resolves.
//! - **Read for an event, not for a name.** `get` takes the journal event the payload belongs to.
//!   Its repository and content digest (what the journal recorded) must be the ones `payloadRef`
//!   names, or the read is refused before anything is opened; what is decrypted must then have that
//!   digest and be that event's feedback (kind, id, review state, parent review). A reference alone
//!   proves nothing.
//! - **Matched at the write.** [`observe_with_payload`] refuses a payload that is not the observation's
//!   own feedback: same kind and id, and for a review the same state, for an inline comment the
//!   same parent review.
//! - **Bounded.** A payload is at most [`INTAKE_PAYLOAD_MAX_BYTES`] as canonical JSON, the batch bound:
//!   one that could never fit in a batch is refused before anything is written.
//! - **Order.** `observe_with_payload` writes the payload first, then the journal record. A crash
//!   between them leaves an orphan payload (harmless: nothing names it, and the next scan names it
//!   again); a crash after the record leaves a record the next scan finds already present. The
//!   checkpoint is the caller's last write, after every record its scan made.
//!
//! Files: `<store>/intake-payloads/github-<repositoryId>/<hex>.json` on every durable backend.

use std::cell::RefCell;
use std::collections::HashMap;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, finish, json};
use orrery_js::{json as js, regexp, string};
use orrery_model::{FeedbackEvent, FeedbackEventKind, FeedbackReviewState};
use orrery_sys::path;
use orrery_sys::protected_file::{read_private_json, write_private_json};

pub use crate::generated::intake_payloads::{
    FeedbackPayload, FeedbackPayloadIssueComment, FeedbackPayloadReview, FeedbackPayloadReviewComment,
};
use crate::intake_journal::{IntakeJournal, IntakeObservation, IntakeObserved, IntakeWriteOptions, intake_inbox_id};
use crate::store_contracts::{MAX_SAFE_INTEGER, document_version};

pub const INTAKE_PAYLOAD_DIR: &str = "intake-payloads";
/// The largest payload, as canonical JSON: the batch bound (docs/feedback-triggers.md).
pub const INTAKE_PAYLOAD_MAX_BYTES: usize = 64 * 1024;

/// SHA-256 of the payload's canonical JSON (sorted keys): the journal's `contentDigest`.
pub fn feedback_content_digest(payload: &FeedbackPayload) -> String {
    format!("sha256:{}", document_version(payload))
}

fn invalid(reason: &str, message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::InboxInvalid, message).with_details(json!({ "reason": reason }))
}

/// What `FeedbackPayloadSchema` asks beyond the fields.
fn is_payload(payload: &FeedbackPayload) -> bool {
    let is_id = |id: &i64| (1..=MAX_SAFE_INTEGER).contains(id);
    // A provider allows a body of 65,536 characters; the byte bound is what decides.
    if !is_id(&payload.native_id()) || string::code_point_len(payload.body()) > 65_536 {
        return false;
    }
    match payload {
        FeedbackPayload::Review(_) | FeedbackPayload::IssueComment(_) => true,
        FeedbackPayload::ReviewComment(comment) => {
            comment.review_id.as_ref().is_none_or(is_id)
                && comment.in_reply_to_id.as_ref().is_none_or(is_id)
                && (1..=4096).contains(&string::code_point_len(&comment.path))
        }
    }
}

/// The digest of a payload that may be stored.
fn checked(payload: &FeedbackPayload) -> Result<String> {
    if !is_payload(payload) {
        return Err(invalid("payload", "a feedback payload does not match its schema"));
    }
    let bytes = js::stringify(payload).len();
    if bytes > INTAKE_PAYLOAD_MAX_BYTES {
        let message = format!("a feedback payload of {bytes} bytes is over the bound");
        return Err(OrreryError::new(ErrorCode::InboxInvalid, message).with_details(json!({
            "reason": "payload-too-large",
            "bytes": bytes,
            "max": INTAKE_PAYLOAD_MAX_BYTES,
        })));
    }
    Ok(feedback_content_digest(payload))
}

/// What `put` stored or found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredIntakePayload {
    /// `github-<repositoryId>/<hex>`: what the journal records as `payloadRef`.
    pub payload_ref: String,
    pub content_digest: String,
    pub fresh: bool,
}

#[async_trait(?Send)]
pub trait IntakePayloadStore {
    /// Write `payload` for `repository_id`, durably, once.
    async fn put(&self, repository_id: i64, payload: &FeedbackPayload) -> Result<StoredIntakePayload>;
    /// The payload of `event`, as the journal returned it: refused (`INBOX_INVALID`) unless its
    /// `payloadRef` names the event's own repository and content digest, checked before anything is
    /// opened, and unless what is read has that digest and is that event's feedback. `None` when the
    /// payload is not there.
    async fn get(&self, event: &FeedbackEvent) -> Result<Option<FeedbackPayload>>;
}

/// Whether `payload` is the feedback that is described: the same kind and id, and the fields the
/// journal records about it, the review's state and an inline comment's parent review.
fn belongs_to(
    payload: &FeedbackPayload,
    kind: FeedbackEventKind,
    native_id: i64,
    review_id: Option<i64>,
    review_state: Option<FeedbackReviewState>,
) -> bool {
    if payload.kind() != kind.as_str() || payload.native_id() != native_id {
        return false;
    }
    match payload {
        FeedbackPayload::Review(review) => Some(review.state) == review_state,
        FeedbackPayload::ReviewComment(comment) => comment.review_id.is_some() && comment.review_id == review_id,
        FeedbackPayload::IssueComment(_) => review_id.is_none() && review_state.is_none(),
    }
}

/// The checks `get` makes before it opens anything: the reference is the event's own. Gives back the
/// source directory's name and the digest's digits.
fn expected(event: &FeedbackEvent) -> Result<(String, &str)> {
    let refused = |message| Err(invalid("payload-ref", message));
    let Some(payload_ref) = &event.payload_ref else {
        return refused("the event names no payload");
    };
    if !regexp!("^github-[0-9]+/[0-9a-f]{64}$").test(payload_ref) {
        return refused("not an intake payload reference");
    }
    let (source, hex) = payload_ref.split_once('/').unwrap_or_default();
    let repository_id = source.trim_start_matches("github-").parse().unwrap_or(0);
    if !(1..=MAX_SAFE_INTEGER).contains(&repository_id) {
        return refused("not an intake payload reference");
    }
    if repository_id != event.source.repository_id {
        return refused("the payload reference names another repository than its event");
    }
    if event.content_digest.strip_prefix("sha256:") != Some(hex) {
        return refused("the payload reference names another digest than its event");
    }
    Ok((intake_inbox_id(repository_id)?, hex))
}

/// The payload read for `event`, which must be its own feedback.
fn owned(payload: FeedbackPayload, event: &FeedbackEvent) -> Result<FeedbackPayload> {
    if belongs_to(
        &payload,
        event.kind,
        event.native_id,
        event.review_id,
        event.review_state,
    ) {
        return Ok(payload);
    }
    Err(invalid(
        "payload-mismatch",
        "an intake payload is not its event's feedback",
    ))
}

/// Fails unless `value` is a payload whose digest is `hex`.
fn verified(value: Json, hex: &str) -> Result<FeedbackPayload> {
    let same = document_version(&value) == hex;
    let payload = js::from_value(value).ok().filter(is_payload);
    payload.filter(|_| same).ok_or_else(|| {
        invalid(
            "payload-mismatch",
            "an intake payload does not match the digest it is named by",
        )
    })
}

/// The digits of a digest this module made.
fn hex_of(digest: &str) -> &str {
    digest.trim_start_matches("sha256:")
}

/// Payloads under `<store_dir>/intake-payloads`, encrypted per source directory.
#[derive(Clone, Debug)]
pub struct ProtectedIntakePayloadStore {
    dir: String,
}

impl ProtectedIntakePayloadStore {
    pub fn new(store_dir: &str) -> Self {
        ProtectedIntakePayloadStore {
            dir: path::join(&[store_dir, INTAKE_PAYLOAD_DIR]),
        }
    }

    pub fn dir(&self) -> &str {
        &self.dir
    }
}

#[async_trait(?Send)]
impl IntakePayloadStore for ProtectedIntakePayloadStore {
    async fn put(&self, repository_id: i64, payload: &FeedbackPayload) -> Result<StoredIntakePayload> {
        let content_digest = checked(payload)?;
        let source = intake_inbox_id(repository_id)?;
        let payload_ref = format!("{source}/{}", hex_of(&content_digest));
        let dir = path::join(&[&self.dir, &source]);
        let payload = js::to_value(payload);
        finish(async move {
            let hex = hex_of(&content_digest);
            let name = format!("{hex}.json");
            let fresh = write_private_json(&dir, &name, &payload).await?;
            if !fresh {
                // Already there: the same name is the same digest, but check what is stored rather than assume it.
                verified(read_private_json(&dir, &name).await?.unwrap_or_default(), hex)?;
            }
            Ok(StoredIntakePayload {
                payload_ref,
                content_digest,
                fresh,
            })
        })
        .await
    }

    async fn get(&self, event: &FeedbackEvent) -> Result<Option<FeedbackPayload>> {
        let (source, hex) = expected(event)?;
        let dir = path::join(&[&self.dir, &source]);
        match read_private_json(&dir, &format!("{hex}.json")).await? {
            Some(value) => owned(verified(value, hex)?, event).map(Some),
            None => Ok(None),
        }
    }
}

/// Payloads in this process's memory, as JSON copies. No durability, no encryption. For tests.
#[derive(Default)]
pub struct InMemoryIntakePayloadStore {
    payloads: RefCell<HashMap<String, Json>>,
}

#[async_trait(?Send)]
impl IntakePayloadStore for InMemoryIntakePayloadStore {
    async fn put(&self, repository_id: i64, payload: &FeedbackPayload) -> Result<StoredIntakePayload> {
        let content_digest = checked(payload)?;
        let payload_ref = format!("{}/{}", intake_inbox_id(repository_id)?, hex_of(&content_digest));
        let mut payloads = self.payloads.borrow_mut();
        let fresh = !payloads.contains_key(&payload_ref);
        payloads.insert(payload_ref.clone(), js::to_value(payload));
        Ok(StoredIntakePayload {
            payload_ref,
            content_digest,
            fresh,
        })
    }

    async fn get(&self, event: &FeedbackEvent) -> Result<Option<FeedbackPayload>> {
        let (source, hex) = expected(event)?;
        let stored = self.payloads.borrow().get(&format!("{source}/{hex}")).cloned();
        let payload = stored.map(|value| owned(verified(value, hex)?, event));
        payload.transpose()
    }
}

/// Journal one observation with its payload, in the required order: the payload, synced, then
/// the record that names it. The observation's `content_digest` and `payload_ref` come from the
/// payload, whatever they were. The caller writes the checkpoint only after every record of its scan.
pub async fn observe_with_payload(
    journal: &dyn IntakeJournal,
    payloads: &dyn IntakePayloadStore,
    observation: IntakeObservation,
    payload: &FeedbackPayload,
    options: IntakeWriteOptions,
) -> Result<IntakeObserved> {
    if !is_payload(payload) {
        return Err(invalid("payload", "a feedback payload does not match its schema"));
    }
    let IntakeObservation {
        kind,
        native_id,
        review_id,
        review_state,
        ..
    } = observation;
    if !belongs_to(payload, kind, native_id, review_id, review_state) {
        return Err(invalid(
            "payload",
            "a payload must be its observation's feedback: kind, id, review state and parent review",
        ));
    }
    let stored = payloads.put(observation.source.repository_id, payload).await?;
    let observation = IntakeObservation {
        content_digest: stored.content_digest,
        payload_ref: Some(stored.payload_ref),
        ..observation
    };
    journal.observe(observation, options).await
}
