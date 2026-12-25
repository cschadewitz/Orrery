//! Generated from packages/core/src/model/ui-view.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The type of [`UI_VIEW_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiViewLimits {
    pub spec_bytes: i64,
    pub event_bytes: i64,
    pub revisions: i64,
    pub title_chars: i64,
    pub note_chars: i64,
    pub feedback_chars: i64,
    pub feedback: i64,
    pub addresses: i64,
}

/// The journal's bounds. A change past one is refused with `UI_VIEW_INVALID`, reason `quota`.
pub const UI_VIEW_LIMITS: UiViewLimits = UiViewLimits {
    spec_bytes: 65_536,
    event_bytes: 147_456,
    revisions: 50,
    title_chars: 80,
    note_chars: 500,
    feedback_chars: 1_000,
    feedback: 200,
    addresses: 50,
};

/// Who wrote an event, recorded by the daemon from the call it verified and never taken from a
/// request's params:
/// - `person`: the owner's own call: a credential that holds the owner's view authority, on the
/// person's own client, as `principal`.
/// - `agent`: a call that may only propose (a proposal-only credential, or the coordinator's
/// gateway), running as `principal`. `via` is the daemon's record of the route it verified
/// and, when its own gateway bound one, the conversation and the approved action the call came
/// through. No request states it; it describes the record and grants nothing.
/// - `system`: the daemon itself (a draft nobody kept, removed when it expired).
///
/// `credentialId` is the public id of the credential the call was authenticated with (the id the
/// audit log and `orrery auth list` name it by), when the transport had one. It says which
/// credential an event came through; it is never a secret and grants nothing.
///
/// A view's journal is written by its owner: a `person` or `agent` event whose `principal` is not
/// the view's owner is refused. An agent's event can add a draft or a revision and nothing else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UiViewAuthor {
    Person(UiViewAuthorPerson),
    Agent(UiViewAuthorAgent),
    System(UiViewAuthorSystem),
}

impl<'de> Deserialize<'de> for UiViewAuthor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("person") => types::read(value).map(Self::Person),
            Some("agent") => types::read(value).map(Self::Agent),
            Some("system") => types::read(value).map(Self::System),
            _ => Err(types::unknown_tag("UiViewAuthor", "kind", &value)),
        }
    }
}

impl UiViewAuthor {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Person(_) => "person",
            Self::Agent(_) => "agent",
            Self::System(_) => "system",
        }
    }
}

impl From<UiViewAuthorPerson> for UiViewAuthor {
    fn from(value: UiViewAuthorPerson) -> Self {
        Self::Person(value)
    }
}

impl From<UiViewAuthorAgent> for UiViewAuthor {
    fn from(value: UiViewAuthorAgent) -> Self {
        Self::Agent(value)
    }
}

impl From<UiViewAuthorSystem> for UiViewAuthor {
    fn from(value: UiViewAuthorSystem) -> Self {
        Self::System(value)
    }
}

orrery_schema::string_enum! {
    pub enum UiViewStatus {
        Draft = "draft",
        Kept = "kept",
    }
}

/// One revision of a view, as a reader gets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewRevision {
    /// From 1, gap-free as written; a view holds the newest `UI_VIEW_LIMITS.revisions` of them.
    pub number: i64,
    /// The spec, as canonical JSON text.
    pub spec: String,
    /// `sha256:` and the hex digest of the spec's canonical JSON. Two revisions with one digest are one spec.
    pub digest: String,
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub at: String,
    /// What changed, in the author's words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The comments this revision says it addresses.
    pub addresses: Vec<String>,
}

impl UiViewRevision {
    /// The fields without a default. The others have theirs.
    pub fn new(number: i64, spec: String, digest: String, author: UiViewAuthor, at: String) -> Self {
        Self {
            number,
            spec,
            digest,
            author,
            at,
            note: None,
            addresses: Vec::new(),
        }
    }
}

/// A person's comment on a view, anchored to a revision and optionally to one of its nodes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewFeedback {
    /// The id of the `view.feedback.added` event that recorded it.
    pub id: String,
    /// The revision it was written on. That revision may since have been dropped.
    pub revision: i64,
    /// The spec node it points at; the whole view when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub text: String,
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub at: String,
    /// The latest revision that said it addresses this comment. The person still resolves it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addressed_in: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
}

impl UiViewFeedback {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, revision: i64, text: String, author: UiViewAuthor, at: String) -> Self {
        Self {
            id,
            revision,
            node_id: None,
            text,
            author,
            at,
            addressed_in: None,
            resolved_at: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiView {
    pub id: String,
    /// The principal the view was saved for. Another principal's view answers as one that does not exist.
    pub owner: String,
    pub title: String,
    /// `draft` until its owner keeps it (by activating a revision or pinning).
    pub status: UiViewStatus,
    pub pinned: bool,
    /// The revision the person sees. Only a person's `view.activated` moves it.
    pub current_revision: i64,
    /// The newest revision written, current or not.
    pub latest_revision: i64,
    /// Oldest first.
    pub revisions: Vec<UiViewRevision>,
    /// Oldest first.
    pub feedback: Vec<UiViewFeedback>,
    pub created_at: String,
    pub updated_at: String,
}

orrery_schema::string_enum! {
    pub enum UiViewEventType {
        ViewCreated = "view.created",
        ViewRevised = "view.revised",
        ViewActivated = "view.activated",
        ViewKept = "view.kept",
        ViewPinned = "view.pinned",
        ViewUnpinned = "view.unpinned",
        ViewRenamed = "view.renamed",
        ViewFeedbackAdded = "view.feedback.added",
        ViewFeedbackResolved = "view.feedback.resolved",
        ViewDeleted = "view.deleted",
        ViewRedacted = "view.redacted",
    }
}

/// What one kind of [`UiViewEvent`] holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UiViewEventPayload {
    ViewCreated(UiViewEventViewCreated),
    ViewRevised(UiViewEventViewRevised),
    ViewActivated(UiViewEventViewActivated),
    ViewKept(UiViewEventViewKept),
    ViewPinned(UiViewEventViewPinned),
    ViewUnpinned(UiViewEventViewUnpinned),
    ViewRenamed(UiViewEventViewRenamed),
    ViewFeedbackAdded(UiViewEventViewFeedbackAdded),
    ViewFeedbackResolved(UiViewEventViewFeedbackResolved),
    ViewDeleted(UiViewEventViewDeleted),
    ViewRedacted(UiViewEventViewRedacted),
}

impl UiViewEventPayload {
    pub fn event_type(&self) -> UiViewEventType {
        match self {
            Self::ViewCreated(_) => UiViewEventType::ViewCreated,
            Self::ViewRevised(_) => UiViewEventType::ViewRevised,
            Self::ViewActivated(_) => UiViewEventType::ViewActivated,
            Self::ViewKept(_) => UiViewEventType::ViewKept,
            Self::ViewPinned(_) => UiViewEventType::ViewPinned,
            Self::ViewUnpinned(_) => UiViewEventType::ViewUnpinned,
            Self::ViewRenamed(_) => UiViewEventType::ViewRenamed,
            Self::ViewFeedbackAdded(_) => UiViewEventType::ViewFeedbackAdded,
            Self::ViewFeedbackResolved(_) => UiViewEventType::ViewFeedbackResolved,
            Self::ViewDeleted(_) => UiViewEventType::ViewDeleted,
            Self::ViewRedacted(_) => UiViewEventType::ViewRedacted,
        }
    }

    /// The payload of an event of this type.
    pub fn read(event_type: UiViewEventType, value: Value) -> Result<Self, serde_json::Error> {
        match event_type {
            UiViewEventType::ViewCreated => types::read(value).map(Self::ViewCreated),
            UiViewEventType::ViewRevised => types::read(value).map(Self::ViewRevised),
            UiViewEventType::ViewActivated => types::read(value).map(Self::ViewActivated),
            UiViewEventType::ViewKept => types::read(value).map(Self::ViewKept),
            UiViewEventType::ViewPinned => types::read(value).map(Self::ViewPinned),
            UiViewEventType::ViewUnpinned => types::read(value).map(Self::ViewUnpinned),
            UiViewEventType::ViewRenamed => types::read(value).map(Self::ViewRenamed),
            UiViewEventType::ViewFeedbackAdded => types::read(value).map(Self::ViewFeedbackAdded),
            UiViewEventType::ViewFeedbackResolved => types::read(value).map(Self::ViewFeedbackResolved),
            UiViewEventType::ViewDeleted => types::read(value).map(Self::ViewDeleted),
            UiViewEventType::ViewRedacted => types::read(value).map(Self::ViewRedacted),
        }
    }
}

impl From<UiViewEventViewCreated> for UiViewEventPayload {
    fn from(value: UiViewEventViewCreated) -> Self {
        Self::ViewCreated(value)
    }
}

impl From<UiViewEventViewRevised> for UiViewEventPayload {
    fn from(value: UiViewEventViewRevised) -> Self {
        Self::ViewRevised(value)
    }
}

impl From<UiViewEventViewActivated> for UiViewEventPayload {
    fn from(value: UiViewEventViewActivated) -> Self {
        Self::ViewActivated(value)
    }
}

impl From<UiViewEventViewKept> for UiViewEventPayload {
    fn from(value: UiViewEventViewKept) -> Self {
        Self::ViewKept(value)
    }
}

impl From<UiViewEventViewPinned> for UiViewEventPayload {
    fn from(value: UiViewEventViewPinned) -> Self {
        Self::ViewPinned(value)
    }
}

impl From<UiViewEventViewUnpinned> for UiViewEventPayload {
    fn from(value: UiViewEventViewUnpinned) -> Self {
        Self::ViewUnpinned(value)
    }
}

impl From<UiViewEventViewRenamed> for UiViewEventPayload {
    fn from(value: UiViewEventViewRenamed) -> Self {
        Self::ViewRenamed(value)
    }
}

impl From<UiViewEventViewFeedbackAdded> for UiViewEventPayload {
    fn from(value: UiViewEventViewFeedbackAdded) -> Self {
        Self::ViewFeedbackAdded(value)
    }
}

impl From<UiViewEventViewFeedbackResolved> for UiViewEventPayload {
    fn from(value: UiViewEventViewFeedbackResolved) -> Self {
        Self::ViewFeedbackResolved(value)
    }
}

impl From<UiViewEventViewDeleted> for UiViewEventPayload {
    fn from(value: UiViewEventViewDeleted) -> Self {
        Self::ViewDeleted(value)
    }
}

impl From<UiViewEventViewRedacted> for UiViewEventPayload {
    fn from(value: UiViewEventViewRedacted) -> Self {
        Self::ViewRedacted(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiViewEvent {
    /// `vev_…`.
    pub id: String,
    /// Per-view sequence number, gap-free from 0, assigned by the journal.
    pub seq: i64,
    pub at: String,
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub payload: UiViewEventPayload,
}

impl Serialize for UiViewEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("seq", &self.seq)?;
        map.serialize_entry("at", &self.at)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("author", &self.author)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for UiViewEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("UiViewEvent", deserializer)?;
        Ok(Self {
            id: parts.required("id")?,
            seq: parts.required("seq")?,
            at: parts.required("at")?,
            author: parts.required("author")?,
            payload: UiViewEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl UiViewEvent {
    pub fn event_type(&self) -> UiViewEventType {
        self.payload.event_type()
    }
}

/// A [`UiViewEvent`] before the store gives it `id`, `seq` and `at`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiViewEventInput {
    /// Who saved it, as the daemon recorded it from the call it verified, never from the request:
    /// `person` when the credential holds `ui.manage` and the call came from the person's own
    /// client, `agent` for every other save (a proposer's credential, the coordinator's gateway).
    /// `credentialId` names the credential the save came through. From 2.144 an agent's `via` names
    /// the route the daemon verified (`UI_VIEW_ROUTES`) and, for the coordinator's gateway, the
    /// thread whose session made the call. No request sets any of it.
    pub author: UiViewAuthor,
    pub payload: UiViewEventPayload,
}

impl Serialize for UiViewEventInput {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", self.payload.event_type().as_str())?;
        map.serialize_entry("author", &self.author)?;
        map.serialize_entry("payload", &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for UiViewEventInput {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut parts = types::Parts::new("UiViewEventInput", deserializer)?;
        Ok(Self {
            author: parts.required("author")?,
            payload: UiViewEventPayload::read(parts.required("type")?, parts.value("payload"))
                .map_err(serde::de::Error::custom)?,
        })
    }
}

impl UiViewEventInput {
    pub fn event_type(&self) -> UiViewEventType {
        self.payload.event_type()
    }
}

impl UiViewEventInput {
    pub fn into_event(self, id: impl Into<String>, seq: i64, at: impl Into<String>) -> UiViewEvent {
        UiViewEvent {
            id: id.into(),
            seq,
            at: at.into(),
            author: self.author,
            payload: self.payload,
        }
    }
}

impl UiViewEventInput {
    pub fn new(author: impl Into<UiViewAuthor>, payload: impl Into<UiViewEventPayload>) -> Self {
        Self {
            author: author.into(),
            payload: payload.into(),
        }
    }
}

/// `view_` and a ULID, exactly as `newId("view")` mints it. The id is also the journal's file name
/// (`\<store>/ui-views/\<viewId>.jsonl`), so it has exactly one spelling: upper-case Crockford base32
/// only. A case-insensitive volume would open two spellings as one file, so no other spelling is a
/// view id; and with the `view_` prefix it is never a name Windows reserves for a device.
pub type UiViewId = String;

/// The route an agent's event arrived by (`credential`, `coordinator`): one lower-case word the
/// daemon writes from the call it verified, never one a request states. Open here, so a journal
/// written by a build that knows another route still replays.
pub type UiViewRoute = String;

/// `sha256:` and 64 lower-case hex digits: what a spec's canonical JSON hashed to.
pub type UiSpecDigest = String;

pub type UiViewTitle = String;

pub type UiViewNote = String;

pub type UiViewFeedbackText = String;

/// A spec as the journal carries it: canonical JSON text. The length bound here is in characters
/// and only keeps a parse cheap; the byte bound, the canonical form and the digest are checked by
/// the reducer (`checkUiSpec`, ui-view/spec.ts).
pub type UiSpecText = String;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewAuthorPerson {
    pub principal: String,
    pub credential_id: Option<String>,
}

impl Serialize for UiViewAuthorPerson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "person")?;
        map.serialize_entry("principal", &self.principal)?;
        if let Some(value) = &self.credential_id {
            map.serialize_entry("credentialId", value)?;
        }
        map.end()
    }
}

impl UiViewAuthorPerson {
    pub const KIND: &'static str = "person";
}

impl UiViewAuthorPerson {
    /// The fields without a default. The others have theirs.
    pub fn new(principal: String) -> Self {
        Self {
            principal,
            credential_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewAuthorAgent {
    pub principal: String,
    pub credential_id: Option<String>,
    pub via: Option<UiViewAuthorAgentVia>,
}

impl Serialize for UiViewAuthorAgent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "agent")?;
        map.serialize_entry("principal", &self.principal)?;
        if let Some(value) = &self.credential_id {
            map.serialize_entry("credentialId", value)?;
        }
        if let Some(value) = &self.via {
            map.serialize_entry("via", value)?;
        }
        map.end()
    }
}

impl UiViewAuthorAgent {
    pub const KIND: &'static str = "agent";
}

impl UiViewAuthorAgent {
    /// The fields without a default. The others have theirs.
    pub fn new(principal: String) -> Self {
        Self {
            principal,
            credential_id: None,
            via: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewAuthorAgentVia {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct UiViewAuthorSystem {}

impl Serialize for UiViewAuthorSystem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "system")?;
        map.end()
    }
}

impl UiViewAuthorSystem {
    pub const KIND: &'static str = "system";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewCreated {
    pub view_id: String,
    /// The principal the view was saved for. Another principal's view answers as one that does not exist.
    pub owner: String,
    pub title: String,
    /// The spec, as canonical JSON text.
    pub spec: String,
    /// `sha256:` and the hex digest of the spec's canonical JSON. Two revisions with one digest are one spec.
    pub digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl UiViewEventViewCreated {
    /// The fields without a default. The others have theirs.
    pub fn new(view_id: String, owner: String, title: String, spec: String, digest: String) -> Self {
        Self {
            view_id,
            owner,
            title,
            spec,
            digest,
            note: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewRevised {
    pub number: i64,
    /// The spec, as canonical JSON text.
    pub spec: String,
    /// `sha256:` and the hex digest of the spec's canonical JSON. Two revisions with one digest are one spec.
    pub digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Open comments this revision addresses; each is marked "addressed in revision n".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
}

impl UiViewEventViewRevised {
    /// The fields without a default. The others have theirs.
    pub fn new(number: i64, spec: String, digest: String) -> Self {
        Self {
            number,
            spec,
            digest,
            note: None,
            addresses: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewActivated {
    pub revision: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewKept {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewPinned {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewUnpinned {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewRenamed {
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewFeedbackAdded {
    pub revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub text: String,
}

impl UiViewEventViewFeedbackAdded {
    /// The fields without a default. The others have theirs.
    pub fn new(revision: i64, text: String) -> Self {
        Self {
            revision,
            node_id: None,
            text,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewFeedbackResolved {
    pub feedback_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiViewEventViewDeleted {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<UiViewEventViewDeletedReason>,
}

orrery_schema::string_enum! {
    pub enum UiViewEventViewDeletedReason {
        Expired = "expired",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UiViewEventViewRedacted {
    ViewCreated(UiViewEventViewRedactedViewCreated),
    ViewRevised(UiViewEventViewRedactedViewRevised),
    ViewRenamed(UiViewEventViewRedactedViewRenamed),
    ViewFeedbackAdded(UiViewEventViewRedactedViewFeedbackAdded),
}

impl<'de> Deserialize<'de> for UiViewEventViewRedacted {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("was").and_then(Value::as_str) {
            Some("view.created") => types::read(value).map(Self::ViewCreated),
            Some("view.revised") => types::read(value).map(Self::ViewRevised),
            Some("view.renamed") => types::read(value).map(Self::ViewRenamed),
            Some("view.feedback.added") => types::read(value).map(Self::ViewFeedbackAdded),
            _ => Err(types::unknown_tag("UiViewEventViewRedacted", "was", &value)),
        }
    }
}

impl UiViewEventViewRedacted {
    pub fn was(&self) -> &'static str {
        match self {
            Self::ViewCreated(_) => "view.created",
            Self::ViewRevised(_) => "view.revised",
            Self::ViewRenamed(_) => "view.renamed",
            Self::ViewFeedbackAdded(_) => "view.feedback.added",
        }
    }

    pub fn purged_at(&self) -> &str {
        match self {
            Self::ViewCreated(inner) => &inner.purged_at,
            Self::ViewRevised(inner) => &inner.purged_at,
            Self::ViewRenamed(inner) => &inner.purged_at,
            Self::ViewFeedbackAdded(inner) => &inner.purged_at,
        }
    }
}

impl From<UiViewEventViewRedactedViewCreated> for UiViewEventViewRedacted {
    fn from(value: UiViewEventViewRedactedViewCreated) -> Self {
        Self::ViewCreated(value)
    }
}

impl From<UiViewEventViewRedactedViewRevised> for UiViewEventViewRedacted {
    fn from(value: UiViewEventViewRedactedViewRevised) -> Self {
        Self::ViewRevised(value)
    }
}

impl From<UiViewEventViewRedactedViewRenamed> for UiViewEventViewRedacted {
    fn from(value: UiViewEventViewRedactedViewRenamed) -> Self {
        Self::ViewRenamed(value)
    }
}

impl From<UiViewEventViewRedactedViewFeedbackAdded> for UiViewEventViewRedacted {
    fn from(value: UiViewEventViewRedactedViewFeedbackAdded) -> Self {
        Self::ViewFeedbackAdded(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewRedactedViewCreated {
    pub view_id: String,
    /// The principal the view was saved for. Another principal's view answers as one that does not exist.
    pub owner: String,
    /// Present after a compaction, absent after a purge.
    pub title: Option<String>,
    pub purged_at: String,
}

impl Serialize for UiViewEventViewRedactedViewCreated {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "view.created")?;
        map.serialize_entry("viewId", &self.view_id)?;
        map.serialize_entry("owner", &self.owner)?;
        if let Some(value) = &self.title {
            map.serialize_entry("title", value)?;
        }
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl UiViewEventViewRedactedViewCreated {
    pub const WAS: &'static str = "view.created";
}

impl UiViewEventViewRedactedViewCreated {
    /// The fields without a default. The others have theirs.
    pub fn new(view_id: String, owner: String, purged_at: String) -> Self {
        Self {
            view_id,
            owner,
            title: None,
            purged_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewRedactedViewRevised {
    pub number: i64,
    /// Open comments this revision addresses; each is marked "addressed in revision n".
    pub addresses: Option<Vec<String>>,
    pub purged_at: String,
}

impl Serialize for UiViewEventViewRedactedViewRevised {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "view.revised")?;
        map.serialize_entry("number", &self.number)?;
        if let Some(value) = &self.addresses {
            map.serialize_entry("addresses", value)?;
        }
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl UiViewEventViewRedactedViewRevised {
    pub const WAS: &'static str = "view.revised";
}

impl UiViewEventViewRedactedViewRevised {
    /// The fields without a default. The others have theirs.
    pub fn new(number: i64, purged_at: String) -> Self {
        Self {
            number,
            addresses: None,
            purged_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewRedactedViewRenamed {
    pub purged_at: String,
}

impl Serialize for UiViewEventViewRedactedViewRenamed {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "view.renamed")?;
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl UiViewEventViewRedactedViewRenamed {
    pub const WAS: &'static str = "view.renamed";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiViewEventViewRedactedViewFeedbackAdded {
    pub revision: i64,
    pub purged_at: String,
}

impl Serialize for UiViewEventViewRedactedViewFeedbackAdded {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("was", "view.feedback.added")?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("purgedAt", &self.purged_at)?;
        map.end()
    }
}

impl UiViewEventViewRedactedViewFeedbackAdded {
    pub const WAS: &'static str = "view.feedback.added";
}

/// `UiViewIdSchema`
pub static UI_VIEW_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2245);
/// `RefId`
pub static REF_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2246);
/// `UiViewRouteSchema`
pub static UI_VIEW_ROUTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2247);
/// `UiSpecDigestSchema`
pub static UI_SPEC_DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2248);
/// `UiViewTitleSchema`
pub static UI_VIEW_TITLE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2249);
/// `UiViewNoteSchema`
pub static UI_VIEW_NOTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2250);
/// `UiViewFeedbackTextSchema`
pub static UI_VIEW_FEEDBACK_TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2251);
/// `UiSpecTextSchema`
pub static UI_SPEC_TEXT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2252);
/// `UiViewAuthorSchema`
pub static UI_VIEW_AUTHOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 2261);
/// `UiViewStatusSchema`
pub static UI_VIEW_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2262);
/// `UiViewRevisionSchema`
pub static UI_VIEW_REVISION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2266);
/// `UiViewFeedbackSchema`
pub static UI_VIEW_FEEDBACK_SCHEMA: Schema = Schema::at(&super::GRAPH, 2267);
/// `UiViewSchema`
pub static UI_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2270);
/// `Addresses`
pub static ADDRESSES_SCHEMA: Schema = Schema::at(&super::GRAPH, 2271);
/// `RevisionNumber`
pub static REVISION_NUMBER_SCHEMA: Schema = Schema::at(&super::GRAPH, 2272);
/// `UiViewEventSchema`
pub static UI_VIEW_EVENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2310);
orrery_schema::parsed!(UiViewAuthor, UI_VIEW_AUTHOR_SCHEMA);
orrery_schema::parsed!(UiViewRevision, UI_VIEW_REVISION_SCHEMA);
orrery_schema::parsed!(UiViewFeedback, UI_VIEW_FEEDBACK_SCHEMA);
orrery_schema::parsed!(UiView, UI_VIEW_SCHEMA);
orrery_schema::parsed!(UiViewEvent, UI_VIEW_EVENT_SCHEMA);
