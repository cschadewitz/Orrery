//! Generated from packages/integrations/src/github/write-client.ts by rust/schema-export. Do not edit.

use serde::Deserialize;
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedCommentWire {
    pub id: i64,
    pub node_id: String,
}
