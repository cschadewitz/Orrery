//! Generated from packages/core/src/model/agent-media.ts by rust/schema-export. Do not edit.

use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use std::sync::LazyLock;

/// The most bytes of one item that are kept.
pub const AGENT_MEDIA_ITEM_MAX_BYTES: i64 = 20_971_520;

/// The most bytes kept for one run. The same bytes returned again count once.
pub const AGENT_MEDIA_RUN_MAX_BYTES: i64 = 209_715_200;

/// The most items one update names or lists as left out, so no update can fill the log with them.
pub const AGENT_MEDIA_PER_UPDATE: i64 = 32;

/// `med_` and a ULID, as `newId("med")` makes it: what may be looked up in a log.
pub static AGENT_MEDIA_ID: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^med_[0-9A-HJKMNP-TV-Z]{26}$", ""));

/// Why an item was left out. `tooLarge`: past `AGENT_MEDIA_ITEM_MAX_BYTES`. `runLimit`: the run
/// already keeps as much as it may. `tooMany`: past `AGENT_MEDIA_PER_UPDATE`. `malformed`: it was
/// not base64. `protected`: its bytes hold a value the run protects. `notStored`: the store could
/// not write it. `notCopied`: it was returned on another daemon, and did not come from there (#2543).
/// The log's own schema takes any string, so a log with a later reason still loads.
pub const AGENT_MEDIA_OMITTED_REASONS: &[&str] = &[
    "tooLarge",
    "runLimit",
    "tooMany",
    "malformed",
    "protected",
    "notStored",
    "notCopied",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMedia {
    pub id: String,
    /// Checked against the first bytes (`checkedMediaType`), never only what the agent declared.
    pub media_type: String,
    pub size: i64,
    /// SHA-256 of the bytes, 64 lower-case hex digits.
    pub content_hash: String,
    /// A file name without folders, where the agent gave one. Untrusted text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl AgentMedia {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, media_type: String, size: i64, content_hash: String) -> Self {
        Self {
            id,
            media_type,
            size,
            content_hash,
            name: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMediaOmitted {
    pub reason: String,
    /// One sentence to show where the item would have been. Never quotes a protected value.
    pub detail: String,
}

/// `AgentMediaSchema`
pub static AGENT_MEDIA_SCHEMA: Schema = Schema::at(&super::GRAPH, 433);
/// `AgentMediaOmittedSchema`
pub static AGENT_MEDIA_OMITTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 434);
orrery_schema::parsed!(AgentMedia, AGENT_MEDIA_SCHEMA);
orrery_schema::parsed!(AgentMediaOmitted, AGENT_MEDIA_OMITTED_SCHEMA);
