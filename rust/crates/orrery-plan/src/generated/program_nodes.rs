//! Generated from packages/engine/src/program/nodes.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MaterializeWorkItemsNode {
    pub artifact: String,
}

impl Serialize for MaterializeWorkItemsNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", "custom:materialize-work-items")?;
        map.serialize_entry("artifact", &self.artifact)?;
        map.end()
    }
}

impl MaterializeWorkItemsNode {
    pub const TYPE: &'static str = "custom:materialize-work-items";
}

impl Default for MaterializeWorkItemsNode {
    fn default() -> Self {
        Self {
            artifact: "decomposition".to_owned(),
        }
    }
}

/// `MaterializeWorkItemsNodeSchema`
pub static MATERIALIZE_WORK_ITEMS_NODE_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
orrery_schema::parsed!(MaterializeWorkItemsNode, MATERIALIZE_WORK_ITEMS_NODE_SCHEMA);
