//! Generated from packages/protocol/src/memory.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_memory::{
    MemoryEntry, MemoryKind, MemoryLevel, MemoryOrigin, MemoryStatus, MemoryVisibility,
};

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

pub const MEMORY_HISTORY_METHOD: &str = "memory.history";

pub const MEMORY_READ_METHODS: &[&str] = &["memory.list", "memory.get", "memory.digest", "memory.history"];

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
    "memory.history",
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

/// The most moves one answer carries: the newest are kept, and `earlier` counts the rest.
pub const MEMORY_HISTORY_MAX: i64 = 200;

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
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryResult {
    pub entry: MemoryEntry,
    pub as_of: String,
}

/// One move of an entry (2.190, #1407). `kind` is what happened: `written` (with the `status` and
/// `level` it began at), `held`, `activated`, `confirmed`, `stale`, `level`, `superseded` or
/// `replaced`. It is open, so a client shows a kind it does not know by name rather than refuse the
/// history. The fields after it are present only for the kinds that have them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryMoveView {
    pub at: String,
    pub origin: MemoryOrigin,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<MemoryStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<MemoryLevel>,
    /// The entries it took the place of in this move.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<MemoryLevel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<MemoryLevel>,
    /// Why, for `stale` and `level`, as the journal holds it (redacted when it was written).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The entry that took its place, for `superseded`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The gate that held it, for `held`: its id, whether it failed, and its fixed code. Never its words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

impl MemoryMoveView {
    /// The fields without a default. The others have theirs.
    pub fn new(at: String, origin: MemoryOrigin, kind: String) -> Self {
        Self {
            at,
            origin,
            kind,
            status: None,
            level: None,
            replaced: None,
            from: None,
            to: None,
            reason: None,
            by: None,
            gate: None,
            failed: None,
            failure: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryHistoryResult {
    pub id: String,
    /// Oldest first; the newest `MEMORY_HISTORY_MAX`.
    pub moves: Vec<MemoryMoveView>,
    /// How many older moves were left out.
    pub earlier: i64,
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

pub type MemoryHistoryParams = MemoryGetParams;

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

/// `MemoryEntryViewSchema`
pub static MEMORY_ENTRY_VIEW_SCHEMA: Schema = Schema::at(&orrery_model::generated::GRAPH, 2219);
/// `EntryId`
pub static ENTRY_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2149);
/// `MemoryListParamsSchema`
pub static MEMORY_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2152);
/// `MemoryListResultSchema`
pub static MEMORY_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2154);
/// `MemoryGetParamsSchema`
pub static MEMORY_GET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2155);
/// `MemoryEntryResultSchema`
pub static MEMORY_ENTRY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2156);
/// `MemoryHistoryParamsSchema`
pub static MEMORY_HISTORY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2157);
/// `MemoryMoveViewSchema`
pub static MEMORY_MOVE_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2160);
/// `MemoryHistoryResultSchema`
pub static MEMORY_HISTORY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2162);
/// `MemoryPlaceKindParamSchema`
pub static MEMORY_PLACE_KIND_PARAM_SCHEMA: Schema = Schema::at(&super::GRAPH, 2163);
/// `MemoryAddParamsSchema`
pub static MEMORY_ADD_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2172);
/// `MemorySupersedeParamsSchema`
pub static MEMORY_SUPERSEDE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2173);
/// `MemoryLevelParamsSchema`
pub static MEMORY_LEVEL_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2176);
/// `MemoryForgetParamsSchema`
pub static MEMORY_FORGET_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2177);
/// `MemoryForgetResultSchema`
pub static MEMORY_FORGET_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2178);
/// `IsoTime`
pub static ISO_TIME_SCHEMA: Schema = Schema::at(&super::GRAPH, 2179);
/// `MemoryDigestParamsSchema`
pub static MEMORY_DIGEST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2181);
/// `MemoryDigestResultSchema`
pub static MEMORY_DIGEST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2191);
/// `MemoryAcceptParamsSchema`
pub static MEMORY_ACCEPT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2193);
/// `MemoryRejectParamsSchema`
pub static MEMORY_REJECT_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2194);
/// `MemoryUndoParamsSchema`
pub static MEMORY_UNDO_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2195);
/// `MemoryDeclinePinParamsSchema`
pub static MEMORY_DECLINE_PIN_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2196);
/// `MemoryDeclinePinResultSchema`
pub static MEMORY_DECLINE_PIN_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2197);
orrery_schema::parsed!(MemoryListParams, MEMORY_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryListResult, MEMORY_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(MemoryGetParams, MEMORY_GET_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryEntryResult, MEMORY_ENTRY_RESULT_SCHEMA);
orrery_schema::parsed!(MemoryMoveView, MEMORY_MOVE_VIEW_SCHEMA);
orrery_schema::parsed!(MemoryHistoryResult, MEMORY_HISTORY_RESULT_SCHEMA);
orrery_schema::parsed!(MemoryAddParams, MEMORY_ADD_PARAMS_SCHEMA);
orrery_schema::parsed!(MemorySupersedeParams, MEMORY_SUPERSEDE_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryLevelParams, MEMORY_LEVEL_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryForgetResult, MEMORY_FORGET_RESULT_SCHEMA);
orrery_schema::parsed!(MemoryDigestParams, MEMORY_DIGEST_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryDigestResult, MEMORY_DIGEST_RESULT_SCHEMA);
orrery_schema::parsed!(MemoryAcceptParams, MEMORY_ACCEPT_PARAMS_SCHEMA);
orrery_schema::parsed!(MemoryDeclinePinResult, MEMORY_DECLINE_PIN_RESULT_SCHEMA);
