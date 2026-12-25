//! Generated from packages/core/src/model/run-provenance.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::model_capabilities::RedactedCapabilityManifest;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub value: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunProvenance {
    pub config_generation: String,
    pub workflow: RunProvenanceWorkflow,
    pub inputs: Vec<RunProvenanceInputs>,
    pub selections: Vec<RunProvenanceSelections>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<Choice>,
    /// Effective dispatch default; individual node pins may select another workflow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_workflow: Option<Choice>,
    /// Peer collaboration (#373, experimental flag `peer-collaboration`): each collaborating node's
    /// settled groups, actions, inbox turns and steering, and the digest of the whole resolution
    /// (limits and group bounds included). Absent when no node collaborates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<RunProvenanceCollaboration>,
}

impl RunProvenance {
    /// The fields without a default. The others have theirs.
    pub fn new(
        config_generation: String,
        workflow: RunProvenanceWorkflow,
        inputs: Vec<RunProvenanceInputs>,
        selections: Vec<RunProvenanceSelections>,
    ) -> Self {
        Self {
            config_generation,
            workflow,
            inputs,
            selections,
            template_pack: None,
            item_workflow: None,
            collaboration: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProvenanceWorkflow {
    pub id: String,
    pub version: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RunProvenanceInputs {
    pub name: String,
    pub source: RunProvenanceInputsSource,
}

impl Serialize for RunProvenanceInputs {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("name", &self.name)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("value", "[REDACTED]")?;
        map.end()
    }
}

impl RunProvenanceInputs {
    pub const VALUE: &'static str = "[REDACTED]";
}

orrery_schema::string_enum! {
    pub enum RunProvenanceInputsSource {
        Caller = "caller",
        Workflow = "workflow",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunProvenanceSelections {
    pub node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub agent: Choice,
    pub host: Choice,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub template: Option<RunProvenanceSelectionsTemplate>,
    /// The step's resolved MCP servers and skills (#335): ids, the scope each came from and a
    /// skill's version and content digest. Never a definition, argument or environment value.
    /// Absent on records from before #335.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<RedactedCapabilityManifest>,
}

impl RunProvenanceSelections {
    /// The fields without a default. The others have theirs.
    pub fn new(node_id: String, agent: Choice, host: Choice) -> Self {
        Self {
            node_id,
            role: None,
            agent,
            host,
            model: None,
            template: None,
            capabilities: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProvenanceSelectionsTemplate {
    pub value: String,
    pub source: String,
    /// Digest of the captured parsed instruction asset; optional for historical records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partials: Option<Vec<RunProvenanceSelectionsTemplatePartials>>,
}

impl RunProvenanceSelectionsTemplate {
    /// The fields without a default. The others have theirs.
    pub fn new(value: String, source: String) -> Self {
        Self {
            value,
            source,
            revision: None,
            partials: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProvenanceSelectionsTemplatePartials {
    pub id: String,
    pub revision: String,
}

/// Peer collaboration (#373, experimental flag `peer-collaboration`): each collaborating node's
/// settled groups, actions, inbox turns and steering, and the digest of the whole resolution
/// (limits and group bounds included). Absent when no node collaborates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunProvenanceCollaboration {
    pub digest: String,
    pub nodes: Vec<RunProvenanceCollaborationNodes>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunProvenanceCollaborationNodes {
    pub node_id: String,
    pub groups: Vec<String>,
    pub can: Vec<String>,
    pub inbox_turns: i64,
    pub steer: bool,
}

/// `ChoiceSchema`
pub static CHOICE_SCHEMA: Schema = Schema::at(&super::GRAPH, 359);
/// `RunProvenanceSchema`
pub static RUN_PROVENANCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 379);
orrery_schema::parsed!(Choice, CHOICE_SCHEMA);
orrery_schema::parsed!(RunProvenance, RUN_PROVENANCE_SCHEMA);
