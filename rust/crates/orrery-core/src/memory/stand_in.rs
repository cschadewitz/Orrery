//! Hand-written stand-ins for the types SCHEMA generates into `orrery-model`. Deleted when those arrive.

use serde::{Deserialize, Serialize};

use crate::stand_in::{journal_events, text_enum};

text_enum!(MemoryKind {
    Preference = "preference", Convention = "convention", Lesson = "lesson", Person = "person",
    Rationale = "rationale", Context = "context",
});
text_enum!(MemoryTrust { Stated = "stated", Confirmed = "confirmed", Inferred = "inferred" });
text_enum!(MemoryLevel { L1 = "L1", L2 = "L2", L3 = "L3" });
text_enum!(MemoryStatus { Proposed = "proposed", Active = "active", Stale = "stale", Superseded = "superseded" });
text_enum!(MemoryVisibility { Private = "private", Shareable = "shareable" });
text_enum!(MemorySourceKind {
    Run = "run", Event = "event", Artifact = "artifact", Request = "request", PlanEvent = "plan-event",
    Statement = "statement", Entry = "entry",
});
text_enum!(MemoryOriginKind { Person = "person", Agent = "agent", Policy = "policy", System = "system" });
text_enum!(MemoryPlaceKind { Everywhere = "everywhere", Project = "project", Repo = "repo" });
text_enum!(MemoryAdmissionMethodName { Ask = "ask", Auto = "auto" });

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MemoryOwner {
    Shared,
    User(MemoryOwnerUser),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryOwnerUser {
    pub principal: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MemoryPlace {
    Everywhere,
    Project(MemoryPlaceProject),
    Repo(MemoryPlaceRepo),
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPlaceProject {
    pub workspace: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryPlaceRepo {
    pub repo: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySource {
    pub kind: MemorySourceKind,
    pub r#ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryOrigin {
    pub kind: MemoryOriginKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

fn l1() -> MemoryLevel {
    MemoryLevel::L1
}
fn proposed() -> MemoryStatus {
    MemoryStatus::Proposed
}
fn private() -> MemoryVisibility {
    MemoryVisibility::Private
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    pub id: String,
    pub kind: MemoryKind,
    pub owner: MemoryOwner,
    pub place: MemoryPlace,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub sources: Vec<MemorySource>,
    pub trust: MemoryTrust,
    #[serde(default = "l1")]
    pub level: MemoryLevel,
    #[serde(default = "proposed")]
    pub status: MemoryStatus,
    #[serde(default = "private")]
    pub visibility: MemoryVisibility,
    pub valid_from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed: Option<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    #[serde(default)]
    pub copies: Vec<String>,
    pub origin: MemoryOrigin,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedMemoryEntry {
    pub id: String,
    pub owner: MemoryOwner,
    pub visibility: MemoryVisibility,
    pub level: MemoryLevel,
    pub status: MemoryStatus,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryId {
    pub entry_id: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryAddedPayload {
    pub entry: MemoryEntry,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_approved_by: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryMarkedStalePayload {
    pub entry_id: String,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemorySupersededPayload {
    pub entry_id: String,
    pub by: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryLevelMovedPayload {
    pub entry_id: String,
    pub from: MemoryLevel,
    pub to: MemoryLevel,
    pub reason: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryConsolidatedPayload {
    pub key: String,
    pub entries: Vec<MemoryEntry>,
    pub confirmed: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryHeldPayload {
    pub entry_id: String,
    pub gate: String,
    pub failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// An entry of a purged consolidation: whole, or without what it said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MemoryConsolidatedEntry {
    Whole(MemoryEntry),
    Redacted(RedactedMemoryEntry),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "was")]
pub enum MemoryRedactedPayload {
    #[serde(rename = "memory.added", rename_all = "camelCase")]
    MemoryAdded {
        entry: RedactedMemoryEntry,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_approved_by: Option<String>,
        purged_at: String,
    },
    #[serde(rename = "memory.consolidated", rename_all = "camelCase")]
    MemoryConsolidated {
        key: String,
        entries: Vec<MemoryConsolidatedEntry>,
        confirmed: Vec<String>,
        purged_at: String,
    },
    #[serde(rename = "memory.marked-stale", rename_all = "camelCase")]
    MemoryMarkedStale { entry_id: String, purged_at: String },
    #[serde(rename = "memory.level-moved", rename_all = "camelCase")]
    MemoryLevelMoved {
        entry_id: String,
        from: MemoryLevel,
        to: MemoryLevel,
        purged_at: String,
    },
}

journal_events!(MemoryEvent, origin: MemoryOrigin, {
    MemoryAdded = "memory.added" => MemoryEventMemoryAdded(MemoryAddedPayload),
    MemoryActivated = "memory.activated" => MemoryEventMemoryActivated(MemoryEntryId),
    MemoryConfirmed = "memory.confirmed" => MemoryEventMemoryConfirmed(MemoryEntryId),
    MemoryMarkedStale = "memory.marked-stale" => MemoryEventMemoryMarkedStale(MemoryMarkedStalePayload),
    MemorySuperseded = "memory.superseded" => MemoryEventMemorySuperseded(MemorySupersededPayload),
    MemoryLevelMoved = "memory.level-moved" => MemoryEventMemoryLevelMoved(MemoryLevelMovedPayload),
    MemoryConsolidated = "memory.consolidated" => MemoryEventMemoryConsolidated(MemoryConsolidatedPayload),
    MemoryHeld = "memory.held" => MemoryEventMemoryHeld(MemoryHeldPayload),
    MemoryForgotten = "memory.forgotten" => MemoryEventMemoryForgotten(MemoryEntryId),
    MemoryRedacted = "memory.redacted" => MemoryEventMemoryRedacted(MemoryRedactedPayload),
});
