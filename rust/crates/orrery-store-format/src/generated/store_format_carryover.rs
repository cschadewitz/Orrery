//! Generated from packages/store/src/store-format-carryover.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

/// Which file a slot is and in which Windows session it was created. `volume` and `file` are the
/// NTFS volume serial and file ID, so a copied or replaced slot no longer matches; `createdBoot` is
/// the Windows `BootId`, which Windows increases on every start and which no clock can move.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotIdentity {
    pub slot: String,
    pub volume: String,
    pub file: String,
    pub created_boot: i64,
}

impl Serialize for SlotIdentity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("format", &1)?;
        map.serialize_entry("tool", "orca-backup-slot")?;
        map.serialize_entry("slot", &self.slot)?;
        map.serialize_entry("volume", &self.volume)?;
        map.serialize_entry("file", &self.file)?;
        map.serialize_entry("createdBoot", &self.created_boot)?;
        map.end()
    }
}

impl SlotIdentity {
    pub const FORMAT: i64 = 1;
    pub const TOOL: &'static str = "orca-backup-slot";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// The {@link SnapshotRule} the backup was taken under; absent on one made before rule 2.
    pub rule: Option<i64>,
    pub from: String,
    pub to: String,
    pub created_at: String,
    pub files: i64,
    pub signature: String,
    /// Windows (#910): the slot the backup was archived into, as the slot recorded itself.
    pub slot: Option<SlotIdentity>,
}

impl Serialize for Manifest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("format", &1)?;
        if let Some(value) = &self.rule {
            map.serialize_entry("rule", value)?;
        }
        map.serialize_entry("tool", "orca-store-format")?;
        map.serialize_entry("from", &self.from)?;
        map.serialize_entry("to", &self.to)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.serialize_entry("files", &self.files)?;
        map.serialize_entry("signature", &self.signature)?;
        if let Some(value) = &self.slot {
            map.serialize_entry("slot", value)?;
        }
        map.end()
    }
}

impl Manifest {
    pub const FORMAT: i64 = 1;
    pub const TOOL: &'static str = "orca-store-format";
}

impl Manifest {
    /// The fields without a default. The others have theirs.
    pub fn new(from: String, to: String, created_at: String, files: i64, signature: String) -> Self {
        Self {
            rule: None,
            from,
            to,
            created_at,
            files,
            signature,
            slot: None,
        }
    }
}

/// `SlotIdentitySchema`
pub static SLOT_IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
/// `ManifestSchema`
pub static MANIFEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 49);
orrery_schema::parsed!(SlotIdentity, SLOT_IDENTITY_SCHEMA);
orrery_schema::parsed!(Manifest, MANIFEST_SCHEMA);
