//! Generated from packages/integrations/src/github/write-client.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedCommentWire {
    pub id: i64,
    pub node_id: String,
}

/// `Id`
pub static ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 118);
/// `CreatedCommentWire`
pub static CREATED_COMMENT_WIRE_SCHEMA: Schema = Schema::at(&super::GRAPH, 119);
orrery_schema::parsed!(CreatedCommentWire, CREATED_COMMENT_WIRE_SCHEMA);
