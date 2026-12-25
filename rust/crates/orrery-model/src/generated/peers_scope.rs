//! Generated from packages/core/src/peers/scope.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The scope kinds this release implements. Any other is reserved and refused.
pub const PEER_SUPPORTED_SCOPE_KINDS: &[&str] = &["run"];

/// The experimental flag every peer method, tool, notification, config key and permission is behind (#1853).
pub const PEER_COLLABORATION_FLAG: &str = "peer-collaboration";

orrery_schema::string_enum! {
    pub enum PeerScopeKind {
        Run = "run",
        Workspace = "workspace",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PeerScope {
    Run(PeerScopeRun),
    Workspace(PeerScopeWorkspace),
}

impl<'de> Deserialize<'de> for PeerScope {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("run") => types::read(value).map(Self::Run),
            Some("workspace") => types::read(value).map(Self::Workspace),
            _ => Err(types::unknown_tag("PeerScope", "kind", &value)),
        }
    }
}

impl PeerScope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Run(_) => "run",
            Self::Workspace(_) => "workspace",
        }
    }

    pub fn scope_id(&self) -> &str {
        match self {
            Self::Run(inner) => &inner.scope_id,
            Self::Workspace(inner) => &inner.scope_id,
        }
    }
}

impl From<PeerScopeRun> for PeerScope {
    fn from(value: PeerScopeRun) -> Self {
        Self::Run(value)
    }
}

impl From<PeerScopeWorkspace> for PeerScope {
    fn from(value: PeerScopeWorkspace) -> Self {
        Self::Workspace(value)
    }
}

orrery_schema::string_enum! {
    /// What a workflow node lets its participant do (`collaboration.can`):
    /// - `discover`: list the members of its groups (`peers_list`).
    /// - `send`: send and reply (`peer_send`). Needs a tool route; refused at validation on a route
    /// with none.
    /// - `receive`: be a recipient (`inbox_*` tools and checkpoint delivery).
    pub enum PeerAction {
        Discover = "discover",
        Send = "send",
        Receive = "receive",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerScopeRun {
    pub scope_id: String,
    /// The root run. Every run under it shares the scope.
    pub root_run_id: String,
}

impl Serialize for PeerScopeRun {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "run")?;
        map.serialize_entry("scopeId", &self.scope_id)?;
        map.serialize_entry("rootRunId", &self.root_run_id)?;
        map.end()
    }
}

impl PeerScopeRun {
    pub const KIND: &'static str = "run";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerScopeWorkspace {
    pub scope_id: String,
    pub workspace_id: String,
}

impl Serialize for PeerScopeWorkspace {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "workspace")?;
        map.serialize_entry("scopeId", &self.scope_id)?;
        map.serialize_entry("workspaceId", &self.workspace_id)?;
        map.end()
    }
}

impl PeerScopeWorkspace {
    pub const KIND: &'static str = "workspace";
}

/// `PeerScopeKindSchema`
pub static PEER_SCOPE_KIND_SCHEMA: Schema = Schema::at(&super::GRAPH, 1292);
/// `PeerScopeSchema`
pub static PEER_SCOPE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1297);
/// `PeerActionSchema`
pub static PEER_ACTION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1298);
orrery_schema::parsed!(PeerScope, PEER_SCOPE_SCHEMA);
