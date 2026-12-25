//! Generated from packages/protocol/src/update-window.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::first_run_fence::FenceDirectory;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Anchor {
    pub id: String,
    pub root: FenceDirectory,
    pub control: FenceDirectory,
}

impl Serialize for Anchor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("root", &self.root)?;
        map.serialize_entry("control", &self.control)?;
        map.end()
    }
}

impl Anchor {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWindowState {
    pub id: String,
    pub roots: Vec<FenceDirectory>,
    pub phase: UpdateWindowStatePhase,
    pub attempt: Option<String>,
    pub candidate: Option<String>,
    pub launch_hash: Option<String>,
}

impl Serialize for UpdateWindowState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("roots", &self.roots)?;
        map.serialize_entry("phase", &self.phase)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("candidate", &self.candidate)?;
        map.serialize_entry("launchHash", &self.launch_hash)?;
        map.end()
    }
}

impl UpdateWindowState {
    pub const VERSION: i64 = 1;
}

impl UpdateWindowState {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, roots: Vec<FenceDirectory>, phase: UpdateWindowStatePhase) -> Self {
        Self {
            id,
            roots,
            phase,
            attempt: None,
            candidate: None,
            launch_hash: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Enrollment {
    pub id: String,
    pub roots: Vec<FenceDirectory>,
    pub control: FenceDirectory,
}

impl Serialize for Enrollment {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("roots", &self.roots)?;
        map.serialize_entry("control", &self.control)?;
        map.end()
    }
}

impl Enrollment {
    pub const VERSION: i64 = 1;
}

orrery_schema::string_enum! {
    pub enum UpdateWindowStatePhase {
        Open = "open",
        Draining = "draining",
        Deferring = "deferring",
        Stopping = "stopping",
        Closed = "closed",
        Migrating = "migrating",
        Validating = "validating",
        Restoring = "restoring",
        Restored = "restored",
        Validated = "validated",
    }
}

/// `uuid`
pub static UUID_SCHEMA: Schema = Schema::at(&super::GRAPH, 2556);
/// `digest`
pub static DIGEST_SCHEMA: Schema = Schema::at(&super::GRAPH, 2557);
/// `AnchorSchema`
pub static ANCHOR_SCHEMA: Schema = Schema::at(&super::GRAPH, 2558);
/// `UpdateWindowStateSchema`
pub static UPDATE_WINDOW_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2563);
/// `EnrollmentSchema`
pub static ENROLLMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2564);
orrery_schema::parsed!(Anchor, ANCHOR_SCHEMA);
orrery_schema::parsed!(UpdateWindowState, UPDATE_WINDOW_STATE_SCHEMA);
orrery_schema::parsed!(Enrollment, ENROLLMENT_SCHEMA);
