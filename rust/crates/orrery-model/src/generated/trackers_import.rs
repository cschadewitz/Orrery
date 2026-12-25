//! Generated from packages/core/src/trackers/import.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::model_plan::WorkItemPriority;

/// The one link between a tracker item and Orrery's work item for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerMapping {
    /// `trackerItemKey(item.ref)`.
    pub key: String,
    pub slug: String,
    /// Whether the tracker still has it here; see `TrackerLookup`. The last item read is kept.
    pub presence: TrackerMappingPresence,
    /// Where it moved to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    /// Two different states of it were read with one update time, so which is newer cannot be told.
    /// `item` is the one read first. A `lookup` settles it: see `unsettledMappings`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsettled: bool,
    pub item: TrackerMappingItem,
}

impl TrackerMapping {
    /// The fields without a default. The others have theirs.
    pub fn new(key: String, slug: String, presence: TrackerMappingPresence, item: TrackerMappingItem) -> Self {
        Self {
            key,
            slug,
            presence,
            moved_to: None,
            unsettled: false,
            item,
        }
    }
}

orrery_schema::string_enum! {
    /// Whether the tracker still has it here; see `TrackerLookup`. The last item read is kept.
    pub enum TrackerMappingPresence {
        Present = "present",
        Moved = "moved",
        Gone = "gone",
        NotVisible = "not-visible",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerMappingItem {
    pub r#ref: TrackerMappingItemRef,
    /// What people call it, such as `#348`. Display only.
    pub display_id: String,
    pub url: String,
    pub title: String,
    pub body: String,
    pub state: TrackerMappingItemState,
    pub labels: Vec<String>,
    /// The items that must be finished before this one.
    pub dependencies: Vec<TrackerMappingItemDependencies>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<TrackerMappingItemDependencies>,
    /// Whether other items name this one as their parent.
    pub has_children: bool,
    pub assignees: Vec<TrackerMappingItemAssignees>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<WorkItemPriority>,
    /// What ships together with it. Never a date.
    pub release_groups: Vec<String>,
    /// Fields this read says nothing about: their values above are placeholders, not facts.
    pub unread: Vec<TrackerMappingItemUnread>,
    pub notes: Vec<TrackerMappingItemNotes>,
    pub created_at: String,
    pub updated_at: String,
    /// Changes whenever anything above does, and is what a guarded write names. Opaque: only equality
    /// means anything.
    pub revision: String,
}

impl TrackerMappingItem {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        r#ref: TrackerMappingItemRef,
        display_id: String,
        url: String,
        title: String,
        body: String,
        state: TrackerMappingItemState,
        labels: Vec<String>,
        dependencies: Vec<TrackerMappingItemDependencies>,
        has_children: bool,
        assignees: Vec<TrackerMappingItemAssignees>,
        release_groups: Vec<String>,
        unread: Vec<TrackerMappingItemUnread>,
        notes: Vec<TrackerMappingItemNotes>,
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerMappingItemRef {
    pub source: TrackerMappingItemRefSource,
    pub native_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerMappingItemRefSource {
    /// The adapter's provider, such as `github`.
    pub provider: String,
    /// Which installation, as its canonical API endpoint: ids repeat between installations.
    pub instance: String,
    /// The organization, workspace, repository or project inside it, by the provider's stable ids and
    /// not by name, such as `repository:123`. An adapter always writes the same place the same way.
    pub namespace: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerMappingItemState {
    pub status: TrackerMappingItemStateStatus,
    /// Why it is closed. `other` when the provider gives a reason that has no counterpart here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<TrackerMappingItemStateReason>,
}

impl TrackerMappingItemState {
    /// The fields without a default. The others have theirs.
    pub fn new(status: TrackerMappingItemStateStatus) -> Self {
        Self { status, reason: None }
    }
}

orrery_schema::string_enum! {
    pub enum TrackerMappingItemStateStatus {
        Open = "open",
        Closed = "closed",
    }
}

orrery_schema::string_enum! {
    /// Why it is closed. `other` when the provider gives a reason that has no counterpart here.
    pub enum TrackerMappingItemStateReason {
        Completed = "completed",
        NotPlanned = "not-planned",
        Duplicate = "duplicate",
        Other = "other",
    }
}

/// The items that must be finished before this one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum TrackerMappingItemDependencies {
    Item(TrackerMappingItemDependenciesItem),
    Unresolved(TrackerMappingItemDependenciesUnresolved),
}

impl<'de> Deserialize<'de> for TrackerMappingItemDependencies {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("item") => types::read(value).map(Self::Item),
            Some("unresolved") => types::read(value).map(Self::Unresolved),
            _ => Err(types::unknown_tag("TrackerMappingItemDependencies", "kind", &value)),
        }
    }
}

impl TrackerMappingItemDependencies {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Item(_) => "item",
            Self::Unresolved(_) => "unresolved",
        }
    }
}

impl From<TrackerMappingItemDependenciesItem> for TrackerMappingItemDependencies {
    fn from(value: TrackerMappingItemDependenciesItem) -> Self {
        Self::Item(value)
    }
}

impl From<TrackerMappingItemDependenciesUnresolved> for TrackerMappingItemDependencies {
    fn from(value: TrackerMappingItemDependenciesUnresolved) -> Self {
        Self::Unresolved(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TrackerMappingItemDependenciesItem {
    pub r#ref: TrackerMappingItemRef,
}

impl Serialize for TrackerMappingItemDependenciesItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "item")?;
        map.serialize_entry("ref", &self.r#ref)?;
        map.end()
    }
}

impl TrackerMappingItemDependenciesItem {
    pub const KIND: &'static str = "item";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct TrackerMappingItemDependenciesUnresolved {
    pub url: String,
    pub reason: TrackerMappingItemDependenciesUnresolvedReason,
}

impl Serialize for TrackerMappingItemDependenciesUnresolved {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "unresolved")?;
        map.serialize_entry("url", &self.url)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl TrackerMappingItemDependenciesUnresolved {
    pub const KIND: &'static str = "unresolved";
}

orrery_schema::string_enum! {
    pub enum TrackerMappingItemDependenciesUnresolvedReason {
        OtherNamespace = "other-namespace",
        NotVisible = "not-visible",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerMappingItemAssignees {
    pub id: String,
    pub name: String,
}

orrery_schema::string_enum! {
    /// Fields this read says nothing about: their values above are placeholders, not facts.
    pub enum TrackerMappingItemUnread {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerMappingItemNotes {
    pub code: TrackerMappingItemNotesCode,
    pub field: TrackerMappingItemUnread,
    /// What it means and what to do about it, in a sentence.
    pub message: String,
    /// The provider's own value, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<String>,
}

impl TrackerMappingItemNotes {
    /// The fields without a default. The others have theirs.
    pub fn new(code: TrackerMappingItemNotesCode, field: TrackerMappingItemUnread, message: String) -> Self {
        Self {
            code,
            field,
            message,
            native: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum TrackerMappingItemNotesCode {
        FieldUnsupported = "field-unsupported",
        ValueUnmapped = "value-unmapped",
        RelationUnresolved = "relation-unresolved",
        ListTruncated = "list-truncated",
    }
}

/// `TrackerMappingSchema`
pub static TRACKER_MAPPING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2418);
orrery_schema::parsed!(TrackerMapping, TRACKER_MAPPING_SCHEMA);
