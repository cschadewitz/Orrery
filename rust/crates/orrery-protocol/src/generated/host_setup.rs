//! Generated from packages/protocol/src/host-setup.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use std::sync::LazyLock;

/// The steps after the confirmation, in order. Picking the machine, the Tailscale SSH login and
/// the confirmation itself are redone on every run: they are reads, and the confirmation is what
/// the journal is checked against.
/// - `install`: the signed server bundle installed, its user service started (#881, #1234).
/// - `join`: this workspace's `remotes\[]` entry, and pool membership, written (#1229, #1237).
/// - `enroll`: enrolled as a delegation worker with the advertised host keys (#1229).
/// - `repo`: a repository pushed to it (#1235).
/// - `agent:\<id>`: an agent installed there (#1236); `signin:\<id>` signed in.
pub static HOST_SETUP_STEP: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^(install|join|enroll|repo|(agent|signin):[a-z0-9-]{1,32})$", ""));

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSetupBinding {
    /// The tailnet's stable node ID.
    pub node: String,
    /// The account the server reported, and the directory it installs in.
    pub account: String,
    pub root: String,
    /// The server's host-key fingerprints (`SHA256:…`), sorted.
    pub fingerprints: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSetupJournal {
    pub binding: HostSetupBinding,
    /// The machine's MagicDNS name when it was confirmed: display only.
    pub name: String,
    /// The `remotes\[].id` it joins this workspace as, once `join` chose it.
    pub remote_id: Option<String>,
    /// Each finished step, when it finished (ISO 8601).
    pub done: IndexMap<String, String>,
}

impl Serialize for HostSetupJournal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("binding", &self.binding)?;
        map.serialize_entry("name", &self.name)?;
        if let Some(value) = &self.remote_id {
            map.serialize_entry("remoteId", value)?;
        }
        map.serialize_entry("done", &self.done)?;
        map.end()
    }
}

impl HostSetupJournal {
    pub const VERSION: i64 = 1;
}

impl HostSetupJournal {
    /// The fields without a default. The others have theirs.
    pub fn new(binding: HostSetupBinding, name: String, done: IndexMap<String, String>) -> Self {
        Self {
            binding,
            name,
            remote_id: None,
            done,
        }
    }
}

/// `HostSetupBindingSchema`
pub static HOST_SETUP_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 1881);
/// `HostSetupJournalSchema`
pub static HOST_SETUP_JOURNAL_SCHEMA: Schema = Schema::at(&super::GRAPH, 1887);
orrery_schema::parsed!(HostSetupBinding, HOST_SETUP_BINDING_SCHEMA);
orrery_schema::parsed!(HostSetupJournal, HOST_SETUP_JOURNAL_SCHEMA);
