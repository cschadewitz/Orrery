//! Generated from packages/core/src/model/memory.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// Narrowest first: a user's own entry at a narrower place wins over a wider one on the same topic.
pub const MEMORY_PLACE_PRECEDENCE: &[&str] = &["repo", "project", "everywhere"];

orrery_schema::string_enum! {
    /// What an entry is about.
    pub enum MemoryKind {
        Preference = "preference",
        Convention = "convention",
        Lesson = "lesson",
        Person = "person",
        Rationale = "rationale",
        Context = "context",
    }
}

/// Who an entry belongs to. `shared` entries are the project's; a `user` entry is one
/// principal's own and reaches only runs that work for that principal. Stored on every entry
/// from the first version, so per-person memory is additive later (today the service writes user
/// entries for the daemon owner only, #1395).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MemoryOwner {
    Shared(MemoryOwnerShared),
    User(MemoryOwnerUser),
}

impl<'de> Deserialize<'de> for MemoryOwner {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("shared") => types::read(value).map(Self::Shared),
            Some("user") => types::read(value).map(Self::User),
            _ => Err(types::unknown_tag("MemoryOwner", "kind", &value)),
        }
    }
}

impl MemoryOwner {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Shared(_) => "shared",
            Self::User(_) => "user",
        }
    }
}

impl From<MemoryOwnerShared> for MemoryOwner {
    fn from(value: MemoryOwnerShared) -> Self {
        Self::Shared(value)
    }
}

impl From<MemoryOwnerUser> for MemoryOwner {
    fn from(value: MemoryOwnerUser) -> Self {
        Self::User(value)
    }
}

/// Where an entry applies.
/// - `everywhere`: every session (of the owner, for a user entry).
/// - `project`: one Orrery workspace, by its workspace identity (the UUID the store keeps in
/// `workspace-identity/id`; packages/store/src/workspace-identity.ts). Not a path: a moved
/// checkout keeps its memory, a copied store is told apart by renewing its identity.
/// - `repo`: one repository, by the identity `repoIdentity` (memory/place.ts) derives from the
/// remote a workspace's checkout fetches from. The same repository in two workspaces shares
/// repo entries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MemoryPlace {
    Everywhere(MemoryPlaceEverywhere),
    Project(MemoryPlaceProject),
    Repo(MemoryPlaceRepo),
}

impl<'de> Deserialize<'de> for MemoryPlace {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("everywhere") => types::read(value).map(Self::Everywhere),
            Some("project") => types::read(value).map(Self::Project),
            Some("repo") => types::read(value).map(Self::Repo),
            _ => Err(types::unknown_tag("MemoryPlace", "kind", &value)),
        }
    }
}

impl MemoryPlace {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Everywhere(_) => "everywhere",
            Self::Project(_) => "project",
            Self::Repo(_) => "repo",
        }
    }
}

impl From<MemoryPlaceEverywhere> for MemoryPlace {
    fn from(value: MemoryPlaceEverywhere) -> Self {
        Self::Everywhere(value)
    }
}

impl From<MemoryPlaceProject> for MemoryPlace {
    fn from(value: MemoryPlaceProject) -> Self {
        Self::Project(value)
    }
}

impl From<MemoryPlaceRepo> for MemoryPlace {
    fn from(value: MemoryPlaceRepo) -> Self {
        Self::Repo(value)
    }
}

orrery_schema::string_enum! {
    /// How much an entry is believed: a person said it, a person confirmed it, or it was inferred.
    pub enum MemoryTrust {
        Stated = "stated",
        Confirmed = "confirmed",
        Inferred = "inferred",
    }
}

orrery_schema::string_enum! {
    /// The rung of the promotion ladder an entry holds (ADR 0012). L0 (the record and marks) is not
    /// an entry, and L4 leaves memory for a rule, a workflow step or `AGENTS.md`, so an entry is one
    /// of L1 note, L2 topic page, L3 pinned core. Level is separate from trust.
    pub enum MemoryLevel {
        L1 = "L1",
        L2 = "L2",
        L3 = "L3",
    }
}

orrery_schema::string_enum! {
    pub enum MemoryStatus {
        Proposed = "proposed",
        Active = "active",
        Stale = "stale",
        Superseded = "superseded",
    }
}

orrery_schema::string_enum! {
    /// `private` never leaves Orrery (no `AGENTS.md`, no export); `shareable` may.
    pub enum MemoryVisibility {
        Private = "private",
        Shareable = "shareable",
    }
}

/// What an entry was learned from. No source, no entry. `ref` is the record's id (a run, an
/// event, an artifact, a request, a plan journal entry, another memory entry) or, for a
/// `statement`, the principal who said it. `quote` is a short verbatim excerpt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySource {
    pub kind: MemorySourceKind,
    pub r#ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

impl MemorySource {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: MemorySourceKind, r#ref: String) -> Self {
        Self {
            kind,
            r#ref,
            quote: None,
            at: None,
        }
    }
}

/// Who made a change: a person (by principal), an agent, a named policy, or Orrery itself.
/// Recorded on every entry and journal event. A move to L3 needs a `person` or a `policy` that
/// names itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryOrigin {
    pub kind: MemoryOriginKind,
    /// The principal for a person, the agent id for an agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The policy's name, for `kind: policy`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

impl MemoryOrigin {
    /// The fields without a default. The others have theirs.
    pub fn new(kind: MemoryOriginKind) -> Self {
        Self {
            kind,
            actor: None,
            policy: None,
            run_id: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntry {
    /// `mem_…`.
    pub id: String,
    pub kind: MemoryKind,
    pub owner: MemoryOwner,
    pub place: MemoryPlace,
    /// What is remembered, as it would be told to an agent.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// What the entry is about, when it can be compared with others (`test-runner`, `commit-style`).
    /// Entries without a topic never override or conflict with anything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    pub sources: Vec<MemorySource>,
    pub trust: MemoryTrust,
    pub level: MemoryLevel,
    pub status: MemoryStatus,
    pub visibility: MemoryVisibility,
    pub valid_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_confirmed: Option<String>,
    /// Entries this one replaced.
    pub supersedes: Vec<String>,
    /// For a proposal only: the entry it would replace once accepted (#1402: consolidation's
    /// `update` and `supersede`). Proposing a replacement changes nothing; accepting it does (#1403).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    /// Set by the journal when another entry replaces this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// The entry this one is a linked copy of (a scope change copies, never moves).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    /// Linked copies of this entry, kept by the journal.
    pub copies: Vec<String>,
    pub origin: MemoryOrigin,
    pub created_at: String,
    pub updated_at: String,
}

impl MemoryEntry {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        kind: MemoryKind,
        owner: MemoryOwner,
        place: MemoryPlace,
        text: String,
        sources: Vec<MemorySource>,
        trust: MemoryTrust,
        valid_from: String,
        origin: MemoryOrigin,
        created_at: String,
        updated_at: String,
    ) -> Self {
        Self {
            id,
            kind,
            owner,
            place,
            text,
            why: None,
            topic: None,
            sources,
            trust,
            level: MemoryLevel::L1,
            status: MemoryStatus::Proposed,
            visibility: MemoryVisibility::Private,
            valid_from,
            last_confirmed: None,
            supersedes: Vec::new(),
            replaces: None,
            superseded_by: None,
            copy_of: None,
            copies: Vec::new(),
            origin,
            created_at,
            updated_at,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct MemoryOwnerShared {}

impl Serialize for MemoryOwnerShared {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "shared")?;
        map.end()
    }
}

impl MemoryOwnerShared {
    pub const KIND: &'static str = "shared";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MemoryOwnerUser {
    pub principal: String,
}

impl Serialize for MemoryOwnerUser {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "user")?;
        map.serialize_entry("principal", &self.principal)?;
        map.end()
    }
}

impl MemoryOwnerUser {
    pub const KIND: &'static str = "user";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct MemoryPlaceEverywhere {}

impl Serialize for MemoryPlaceEverywhere {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "everywhere")?;
        map.end()
    }
}

impl MemoryPlaceEverywhere {
    pub const KIND: &'static str = "everywhere";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MemoryPlaceProject {
    pub workspace: String,
}

impl Serialize for MemoryPlaceProject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "project")?;
        map.serialize_entry("workspace", &self.workspace)?;
        map.end()
    }
}

impl MemoryPlaceProject {
    pub const KIND: &'static str = "project";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MemoryPlaceRepo {
    pub repo: String,
}

impl Serialize for MemoryPlaceRepo {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "repo")?;
        map.serialize_entry("repo", &self.repo)?;
        map.end()
    }
}

impl MemoryPlaceRepo {
    pub const KIND: &'static str = "repo";
}

orrery_schema::string_enum! {
    pub enum MemorySourceKind {
        Run = "run",
        Event = "event",
        Artifact = "artifact",
        Request = "request",
        PlanEvent = "plan-event",
        Statement = "statement",
        Entry = "entry",
    }
}

orrery_schema::string_enum! {
    pub enum MemoryOriginKind {
        Person = "person",
        Agent = "agent",
        Policy = "policy",
        System = "system",
    }
}

/// A topic key: kebab-case. Entries on one topic are compared for precedence and conflicts.
pub type MemoryTopic = String;

/// `MemoryKindSchema`
pub static MEMORY_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 2092);
/// `MemoryOwnerSchema`
pub static MEMORY_OWNER_SCHEMA: Schema = Schema::at(&super::GRAPH, 2097);
/// `MemoryPlaceSchema`
pub static MEMORY_PLACE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2104);
/// `MemoryTrustSchema`
pub static MEMORY_TRUST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2105);
/// `MemoryLevelSchema`
pub static MEMORY_LEVEL_SCHEMA: Schema = Schema::at(&super::GRAPH, 2106);
/// `MemoryStatusSchema`
pub static MEMORY_STATUS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2107);
/// `MemoryVisibilitySchema`
pub static MEMORY_VISIBILITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2108);
/// `MemorySourceSchema`
pub static MEMORY_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2110);
/// `MemoryOriginSchema`
pub static MEMORY_ORIGIN_SCHEMA: Schema = Schema::at(&super::GRAPH, 2112);
/// `MemoryTopicSchema`
pub static MEMORY_TOPIC_SCHEMA: Schema = Schema::at(&super::GRAPH, 2113);
/// `MemoryEntrySchema`
pub static MEMORY_ENTRY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2119);
orrery_schema::parsed!(MemoryOwner, MEMORY_OWNER_SCHEMA);
orrery_schema::parsed!(MemoryPlace, MEMORY_PLACE_SCHEMA);
orrery_schema::parsed!(MemorySource, MEMORY_SOURCE_SCHEMA);
orrery_schema::parsed!(MemoryOrigin, MEMORY_ORIGIN_SCHEMA);
orrery_schema::parsed!(MemoryEntry, MEMORY_ENTRY_SCHEMA);
