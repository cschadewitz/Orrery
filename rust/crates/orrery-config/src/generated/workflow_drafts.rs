//! Generated from packages/daemon/src/workflow-drafts.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_protocol::generated::workflow_drafts::{DraftLayout, DraftLayoutGraphs};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub text: String,
    /// The published layout, so the viewer and a new draft draw the same arrangement.
    pub layout: DraftLayout,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRecord {
    pub workflow_id: String,
    pub owner: String,
    pub created_at: String,
    pub updated_at: String,
    pub revision: i64,
    pub base: DraftRecordBase,
    pub text: String,
    /// The published layout, so the viewer and a new draft draw the same arrangement.
    pub layout: DraftLayout,
    pub past: Vec<Snapshot>,
    pub future: Vec<Snapshot>,
    /// A workflow that does not exist yet (#1373): where publish creates it, relative to the configuration directory.
    pub created: Option<DraftRecordCreated>,
    /// A starter's prompt templates (#1377), relative paths. `text` is absent on one that was
    /// already in the workspace when the draft was made: it is kept, never written.
    pub templates: Option<Vec<DraftRecordTemplates>>,
}

impl Serialize for DraftRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("workflowId", &self.workflow_id)?;
        map.serialize_entry("owner", &self.owner)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("updatedAt", &self.updated_at)?;
        map.serialize_entry("revision", &self.revision)?;
        map.serialize_entry("base", &self.base)?;
        map.serialize_entry("text", &self.text)?;
        map.serialize_entry("layout", &self.layout)?;
        map.serialize_entry("past", &self.past)?;
        map.serialize_entry("future", &self.future)?;
        if let Some(value) = &self.created {
            map.serialize_entry("created", value)?;
        }
        if let Some(value) = &self.templates {
            map.serialize_entry("templates", value)?;
        }
        map.end()
    }
}

impl DraftRecord {
    pub const V: i64 = 1;
}

impl DraftRecord {
    /// The fields without a default. The others have theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workflow_id: String,
        owner: String,
        created_at: String,
        updated_at: String,
        revision: i64,
        base: DraftRecordBase,
        text: String,
        layout: DraftLayout,
        past: Vec<Snapshot>,
        future: Vec<Snapshot>,
    ) -> Self {
        Self {
            workflow_id,
            owner,
            created_at,
            updated_at,
            revision,
            base,
            text,
            layout,
            past,
            future,
            created: None,
            templates: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutFile {
    pub workflow_id: String,
    pub graphs: IndexMap<String, IndexMap<String, DraftLayoutGraphs>>,
}

impl Serialize for LayoutFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("workflowId", &self.workflow_id)?;
        map.serialize_entry("graphs", &self.graphs)?;
        map.end()
    }
}

impl LayoutFile {
    pub const V: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DraftRecordBase {
    pub version: String,
    pub revision: String,
    pub text: String,
    /// The published layout, so the viewer and a new draft draw the same arrangement.
    pub layout: DraftLayout,
}

/// A workflow that does not exist yet (#1373): where publish creates it, relative to the configuration directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRecordCreated {
    pub path: String,
}

/// A starter's prompt templates (#1377), relative paths. `text` is absent on one that was
/// already in the workspace when the draft was made: it is kept, never written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftRecordTemplates {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl DraftRecordTemplates {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, path: String) -> Self {
        Self { id, path, text: None }
    }
}

/// `SnapshotSchema`
pub static SNAPSHOT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2);
/// `DraftRecordSchema`
pub static DRAFT_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 13);
/// `LayoutFileSchema`
pub static LAYOUT_FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 14);
orrery_schema::parsed!(Snapshot, SNAPSHOT_SCHEMA);
orrery_schema::parsed!(DraftRecord, DRAFT_RECORD_SCHEMA);
orrery_schema::parsed!(LayoutFile, LAYOUT_FILE_SCHEMA);
