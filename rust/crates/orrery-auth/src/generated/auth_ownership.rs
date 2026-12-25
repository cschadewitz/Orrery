//! Generated from packages/daemon/src/auth/ownership.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OwnershipFile {
    pub runs: IndexMap<String, String>,
}

impl Serialize for OwnershipFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("runs", &self.runs)?;
        map.end()
    }
}

impl OwnershipFile {
    pub const VERSION: i64 = 1;
}
