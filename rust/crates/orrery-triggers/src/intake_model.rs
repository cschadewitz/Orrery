//! The intake journal's daemon reads (#1852, protocol 2.80; experimental flag `feedback-triggers`).
//!
//! `intake.list` and `intake.get` are answered from an `IntakeReadSource`: a read-only view of the
//! intake journal and the protected payloads behind it. The source has no method that writes, and
//! this model calls nothing else, so a read never moves a consumer cursor, marks an event seen or
//! rebuilds a projection. Envelopes never carry the text or where it is kept (`payloadRef`); the
//! text is read only for `intake.get` with `payload: true`, and only when `may_read_payload` says
//! the caller holds `artifacts.read` as well (the server decides that from the current credential).
//!
//! Feedback text is returned only for exactly what was asked, as it stands when the answer leaves:
//! - **Bound to identity.** The observation must be the requested `eventId` under the requested
//!   binding and that binding's repository, and the text must be the one the source verified against
//!   the observation's `contentDigest`. Any other answer from the source is refused, never shown.
//!   The binding is held to its `generation` as well as its id, so a binding removed and enrolled
//!   again under the same id is a different binding.
//! - **One snapshot at the disclosure boundary.** Reading the binding, the observation and
//!   protected storage takes time, during which a credential can be revoked, a binding unenrolled
//!   or rebound, or an observation compacted. After the text is read, the binding and the
//!   observation are read again in one `current` call, which the source answers from a single
//!   consistent state taken no earlier than the call: the binding must be at the same generation
//!   and the observation unchanged, both in that one state. That is the last await; then, with
//!   nothing awaited after it, `may_read_payload` is asked again. A change refuses the call and no
//!   text is sent. A change the source commits after that state is taken is ordered after this
//!   read, as for any read. Envelope-only reads (`intake.list`, and `intake.get` without
//!   `payload`) never open protected storage and are not held to the text's rule.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::MethodContext;
use orrery_auth::errors::auth_forbidden;
use orrery_base::{Clock, ErrorCode, OrreryError, Result, json, system_clock};
use orrery_js::string;
use orrery_model::{FeedbackActorType, FeedbackEvent, FeedbackProvider};
use orrery_protocol::generated::intake::{
    INTAKE_PAGE_DEFAULT, INTAKE_PAYLOAD_MAX, IntakeEventView, IntakeEventViewActor, IntakeEventViewActorType,
    IntakeEventViewProvider, IntakeGetParams, IntakeGetResult, IntakeListParams, IntakeListResult, IntakePayloadView,
    IntakePayloadViewGone, IntakePayloadViewPresent,
};

use crate::triggers_model::trigger_not_found;

#[cfg(test)]
mod tests;

/// One observation's feedback text, as protected storage holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakePayload {
    /// The digest protected storage verified this text against when it read it: the payload's name.
    /// The model shows the text only when this is the observation's `contentDigest`.
    pub content_digest: String,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<i64>,
}

/// A binding as the intake reads hold it: its repository, and the generation it was read at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeBinding {
    /// The repository the binding watches, by provider id.
    pub repository_id: i64,
    /// Changes on every change to the binding, and never repeats for a binding id: a binding removed
    /// and enrolled again under the same id has a different generation, though its revision restarts.
    pub generation: String,
}

/// The binding and one of its observations, read together from one consistent state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeSnapshot {
    /// Absent when no such binding is in this workspace.
    pub binding: Option<IntakeBinding>,
    /// Absent when the binding has no such observation.
    pub event: Option<FeedbackEvent>,
}

/// What the reads need from the intake journal and protected storage, and nothing that writes.
#[async_trait(?Send)]
pub trait IntakeReadSource {
    /// The binding, by id; absent when no such binding is in this workspace.
    async fn binding(&self, binding_id: &str) -> Result<Option<IntakeBinding>>;
    /// The binding's observations with `observationSeq` above `after`, in order, at most `limit`.
    async fn events(&self, binding_id: &str, after: Option<i64>, limit: usize) -> Result<Vec<FeedbackEvent>>;
    /// The binding and one observation (by Orrery's id) as they both stand at one moment, no earlier
    /// than this call: one read of one consistent state, never two reads that something could change
    /// between. The disclosure check of `intake.get` is decided on this answer alone.
    async fn current(&self, binding_id: &str, event_id: &str) -> Result<IntakeSnapshot>;
    /// The observation's text; absent when compaction removed it.
    async fn payload(&self, event: &FeedbackEvent) -> Result<Option<IntakePayload>>;
}

/// Whether this call's caller may read feedback text: `triggers.read` and `artifacts.read` on the
/// credential as it stands now, not as it stood when the call arrived. It awaits nothing, so the last
/// check and the answer have nothing between them.
pub type MayReadPayload = Rc<dyn Fn(&MethodContext) -> bool>;

pub struct IntakeModel {
    source: Rc<dyn IntakeReadSource>,
    may_read_payload: MayReadPayload,
    clock: Rc<dyn Clock>,
}

/// The envelope as the wire shows it: no text and no storage reference.
pub fn intake_event_view(event: &FeedbackEvent) -> IntakeEventView {
    IntakeEventView {
        event_id: event.event_id.clone(),
        binding_id: event.source.binding_id.clone(),
        provider: match event.source.provider {
            FeedbackProvider::Github => IntakeEventViewProvider::Github,
        },
        repository_id: event.source.repository_id,
        pr_number: event.subject.pr_number,
        pr_node_id: event.subject.pr_node_id.clone(),
        kind: event.kind,
        native_id: event.native_id,
        review_id: event.review_id,
        review_state: event.review_state,
        actor: IntakeEventViewActor {
            id: event.actor.id,
            login: event.actor.login.clone(),
            r#type: match event.actor.r#type {
                FeedbackActorType::User => IntakeEventViewActorType::User,
                FeedbackActorType::Bot => IntakeEventViewActorType::Bot,
                FeedbackActorType::Other => IntakeEventViewActorType::Other,
            },
        },
        observed_at: event.observed_at.clone(),
        observation_seq: event.observation_seq,
        head_sha: event.head_sha.clone(),
        content_digest: event.content_digest.clone(),
        state: event.state,
        reason: event.reason.map(|reason| reason.as_str().to_owned()),
        has_payload: event.payload_ref.is_some(),
    }
}

/// The fields that make an observation the one that was read: unchanged, or the text is not sent.
fn same_observation(a: &FeedbackEvent, b: &FeedbackEvent) -> bool {
    a.event_id == b.event_id
        && a.source.binding_id == b.source.binding_id
        && a.source.repository_id == b.source.repository_id
        && a.content_digest == b.content_digest
        && a.payload_ref == b.payload_ref
}

fn changed_during_read(params: &IntakeGetParams) -> OrreryError {
    let message = "the observation or its trigger changed while its text was read; read it again";
    OrreryError::new(ErrorCode::RevisionStale, message)
        .with_details(json!({ "bindingId": params.binding_id, "eventId": params.event_id }))
}

fn mismatch(params: &IntakeGetParams, what: &str) -> OrreryError {
    let message = format!("the intake journal answered with {what} other than the one asked for");
    OrreryError::new(ErrorCode::StoreFormat, message).with_details(json!({
        "reason": "identity-mismatch",
        "bindingId": params.binding_id,
        "eventId": params.event_id,
    }))
}

fn gone() -> IntakePayloadView {
    IntakePayloadView::Gone(IntakePayloadViewGone {})
}

fn payload_view(payload: Option<IntakePayload>) -> Result<IntakePayloadView> {
    let Some(payload) = payload else { return Ok(gone()) };
    // Protected storage bounds the text at write; a longer one is a store fault, not a truncation.
    let max = usize::try_from(INTAKE_PAYLOAD_MAX).unwrap_or(0);
    if string::len(&payload.body) > max {
        let error = OrreryError::new(ErrorCode::StoreFormat, "a feedback payload is over its bound");
        return Err(error.with_details(json!({ "reason": "payload-too-large" })));
    }
    Ok(IntakePayloadView::Present(IntakePayloadViewPresent {
        body: payload.body,
        path: payload.path,
        line: payload.line,
    }))
}

impl IntakeModel {
    /// `clock` is the system's unless a test gives one.
    pub fn new(
        source: Rc<dyn IntakeReadSource>,
        may_read_payload: MayReadPayload,
        clock: Option<Rc<dyn Clock>>,
    ) -> Self {
        IntakeModel {
            source,
            may_read_payload,
            clock: clock.unwrap_or_else(system_clock),
        }
    }

    pub async fn list(&self, params: &IntakeListParams) -> Result<IntakeListResult> {
        let as_of = self.clock.iso_now();
        let binding_id = &params.binding_id;
        if self.source.binding(binding_id).await?.is_none() {
            return Err(trigger_not_found(binding_id));
        }
        let limit = usize::try_from(params.limit.unwrap_or(INTAKE_PAGE_DEFAULT)).unwrap_or(0);
        // One more than the page, so a full page that ended the journal does not offer an empty next.
        let mut rows = self.source.events(binding_id, params.after, limit + 1).await?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        Ok(IntakeListResult {
            events: rows.iter().map(intake_event_view).collect(),
            next: rows.last().filter(|_| more).map(|last| last.observation_seq),
            as_of,
        })
    }

    pub async fn get(&self, params: &IntakeGetParams, invocation: &MethodContext) -> Result<IntakeGetResult> {
        let as_of = self.clock.iso_now();
        let (binding_id, event_id) = (&params.binding_id, &params.event_id);
        let wants_payload = params.payload.unwrap_or(false);
        // Refused before anything is read, so a caller without the grant learns nothing from timing.
        if wants_payload && !(self.may_read_payload)(invocation) {
            return Err(auth_forbidden());
        }
        let IntakeSnapshot { binding, event } = self.source.current(binding_id, event_id).await?;
        let Some(binding) = binding else {
            return Err(trigger_not_found(binding_id));
        };
        let Some(event) = event else {
            let message = format!("no intake event '{event_id}' for this trigger");
            return Err(OrreryError::new(ErrorCode::TriggerNotFound, message)
                .with_details(json!({ "bindingId": binding_id, "eventId": event_id })));
        };
        if event.event_id != *event_id
            || event.source.binding_id != *binding_id
            || event.source.repository_id != binding.repository_id
        {
            return Err(mismatch(params, "an observation"));
        }
        let view = intake_event_view(&event);
        let answer = |payload| IntakeGetResult {
            event: view,
            payload,
            as_of,
        };
        if !wants_payload {
            return Ok(answer(None));
        }
        if event.payload_ref.is_none() {
            return Ok(answer(Some(gone())));
        }
        let stored = self.source.payload(&event).await?;
        if stored
            .as_ref()
            .is_some_and(|stored| stored.content_digest != event.content_digest)
        {
            return Err(mismatch(params, "feedback text"));
        }
        let payload = payload_view(stored)?;
        // Everything above awaited. Read the binding and the observation again, together, in one
        // snapshot: the text goes only with the observation it was read for, under the binding it
        // was asked through, at the generation it was read at. This is the last await.
        let latest = self.source.current(binding_id, event_id).await?;
        let Some(now) = latest.binding.filter(|now| now.repository_id == binding.repository_id) else {
            return Err(trigger_not_found(binding_id));
        };
        let unchanged = latest.event.is_some_and(|now| same_observation(&event, &now));
        if now.generation != binding.generation || !unchanged {
            return Err(changed_during_read(params));
        }
        // The last check, with nothing awaited after it: the credential as it stands now.
        if !(self.may_read_payload)(invocation) {
            return Err(auth_forbidden());
        }
        Ok(answer(Some(payload)))
    }
}
