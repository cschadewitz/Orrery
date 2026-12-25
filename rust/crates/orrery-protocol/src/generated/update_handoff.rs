//! Generated from packages/protocol/src/update-handoff.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::first_run_fence::FenceDirectory;

/// The prefix of every record in the store's top level (`update-handoff.json.\<claimHash>`); store
/// carryover never copies or compares anything named with it.
pub const UPDATE_HANDOFF_FILE: &str = "update-handoff.json";

/// Starts that may try to carry one store forward under one handoff (the first, then retries).
pub const HANDOFF_ATTEMPTS: i64 = 3;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateHandoff {
    /// Written under the current name; the old name is what the release being updated from wrote.
    pub kind: UpdateHandoffKind,
    /// The journal claim this handoff passes ownership from: the stopped daemon's, or a retry's.
    pub reservation_id: String,
    pub claim_hash: String,
    pub workspace: FenceDirectory,
    pub store: FenceDirectory,
    /// The app version that stopped the daemon, and the version it installed.
    pub from: String,
    pub to: String,
    /// Starts that have already begun a carryover under this handoff.
    pub attempts: i64,
    pub created_at: String,
}

impl Serialize for UpdateHandoff {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("kind", &self.kind)?;
        map.serialize_entry("reservationId", &self.reservation_id)?;
        map.serialize_entry("claimHash", &self.claim_hash)?;
        map.serialize_entry("workspace", &self.workspace)?;
        map.serialize_entry("store", &self.store)?;
        map.serialize_entry("from", &self.from)?;
        map.serialize_entry("to", &self.to)?;
        map.serialize_entry("drained", &true)?;
        map.serialize_entry("attempts", &self.attempts)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.end()
    }
}

impl UpdateHandoff {
    pub const VERSION: i64 = 1;
    pub const DRAINED: bool = true;
}

orrery_schema::string_enum! {
    /// Written under the current name; the old name is what the release being updated from wrote.
    pub enum UpdateHandoffKind {
        OrreryUpdateHandoff = "orrery-update-handoff",
        OrcaUpdateHandoff = "orca-update-handoff",
    }
}

/// `digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2525);
/// `version`
pub static VERSION_SCHEMA: Schema = Schema::at(&super::GRAPH, 2526);
/// `UpdateHandoffSchema`
pub static UPDATE_HANDOFF_SCHEMA: Schema = Schema::at(&super::GRAPH, 2529);
orrery_schema::parsed!(UpdateHandoff, UPDATE_HANDOFF_SCHEMA);
