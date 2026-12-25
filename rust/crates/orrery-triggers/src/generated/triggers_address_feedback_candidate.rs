//! Generated from packages/engine/src/triggers/address-feedback-candidate.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_agent::AgentSelector;

/// What a bound check could read, as its receipt records it (#2150): the snapshot's tree, the
/// digest of the whole work directory it ran on (the tree as written plus prepare's outputs), the
/// prepare vectors that made it, the environment, the host roots it could read (named, not
/// digested), no network, and the bubblewrap that enforced it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackVerifyInputs {
    pub tree: String,
    pub work: String,
    pub prepare: Vec<Vec<String>>,
    pub env: IndexMap<String, String>,
    pub host_roots: Vec<String>,
    pub isolation: String,
}

impl Serialize for FeedbackVerifyInputs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("tree", &self.tree)?;
        map.serialize_entry("work", &self.work)?;
        map.serialize_entry("prepare", &self.prepare)?;
        map.serialize_entry("env", &self.env)?;
        map.serialize_entry("hostRoots", &self.host_roots)?;
        map.serialize_entry("network", "none")?;
        map.serialize_entry("isolation", &self.isolation)?;
        map.end()
    }
}

impl FeedbackVerifyInputs {
    pub const NETWORK: &'static str = "none";
}

/// The `feedback-snapshot` artifact's data: the tree the agent left, on the batch's head.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackSnapshot {
    pub batch_id: String,
    pub run_id: String,
    pub parent: String,
    pub tree: String,
}

impl Serialize for FeedbackSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("batchId", &self.batch_id)?;
        map.serialize_entry("runId", &self.run_id)?;
        map.serialize_entry("parent", &self.parent)?;
        map.serialize_entry("tree", &self.tree)?;
        map.end()
    }
}

impl FeedbackSnapshot {
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeFields {
    pub vectors: NodeFieldsVectors,
    /// Which of the configuration's agents answers.
    pub agent: AgentSelector,
}

orrery_schema::string_enum! {
    pub enum NodeFieldsVectors {
        Prepare = "prepare",
        Verify = "verify",
    }
}

/// `FeedbackVerifyInputsSchema`
pub static FEEDBACK_VERIFY_INPUTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 32);
/// `FeedbackSnapshotSchema`
pub static FEEDBACK_SNAPSHOT_SCHEMA: Schema = Schema::at(&super::GRAPH, 34);
/// `NodeFieldsSchema`
pub static NODE_FIELDS_SCHEMA: Schema = Schema::at(&super::GRAPH, 36);
orrery_schema::parsed!(FeedbackVerifyInputs, FEEDBACK_VERIFY_INPUTS_SCHEMA);
orrery_schema::parsed!(FeedbackSnapshot, FEEDBACK_SNAPSHOT_SCHEMA);
orrery_schema::parsed!(NodeFields, NODE_FIELDS_SCHEMA);
