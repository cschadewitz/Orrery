//! Generated from packages/protocol/src/update-go-back.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

/// The workstream's flag.
pub const UPDATE_GO_BACK_FLAG: &str = "update-go-back";

/// The formats of the desktop app's own state outside the daemon's store: preferences, the run
/// intents journal and launch history, remote profiles, and the first-run journal. Change it
/// whenever a release writes any of them in a way an older app cannot read back, as
/// `STORE_FORMAT_EPOCH` is changed for the store. A go-back never crosses a change of it.
pub const APP_STATE_EPOCH: &str = "app-state-v1";

/// This build's store format: `storeEpoch` in release-compatibility.json (a test holds them equal).
pub const BUILD_STORE_EPOCH: &str = "operator-journals-v4";

/// The type of [`INSTALLED_IDENTITY_FEED_KEYS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstalledIdentityFeedKeys {
    pub sha512: &'static str,
    pub files: &'static str,
}

/// The keys of a feed channel file (`latest-ARCH.yml`) that carry the build's installed
/// identity, written by the release pipeline (tools/packaged-windows/installed-identity.js).
/// Flat scalars, not a nested mapping, so the strict channel-file parsers before publication
/// (tools/deploy/release-assets.py, tools/deploy/feed-watchdog.js) can allow exactly them.
pub const INSTALLED_IDENTITY_FEED_KEYS: InstalledIdentityFeedKeys = InstalledIdentityFeedKeys {
    sha512: "orreryInstalledSha512",
    files: "orreryInstalledFiles",
};

/// What a predecessor must match for this build to promise it can reopen the state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackState {
    /// The daemon store's format (`STORE_FORMAT_EPOCH`, `storeEpoch` in release-compatibility.json).
    pub store_epoch: String,
    /// {@link APP_STATE_EPOCH}.
    pub app_state_epoch: String,
    /// Electron's major version. Chromium keeps its own profile under the app's user data and
    /// upgrades its formats when a newer major opens it; an older major is not promised to read
    /// them back. So a go-back never crosses an Electron major unless a release lists it.
    pub electron_major: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RollbackContract {
    /// Predecessor states this build promises can reopen what it leaves, when it wrote nothing.
    pub predecessors: Vec<RollbackState>,
}

impl Serialize for RollbackContract {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("predecessors", &self.predecessors)?;
        map.end()
    }
}

impl RollbackContract {
    pub const VERSION: i64 = 1;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledIdentity {
    pub sha512: String,
    pub files: i64,
}

/// `RollbackStateSchema`
pub static ROLLBACK_STATE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2548);
/// `RollbackContractSchema`
pub static ROLLBACK_CONTRACT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2550);
/// `InstalledIdentitySchema`
pub static INSTALLED_IDENTITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2552);
orrery_schema::parsed!(RollbackState, ROLLBACK_STATE_SCHEMA);
orrery_schema::parsed!(RollbackContract, ROLLBACK_CONTRACT_SCHEMA);
orrery_schema::parsed!(InstalledIdentity, INSTALLED_IDENTITY_SCHEMA);
