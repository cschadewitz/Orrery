//! Generated from packages/protocol/src/first-run-fence.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FenceDirectory {
    pub path: String,
    pub dev: String,
    pub ino: String,
    pub uid: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FenceBoot {
    pub boot_id: String,
    pub host_hash: String,
    pub kernel_domain: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FirstRunWriter {
    pub reservation_id: String,
    pub claim_hash: String,
    pub workspace: FenceDirectory,
    pub store: FenceDirectory,
    pub process_id: i64,
    pub generation: String,
    pub boot_id: String,
    pub host_hash: String,
    pub kernel_domain: String,
}

impl Serialize for FirstRunWriter {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("contract", "kernel-lifetime-v1")?;
        map.serialize_entry("reservationId", &self.reservation_id)?;
        map.serialize_entry("claimHash", &self.claim_hash)?;
        map.serialize_entry("workspace", &self.workspace)?;
        map.serialize_entry("store", &self.store)?;
        map.serialize_entry("processId", &self.process_id)?;
        map.serialize_entry("generation", &self.generation)?;
        map.serialize_entry("bootId", &self.boot_id)?;
        map.serialize_entry("hostHash", &self.host_hash)?;
        map.serialize_entry("kernelDomain", &self.kernel_domain)?;
        map.end()
    }
}

impl FirstRunWriter {
    pub const VERSION: i64 = 1;
    pub const CONTRACT: &'static str = "kernel-lifetime-v1";
}

/// `digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 1548);
/// `FenceDirectorySchema`
pub static FENCE_DIRECTORY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1549);
/// `FenceBootSchema`
pub static FENCE_BOOT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1550);
/// `WriterSchema`
pub static WRITER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1552);
orrery_schema::parsed!(FenceDirectory, FENCE_DIRECTORY_SCHEMA);
orrery_schema::parsed!(FenceBoot, FENCE_BOOT_SCHEMA);
orrery_schema::parsed!(FirstRunWriter, WRITER_SCHEMA);
