//! Generated from packages/protocol/src/memory.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_memory::{MemoryEntry, MemoryKind, MemoryStatus, MemoryVisibility};

pub const MEMORY_LIST_METHOD: &str = "memory.list";

pub const MEMORY_GET_METHOD: &str = "memory.get";

pub const MEMORY_ADD_METHOD: &str = "memory.add";

pub const MEMORY_SUPERSEDE_METHOD: &str = "memory.supersede";

pub const MEMORY_PIN_METHOD: &str = "memory.pin";

pub const MEMORY_UNPIN_METHOD: &str = "memory.unpin";

pub const MEMORY_FORGET_METHOD: &str = "memory.forget";

pub const MEMORY_DIGEST_METHOD: &str = "memory.digest";

pub const MEMORY_ACCEPT_METHOD: &str = "memory.accept";

pub const MEMORY_REJECT_METHOD: &str = "memory.reject";

pub const MEMORY_UNDO_METHOD: &str = "memory.undo";

pub const MEMORY_DECLINE_PIN_METHOD: &str = "memory.declinePin";

pub const MEMORY_READ_METHODS: &[&str] = &["memory.list", "memory.get", "memory.digest"];

pub const MEMORY_WRITE_METHODS: &[&str] = &[
    "memory.add",
    "memory.supersede",
    "memory.pin",
    "memory.unpin",
    "memory.forget",
    "memory.accept",
    "memory.reject",
    "memory.undo",
    "memory.declinePin",
];

pub const MEMORY_METHODS: &[&str] = &[
    "memory.list",
    "memory.get",
    "memory.digest",
    "memory.add",
    "memory.supersede",
    "memory.pin",
    "memory.unpin",
    "memory.forget",
    "memory.accept",
    "memory.reject",
    "memory.undo",
    "memory.declinePin",
];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryListParams {
    /// Only entries with one of these statuses. Absent: every status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<MemoryStatus>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryListResult {
    pub entries: Vec<MemoryEntry>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryGetParams {
    /// The entry the new one replaces; it keeps its owner and place kind.
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryResult {
    pub entry: MemoryEntry,
    pub as_of: String,
}

orrery_schema::string_enum! {
    /// Where a new entry applies, by kind: the daemon fills in the workspace and the configured repository.
    pub enum MemoryPlaceKindParam {
        Everywhere = "everywhere",
        Project = "project",
        Repo = "repo",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryAddParams {
    pub kind: MemoryKind,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<MemoryAddParamsOwner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<MemoryPlaceKindParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<MemoryVisibility>,
}

impl MemoryAddParams {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: MemoryKind, text: String) -> Self {
        Self {
            kind,
            text,
            why: None,
            topic: None,
            owner: None,
            place: None,
            visibility: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySupersedeParams {
    /// The entry the new one replaces; it keeps its owner and place kind.
    pub id: String,
    pub kind: MemoryKind,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<MemoryAddParamsOwner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<MemoryPlaceKindParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<MemoryVisibility>,
}

impl MemorySupersedeParams {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, kind: MemoryKind, text: String) -> Self {
        Self {
            id,
            kind,
            text,
            why: None,
            topic: None,
            owner: None,
            place: None,
            visibility: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryLevelParams {
    /// The entry the new one replaces; it keeps its owner and place kind.
    pub id: String,
    /// Why, for the journal. Redacted like an entry's text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl MemoryLevelParams {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { id, reason: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryForgetResult {
    /// Whether this call forgot the entry; `false` when it was already forgotten.
    pub forgotten: bool,
    /// Journal events whose copy of the entry's content was purged by this call.
    pub purged: i64,
    /// Where copies of the entry may remain, which Orrery cannot purge: plain sentences.
    pub remains: Vec<String>,
    pub as_of: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDigestParams {
    /// The period's start; default a week before `until`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// The period's end; default now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDigestResult {
    pub since: String,
    pub until: String,
    /// Notes the admission policy made active in the period; `entry` is absent once forgotten.
    pub admitted: Vec<MemoryDigestResultAdmitted>,
    /// Proposals waiting for a person.
    pub waiting: Vec<MemoryEntry>,
    /// 2.20 (#1404 part 2): notes that qualify for the pinned core but are a person's to pin, with
    /// why and the counts behind it. Only for a person; absent from an older daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestions: Option<Vec<MemoryDigestResultSuggestions>>,
    /// 2.20: why there are no suggestions to show when the counters could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestions_unknown: Option<String>,
    /// Hooks (#1941, the hooks branch's block, carried with 2.134; experimental flag `hooks`): which of
    /// `waiting` a `memory.admitting` gate held for a person, by the gate's id (a hook's or a plugin
    /// gate's, or `hooks` when they could not be asked), whether it failed and its fixed failure code.
    /// Never a reason or anything a gate wrote. Absent when none was; an older client strips it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<Vec<MemoryDigestResultHeld>>,
    pub as_of: String,
}

impl MemoryDigestResult {
    /// The fields without a default. The others have theirs.
    pub fn new(
        since: String,
        until: String,
        admitted: Vec<MemoryDigestResultAdmitted>,
        waiting: Vec<MemoryEntry>,
        as_of: String,
    ) -> Self {
        Self {
            since,
            until,
            admitted,
            waiting,
            suggestions: None,
            suggestions_unknown: None,
            held: None,
            as_of,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryAcceptParams {
    /// The entry the new one replaces; it keeps its owner and place kind.
    pub id: String,
    /// The person's own wording: the accepted note is then replaced by it (trust `stated`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl MemoryAcceptParams {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String) -> Self {
        Self { id, text: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDeclinePinResult {
    pub as_of: String,
}

impl Serialize for MemoryDeclinePinResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("declined", &true)?;
        map.serialize_entry("asOf", &self.as_of)?;
        map.end()
    }
}

impl MemoryDeclinePinResult {
    pub const DECLINED: bool = true;
}

/// An entry as the daemon holds it: sources, scope (owner and place), trust, level and status.
pub type MemoryEntryView = MemoryEntry;

orrery_schema::string_enum! {
    pub enum MemoryAddParamsOwner {
        Shared = "shared",
        User = "user",
    }
}

pub type MemoryForgetParams = MemoryGetParams;

/// Notes the admission policy made active in the period; `entry` is absent once forgotten.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDigestResultAdmitted {
    pub entry_id: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<MemoryEntry>,
    pub undoable: bool,
}

impl MemoryDigestResultAdmitted {
    /// The fields without a default. The others have theirs.
    pub fn new(entry_id: String, at: String, undoable: bool) -> Self {
        Self {
            entry_id,
            at,
            entry: None,
            undoable,
        }
    }
}

/// 2.20 (#1404 part 2): notes that qualify for the pinned core but are a person's to pin, with
/// why and the counts behind it. Only for a person; absent from an older daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryDigestResultSuggestions {
    pub entry: MemoryEntry,
    pub reason: String,
    pub reads: i64,
    pub confirmations: i64,
}

/// Hooks (#1941, the hooks branch's block, carried with 2.134; experimental flag `hooks`): which of
/// `waiting` a `memory.admitting` gate held for a person, by the gate's id (a hook's or a plugin
/// gate's, or `hooks` when they could not be asked), whether it failed and its fixed failure code.
/// Never a reason or anything a gate wrote. Absent when none was; an older client strips it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDigestResultHeld {
    pub entry_id: String,
    pub at: String,
    pub gate: String,
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

impl MemoryDigestResultHeld {
    /// The fields without a default. The others have theirs.
    pub fn new(entry_id: String, at: String, gate: String, failed: bool) -> Self {
        Self {
            entry_id,
            at,
            gate,
            failed,
            failure: None,
        }
    }
}

pub type MemoryRejectParams = MemoryGetParams;

pub type MemoryUndoParams = MemoryGetParams;

pub type MemoryDeclinePinParams = MemoryGetParams;
