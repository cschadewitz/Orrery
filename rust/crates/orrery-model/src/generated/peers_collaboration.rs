//! Generated from packages/core/src/peers/collaboration.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde_json::Value;

use super::peers_limits::PeerLimitsInput;
use super::peers_scope::PeerAction;

/// The most participants one group may hold in one scope, whatever the configuration says.
pub const PEER_GROUP_PARTICIPANTS_CEILING: i64 = 64;

/// A group's participant bound when its configuration states none.
pub const PEER_GROUP_PARTICIPANTS_DEFAULT: i64 = 8;

/// How many groups one node may join (the participant record's bound).
pub const PEER_NODE_GROUPS_MAX: i64 = 8;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerGroupConfig {
    /// Open participants one scope may hold in this group at once.
    pub max_participants: i64,
}

impl Default for PeerGroupConfig {
    fn default() -> Self {
        Self { max_participants: 8 }
    }
}

/// `collaboration` in `orrery.config.yaml`: the groups a workflow may use, and the workspace's limits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerCollaborationConfig {
    pub groups: IndexMap<String, PeerGroupConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<PeerLimitsInput>,
}

/// `collaboration` on an agent node: which groups its participant joins, what it may do there,
/// how many extra inbox turns its step may take, whether it accepts steering (#1854), and any
/// limit it lowers below the workspace's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeCollaboration {
    /// One group or several. Each must be one the configuration names.
    pub group: NodeCollaborationGroup,
    pub can: Vec<PeerAction>,
    /// Extra inbox turns per step visit; default 1, 0 turns them off. Bounded by the workspace's limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inbox_turns: Option<i64>,
    /// Accept `steer` messages into a running turn (#1854). Default off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steer: Option<bool>,
    /// Lower any limit for this node's participant; never raised past the workspace's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<PeerLimitsInput>,
}

impl NodeCollaboration {
    /// The fields without a default. The others have theirs.
    pub fn new(group: NodeCollaborationGroup, can: Vec<PeerAction>) -> Self {
        Self {
            group,
            can,
            inbox_turns: None,
            steer: None,
            limits: None,
        }
    }
}

/// One group or several. Each must be one the configuration names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum NodeCollaborationGroup {
    String(String),
    List(Vec<String>),
}

impl<'de> Deserialize<'de> for NodeCollaborationGroup {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_array()
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::List(inner));
        }
        Err(types::no_variant("NodeCollaborationGroup"))
    }
}

/// `PeerGroupConfigSchema`
pub static PEER_GROUP_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1310);
/// `PeerCollaborationConfigSchema`
pub static PEER_COLLABORATION_CONFIG_SCHEMA: Schema = Schema::at(&super::GRAPH, 1314);
/// `NodeCollaborationSchema`
pub static NODE_COLLABORATION_SCHEMA: Schema = Schema::at(&super::GRAPH, 1318);
orrery_schema::parsed!(PeerGroupConfig, PEER_GROUP_CONFIG_SCHEMA);
orrery_schema::parsed!(PeerCollaborationConfig, PEER_COLLABORATION_CONFIG_SCHEMA);
orrery_schema::parsed!(NodeCollaboration, NODE_COLLABORATION_SCHEMA);
