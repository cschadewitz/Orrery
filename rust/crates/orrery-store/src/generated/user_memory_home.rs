//! Generated from packages/store/src/user-memory-home.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use orrery_model::generated::model_memory_events::MemoryEvent;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UserMemoryHomeBackup {
    pub id: String,
    pub owner: String,
    pub events: Vec<MemoryEvent>,
}

impl Serialize for UserMemoryHomeBackup {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("format", "orrery-user-memory-home")?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("owner", &self.owner)?;
        map.serialize_entry("events", &self.events)?;
        map.end()
    }
}

impl UserMemoryHomeBackup {
    pub const FORMAT: &'static str = "orrery-user-memory-home";
    pub const VERSION: i64 = 1;
}

/// `UserMemoryHomeBackupSchema`
pub static USER_MEMORY_HOME_BACKUP_SCHEMA: Schema = Schema::at(&super::GRAPH, 170);
orrery_schema::parsed!(UserMemoryHomeBackup, USER_MEMORY_HOME_BACKUP_SCHEMA);
