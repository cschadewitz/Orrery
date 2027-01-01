//! Generated from packages/core/src/model/trackers.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_plan::WorkItemPriority;

/// The version of this contract. It changes when a guarantee here is weakened or changed; a new
/// optional capability does not change it. An adapter states the version it meets.
pub const TRACKER_CONTRACT_VERSION: i64 = 1;

/// The incubating flag everything here is behind.
pub const TRACKERS_FLAG: &str = "planning-trackers";

/// The planning fields the contract knows. A provider's other fields are not planning fields here.
pub const TRACKER_FIELDS: &[&str] = &[
    "title",
    "body",
    "state",
    "labels",
    "dependencies",
    "parent",
    "assignee",
    "priority",
    "release-group",
];

/// Where a tracker's items live: one repository, project or workspace at one installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerSource {
    /// The adapter's provider, such as `github`.
    pub provider: String,
    /// Which installation, as its canonical API endpoint: ids repeat between installations.
    pub instance: String,
    /// The organization, workspace, repository or project inside it, by the provider's stable ids and
    /// not by name, such as `repository:123`. An adapter always writes the same place the same way.
    pub namespace: String,
}

/// One item: its source and the provider's own immutable id for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerItemRef {
    pub source: TrackerSource,
    pub native_id: String,
}

orrery_schema::string_enum! {
    pub enum TrackerField {
        Title = "title",
        Body = "body",
        State = "state",
        Labels = "labels",
        Dependencies = "dependencies",
        Parent = "parent",
        Assignee = "assignee",
        Priority = "priority",
        ReleaseGroup = "release-group",
    }
}

orrery_schema::string_enum! {
    /// Who decides a field's value after the item exists.
    /// - `human`: people do, in the tracker. Orrery reads it and never writes it.
    /// - `orrery`: Orrery does. An edit made in the tracker is reported, then replaced by a guarded write.
    /// - `reconciled`: either may. One side's change is taken; when both changed, a person decides.
    pub enum TrackerFieldOwner {
        Human = "human",
        Orrery = "orrery",
        Reconciled = "reconciled",
    }
}

/// Another item this one names. `unresolved` when its identity cannot be told; it is still shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TrackerRelation {
    Item(TrackerRelationItem),
    Unresolved(TrackerRelationUnresolved),
}

impl<'de> Deserialize<'de> for TrackerRelation {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("item") => types::read(value).map(Self::Item),
            Some("unresolved") => types::read(value).map(Self::Unresolved),
            _ => Err(types::unknown_tag("TrackerRelation", "kind", &value)),
        }
    }
}

impl TrackerRelation {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Item(_) => "item",
            Self::Unresolved(_) => "unresolved",
        }
    }
}

impl From<TrackerRelationItem> for TrackerRelation {
    fn from(value: TrackerRelationItem) -> Self {
        Self::Item(value)
    }
}

impl From<TrackerRelationUnresolved> for TrackerRelation {
    fn from(value: TrackerRelationUnresolved) -> Self {
        Self::Unresolved(value)
    }
}

/// Something about an item a person should see.
/// - `field-unsupported`: the provider or this installation does not offer the field.
/// - `value-unmapped`: the item has a value with no counterpart here; `native` is the value.
/// - `relation-unresolved`: it names an item whose identity cannot be told, or that is not tracked.
/// - `list-truncated`: the provider holds more values than were read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerNote {
    pub code: TrackerNoteCode,
    pub field: TrackerField,
    /// What it means and what to do about it, in a sentence.
    pub message: String,
    /// The provider's own value, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
}

impl TrackerNote {
    /// The fields without a default. The others have theirs.
    pub fn new(code: TrackerNoteCode, field: TrackerField, message: String) -> Self {
        Self {
            code,
            field,
            message,
            native: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerState {
    pub status: TrackerStateStatus,
    /// Why it is closed. `other` when the provider gives a reason that has no counterpart here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<TrackerStateReason>,
}

impl TrackerState {
    /// The fields without a default. The others have theirs.
    pub fn new(status: TrackerStateStatus) -> Self {
        Self { status, reason: None }
    }
}

/// One item as it was read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerItem {
    pub r#ref: TrackerItemRef,
    /// What people call it, such as `#348`. Display only.
    pub display_id: String,
    pub url: String,
    pub title: String,
    pub body: String,
    pub state: TrackerState,
    pub labels: Vec<String>,
    /// The items that must be finished before this one.
    pub dependencies: Vec<TrackerRelation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<TrackerRelation>,
    /// Whether other items name this one as their parent.
    pub has_children: bool,
    pub assignees: Vec<TrackerItemAssignees>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<WorkItemPriority>,
    /// What ships together with it. Never a date.
    pub release_groups: Vec<String>,
    /// Fields this read says nothing about: their values above are placeholders, not facts.
    pub unread: Vec<TrackerField>,
    pub notes: Vec<TrackerNote>,
    pub created_at: String,
    pub updated_at: String,
    /// Changes whenever anything above does, and is what a guarded write names. Opaque: only equality
    /// means anything.
    pub revision: String,
}

impl TrackerItem {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        r#ref: TrackerItemRef,
        display_id: String,
        url: String,
        title: String,
        body: String,
        state: TrackerState,
        labels: Vec<String>,
        dependencies: Vec<TrackerRelation>,
        has_children: bool,
        assignees: Vec<TrackerItemAssignees>,
        release_groups: Vec<String>,
        unread: Vec<TrackerField>,
        notes: Vec<TrackerNote>,
        created_at: String,
        updated_at: String,
        revision: String,
    ) -> Self {
        Self {
            r#ref,
            display_id,
            url,
            title,
            body,
            state,
            labels,
            dependencies,
            parent: None,
            has_children,
            assignees,
            priority: None,
            release_groups,
            unread,
            notes,
            created_at,
            updated_at,
            revision,
        }
    }
}

/// How far a source has been read. `cursor` is the adapter's own and means nothing elsewhere. A
/// checkpoint is taken only after the page before it was dealt with, so an interrupted import
/// continues from it: it may read an item again, and skips none that the provider let it see. What a
/// provider does not promise is told by `TrackerCapabilities.incremental`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TrackerCheckpoint {
    pub source: TrackerSource,
    pub cursor: String,
}

impl Serialize for TrackerCheckpoint {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("contract", &1)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("cursor", &self.cursor)?;
        map.end()
    }
}

impl TrackerCheckpoint {
    pub const CONTRACT: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerFieldCapability {
    /// `partial`: read by a convention, or not for every item. `detail` says how.
    pub read: TrackerFieldCapabilityRead,
    pub write: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl TrackerFieldCapability {
    /// The fields without a default. The others have theirs.
    pub fn new(read: TrackerFieldCapabilityRead, write: bool) -> Self {
        Self {
            read,
            write,
            detail: None,
        }
    }
}

/// What one adapter can do. A caller asks this instead of trying and failing.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TrackerCapabilities {
    pub fields: IndexMap<TrackerField, TrackerFieldCapability>,
    pub create: bool,
    pub update: bool,
    /// How an update is kept from overwriting an edit made since the item was read: `atomic` when the
    /// provider checks the revision itself, `reread` when the adapter reads just before it writes,
    /// which leaves a short gap.
    pub precondition: TrackerCapabilitiesPrecondition,
    /// Whether reading changes from a checkpoint finds every one: `complete` when the provider's own
    /// guarantees say so, `best-effort` when it rests on something the provider does not promise. A
    /// caller of a `best-effort` adapter has to make a full scan now and then.
    pub incremental: TrackerCapabilitiesIncremental,
    /// Whether an item Orrery created can be found again by the correlation it was created with.
    pub correlation: bool,
}

impl Serialize for TrackerCapabilities {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("contract", &1)?;
        map.serialize_entry("fields", &self.fields)?;
        map.serialize_entry("create", &self.create)?;
        map.serialize_entry("update", &self.update)?;
        map.serialize_entry("precondition", &self.precondition)?;
        map.serialize_entry("incremental", &self.incremental)?;
        map.serialize_entry("correlation", &self.correlation)?;
        map.end()
    }
}

impl TrackerCapabilities {
    pub const CONTRACT: i64 = 1;
}

/// The values of a new item, or the fields to change on one. An absent field is left alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerDraft {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<TrackerState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Vec<TrackerItemRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<TrackerItemRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<WorkItemPriority>,
    #[serde(rename = "release-group", skip_serializing_if = "Option::is_none")]
    pub release_group: Option<Vec<String>>,
}

/// One intended write, durable before it is made. Its shape is the effect outbox's
/// (`EffectOutbox` in `@orrery/store`). `effectId` says which write it is (`trackers/write.ts`), so
/// the same decision made twice is one intent. A create also uses it as the correlation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TrackerWriteIntent {
    TrackerCreate(TrackerWriteIntentTrackerCreate),
    TrackerUpdate(TrackerWriteIntentTrackerUpdate),
}

impl<'de> Deserialize<'de> for TrackerWriteIntent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("tracker-create") => types::read(value).map(Self::TrackerCreate),
            Some("tracker-update") => types::read(value).map(Self::TrackerUpdate),
            _ => Err(types::unknown_tag("TrackerWriteIntent", "kind", &value)),
        }
    }
}

impl TrackerWriteIntent {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::TrackerCreate(_) => "tracker-create",
            Self::TrackerUpdate(_) => "tracker-update",
        }
    }

    pub fn effect_id(&self) -> &str {
        match self {
            Self::TrackerCreate(inner) => &inner.effect_id,
            Self::TrackerUpdate(inner) => &inner.effect_id,
        }
    }

    pub fn created_at(&self) -> &str {
        match self {
            Self::TrackerCreate(inner) => &inner.created_at,
            Self::TrackerUpdate(inner) => &inner.created_at,
        }
    }
}

impl From<TrackerWriteIntentTrackerCreate> for TrackerWriteIntent {
    fn from(value: TrackerWriteIntentTrackerCreate) -> Self {
        Self::TrackerCreate(value)
    }
}

impl From<TrackerWriteIntentTrackerUpdate> for TrackerWriteIntent {
    fn from(value: TrackerWriteIntentTrackerUpdate) -> Self {
        Self::TrackerUpdate(value)
    }
}

orrery_schema::string_enum! {
    /// Stable codes for why a write did not simply succeed.
    pub enum TrackerWriteReason {
        FieldNotOwned = "field-not-owned",
        Unsupported = "unsupported",
        Refused = "refused",
        ItemUnavailable = "item-unavailable",
        Conflict = "conflict",
        Duplicates = "duplicates",
        CannotTell = "cannot-tell",
        NoAnswer = "no-answer",
        NotFoundYet = "not-found-yet",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerWriteOutcome {
    pub effect_id: String,
    pub kind: TrackerWriteOutcomeKind,
    pub outcome: TrackerWriteOutcomeOutcome,
    pub at: String,
    /// The item written, on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<TrackerItemRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<TrackerWriteReason>,
    /// The fields `reason` is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<TrackerField>>,
}

impl TrackerWriteOutcome {
    /// The fields without a default. The others have theirs.
    pub fn new(
        effect_id: String,
        kind: TrackerWriteOutcomeKind,
        outcome: TrackerWriteOutcomeOutcome,
        at: String,
    ) -> Self {
        Self {
            effect_id,
            kind,
            outcome,
            at,
            r#ref: None,
            revision: None,
            reason: None,
            fields: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TrackerRelationItem {
    pub r#ref: TrackerItemRef,
}

impl Serialize for TrackerRelationItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "item")?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.end()
    }
}

impl TrackerRelationItem {
    pub const KIND: &'static str = "item";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TrackerRelationUnresolved {
    pub url: String,
    pub reason: TrackerRelationUnresolvedReason,
}

impl Serialize for TrackerRelationUnresolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "unresolved")?;
        map.serialize_entry("url", &self.url)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl TrackerRelationUnresolved {
    pub const KIND: &'static str = "unresolved";
}

orrery_schema::string_enum! {
    pub enum TrackerRelationUnresolvedReason {
        OtherNamespace = "other-namespace",
        NotVisible = "not-visible",
    }
}

orrery_schema::string_enum! {
    pub enum TrackerNoteCode {
        FieldUnsupported = "field-unsupported",
        ValueUnmapped = "value-unmapped",
        RelationUnresolved = "relation-unresolved",
        ListTruncated = "list-truncated",
    }
}

orrery_schema::string_enum! {
    pub enum TrackerStateStatus {
        Open = "open",
        Closed = "closed",
    }
}

orrery_schema::string_enum! {
    /// Why it is closed. `other` when the provider gives a reason that has no counterpart here.
    pub enum TrackerStateReason {
        Completed = "completed",
        NotPlanned = "not-planned",
        Duplicate = "duplicate",
        Other = "other",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerItemAssignees {
    pub id: String,
    pub name: String,
}

orrery_schema::string_enum! {
    /// `partial`: read by a convention, or not for every item. `detail` says how.
    pub enum TrackerFieldCapabilityRead {
        Full = "full",
        Partial = "partial",
        None = "none",
    }
}

orrery_schema::string_enum! {
    /// How an update is kept from overwriting an edit made since the item was read: `atomic` when the
    /// provider checks the revision itself, `reread` when the adapter reads just before it writes,
    /// which leaves a short gap.
    pub enum TrackerCapabilitiesPrecondition {
        Atomic = "atomic",
        Reread = "reread",
        None = "none",
    }
}

orrery_schema::string_enum! {
    /// Whether reading changes from a checkpoint finds every one: `complete` when the provider's own
    /// guarantees say so, `best-effort` when it rests on something the provider does not promise. A
    /// caller of a `best-effort` adapter has to make a full scan now and then.
    pub enum TrackerCapabilitiesIncremental {
        Complete = "complete",
        BestEffort = "best-effort",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerWriteIntentTrackerCreate {
    pub effect_id: String,
    pub created_at: String,
    pub source: TrackerSource,
    pub fields: TrackerWriteIntentTrackerCreateFields,
}

impl Serialize for TrackerWriteIntentTrackerCreate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("kind", "tracker-create")?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("fields", &self.fields)?;
        map.end()
    }
}

impl TrackerWriteIntentTrackerCreate {
    pub const KIND: &'static str = "tracker-create";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerWriteIntentTrackerCreateFields {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<TrackerState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Vec<TrackerItemRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<TrackerItemRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<WorkItemPriority>,
    #[serde(rename = "release-group", skip_serializing_if = "Option::is_none")]
    pub release_group: Option<Vec<String>>,
}

impl TrackerWriteIntentTrackerCreateFields {
    /// The fields without a default. The others have theirs.
    pub fn new(title: String) -> Self {
        Self {
            title,
            body: None,
            state: None,
            labels: None,
            dependencies: None,
            parent: None,
            assignee: None,
            priority: None,
            release_group: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerWriteIntentTrackerUpdate {
    pub effect_id: String,
    pub created_at: String,
    pub r#ref: TrackerItemRef,
    pub display_id: String,
    /// The revision the decision was made on. Any other means someone changed the item since.
    pub expected_revision: String,
    pub fields: TrackerDraft,
}

impl Serialize for TrackerWriteIntentTrackerUpdate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("kind", "tracker-update")?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.serialize_entry("displayId", &self.display_id)?;
        map.serialize_entry("expectedRevision", &self.expected_revision)?;
        map.serialize_entry("fields", &self.fields)?;
        map.end()
    }
}

impl TrackerWriteIntentTrackerUpdate {
    pub const KIND: &'static str = "tracker-update";
}

orrery_schema::string_enum! {
    pub enum TrackerWriteOutcomeKind {
        TrackerCreate = "tracker-create",
        TrackerUpdate = "tracker-update",
    }
}

orrery_schema::string_enum! {
    pub enum TrackerWriteOutcomeOutcome {
        Success = "success",
        Failed = "failed",
        Held = "held",
        Uncertain = "uncertain",
    }
}

/// `Short`
pub static SHORT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2133);
/// `Timestamp`
pub static TIMESTAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 2134);
/// `Url`
pub static URL_SCHEMA: Schema = Schema::at(&super::GRAPH, 2135);
/// `TrackerSourceSchema`
pub static TRACKER_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2137);
/// `TrackerItemRefSchema`
pub static TRACKER_ITEM_REF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2138);
/// `TrackerFieldSchema`
pub static TRACKER_FIELD_SCHEMA: Schema = Schema::at(&super::GRAPH, 2139);
/// `TrackerFieldOwnerSchema`
pub static TRACKER_FIELD_OWNER_SCHEMA: Schema = Schema::at(&super::GRAPH, 2140);
/// `TrackerRelationSchema`
pub static TRACKER_RELATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2146);
/// `TrackerNoteSchema`
pub static TRACKER_NOTE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2148);
/// `TrackerStateSchema`
pub static TRACKER_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2152);
/// `TrackerItemSchema`
pub static TRACKER_ITEM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2162);
/// `TrackerCheckpointSchema`
pub static TRACKER_CHECKPOINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2163);
/// `TrackerFieldCapabilitySchema`
pub static TRACKER_FIELD_CAPABILITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2165);
/// `TrackerCapabilitiesSchema`
pub static TRACKER_CAPABILITIES_SCHEMA: Schema = Schema::at(&super::GRAPH, 2169);
/// `TrackerDraftSchema`
pub static TRACKER_DRAFT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2176);
/// `TrackerWriteIntentSchema`
pub static TRACKER_WRITE_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2184);
/// `TrackerWriteReasonSchema`
pub static TRACKER_WRITE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 2185);
/// `TrackerWriteOutcomeSchema`
pub static TRACKER_WRITE_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2191);
orrery_schema::parsed!(TrackerSource, TRACKER_SOURCE_SCHEMA);
orrery_schema::parsed!(TrackerItemRef, TRACKER_ITEM_REF_SCHEMA);
orrery_schema::parsed!(TrackerRelation, TRACKER_RELATION_SCHEMA);
orrery_schema::parsed!(TrackerNote, TRACKER_NOTE_SCHEMA);
orrery_schema::parsed!(TrackerState, TRACKER_STATE_SCHEMA);
orrery_schema::parsed!(TrackerItem, TRACKER_ITEM_SCHEMA);
orrery_schema::parsed!(TrackerCheckpoint, TRACKER_CHECKPOINT_SCHEMA);
orrery_schema::parsed!(TrackerFieldCapability, TRACKER_FIELD_CAPABILITY_SCHEMA);
orrery_schema::parsed!(TrackerCapabilities, TRACKER_CAPABILITIES_SCHEMA);
orrery_schema::parsed!(TrackerDraft, TRACKER_DRAFT_SCHEMA);
orrery_schema::parsed!(TrackerWriteIntent, TRACKER_WRITE_INTENT_SCHEMA);
orrery_schema::parsed!(TrackerWriteOutcome, TRACKER_WRITE_OUTCOME_SCHEMA);
