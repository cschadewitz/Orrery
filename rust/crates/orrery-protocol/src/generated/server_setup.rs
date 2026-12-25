//! Generated from packages/protocol/src/server-setup.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

/// The two files, as shipped: `server-setup/` in a packaged app, `tools/deploy/` in a checkout.
pub const SETUP_SCRIPT: &str = "orrery-server-setup.py";

pub const SETUP_ADAPTER: &str = "orrery-release.py";

/// The Windows setup (#1238), shipped beside them.
pub const WINDOWS_SETUP_SCRIPT: &str = "orrery-server-setup.ps1";

/// The Windows OpenSSH Server bootstrap (#1238), run by the person on the Windows machine.
pub const WINDOWS_SSH_SCRIPT: &str = "orrery-windows-ssh.ps1";

/// The prefix of each line the setup reports on.
pub const SETUP_LINE: &str = "orrery-setup: ";

/// A server set up before the rename to Orrery (0.8) keeps its own names: its launcher, and the
/// lines a setup of that release reports on.
pub const LEGACY_SETUP_LINE: &str = "orca-setup: ";

pub const LEGACY_LAUNCHER: &str = "orca";

/// Setup downloads and verifies a bundle and runs its checks: minutes, not seconds.
pub const SETUP_TIMEOUT_MS: i64 = 1_800_000;

/// The Windows setup's own download deadlines alone come to 51 minutes (the release record, the
/// manifest and the signature at 2 each, the archive at 30, cosign at 15), before it unpacks,
/// verifies and starts anything: its session gets longer than that, so a slow but valid install
/// still reports how it ended (tools/test/windows-server-setup.test.js checks the sum).
pub const WINDOWS_SETUP_TIMEOUT_MS: i64 = 4_500_000;

/// Windows PowerShell 5.1, every Windows host's own, reading commands from standard input. Fixed
/// words: cmd.exe (Windows OpenSSH's shell) passes them on as they are.
pub const WINDOWS_COMMAND: &[&str] = &[
    "powershell",
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-Command",
    "-",
];

/// A restart stops the daemon (20 s at most), starts it and waits up to a minute for its health.
pub const RESTART_TIMEOUT_MS: i64 = 180_000;

/// Inspection reads the server and the release directory: a minute or two at most.
pub const INSPECT_TIMEOUT_MS: i64 = 120_000;

pub const SETUP_RESULTS: &[&str] = &["ok", "changed", "repaired", "warning", "refused", "failed"];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Restarted {
    pub root: String,
    pub version: String,
}

impl Serialize for Restarted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("restarted", &true)?;
        map.serialize_entry("root", &self.root)?;
        map.serialize_entry("version", &self.version)?;
        map.end()
    }
}

impl Restarted {
    pub const RESTARTED: bool = true;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupStep {
    pub step: String,
    pub result: SetupStepResult,
    pub detail: String,
}

impl SetupStep {
    /// The fields without a default. The others have theirs.
    pub fn new(step: String, result: SetupStepResult) -> Self {
        Self {
            step,
            result,
            detail: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Done {
    pub root: String,
    pub command: String,
    pub account: String,
    pub version: String,
    pub port: i64,
    /// Windows: when its scheduled task starts the daemon (absent from the Linux setup: boot).
    pub start: Option<DoneStart>,
}

impl Serialize for Done {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("done", &true)?;
        map.serialize_entry("root", &self.root)?;
        map.serialize_entry("command", &self.command)?;
        map.serialize_entry("account", &self.account)?;
        map.serialize_entry("version", &self.version)?;
        map.serialize_entry("port", &self.port)?;
        if let Some(value) = &self.start {
            map.serialize_entry("start", value)?;
        }
        map.end()
    }
}

impl Done {
    pub const DONE: bool = true;
}

impl Done {
    /// The fields without a default. The others have theirs.
    pub fn new(root: String, command: String, account: String, version: String, port: i64) -> Self {
        Self {
            root,
            command,
            account,
            version,
            port,
            start: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum SetupStepResult {
        Ok = "ok",
        Changed = "changed",
        Repaired = "repaired",
        Warning = "warning",
        Refused = "refused",
        Failed = "failed",
    }
}

orrery_schema::string_enum! {
    /// Windows: when its scheduled task starts the daemon (absent from the Linux setup: boot).
    pub enum DoneStart {
        Boot = "boot",
        Logon = "logon",
    }
}

/// `RestartedSchema`
pub static RESTARTED_SCHEMA: Schema = Schema::at(&super::GRAPH, 2511);
/// `StepSchema`
pub static STEP_SCHEMA: Schema = Schema::at(&super::GRAPH, 2515);
/// `DoneSchema`
pub static DONE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2519);
orrery_schema::parsed!(Restarted, RESTARTED_SCHEMA);
orrery_schema::parsed!(SetupStep, STEP_SCHEMA);
orrery_schema::parsed!(Done, DONE_SCHEMA);
