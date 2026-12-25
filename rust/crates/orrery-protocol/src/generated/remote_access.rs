//! Generated from packages/protocol/src/remote-access.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

/// The daemon's default port (`orrery serve`).
pub const DEFAULT_REMOTE_DAEMON_PORT: i64 = 6_722;

/// The server command the app gives a profile it creates without one (#1207): the CLI desktop
/// installs put on PATH, which the CLI package also installs. Saved explicitly, so the profile
/// means the same thing to every version that reads it, an older one included.
pub const DEFAULT_SERVER_COMMAND: &str = "orrery";

/// What an omitted server command has always meant, and still means wherever one is omitted: a
/// profile or credential saved before 0.8.1, or a workspace config's `remotes\[]` entry. Those
/// were set up against a server whose CLI answers to `orca`, and that server need not have been rename-keep: the legacy command
/// upgraded with the desktop. Nothing ever falls back from one name to the other: on Ubuntu
/// Desktop, `orca` is the GNOME screen reader (/usr/bin/orca). rename-keep: the screen reader
pub const LEGACY_SERVER_COMMAND: &str = "orca";

/// Tailscale's coordination server, where its SSH check mode sends the person to approve.
pub const TAILSCALE_LOGIN_ORIGINS: &[&str] = &["https://login.tailscale.com"];

/// The name {@link DEFAULT_SERVER_COMMAND} had before the rename to Orrery: a profile the app
/// creates now names the new CLI, and a server installed before the rename has only this one.
/// Never the bare {@link LEGACY_SERVER_COMMAND}: nothing falls back to that.
pub const RENAMED_SERVER_COMMAND: &str = "orca-cli";

/// A profile picked from the user's own tailnet (#1226): the peer's stable node ID, which is what
/// the person picked and what the tunnel dials (its current address, looked up at connect time),
/// and the MagicDNS name it had then, kept to explain a refusal. Only written while the experimental
/// `tailnet-hosts` flag is on (`@orrery/protocol/tailnet`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TailnetBinding {
    pub node: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    /// One jump host. The tunnel to it is Orrery's own, with its own pinned host key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jump: Option<ConnectionProfileJump>,
    /// The daemon's port on the remote loopback.
    pub remote_port: i64,
    /// The server's Orrery CLI, which issues and renews this profile's credential (#875): a
    /// command on the server's PATH or an absolute path, such as a managed install's wrapper.
    /// A profile the app creates gets {@link DEFAULT_SERVER_COMMAND} (`orrery`) when none is
    /// entered; an omitted one, saved before 0.8.1, means {@link LEGACY_SERVER_COMMAND} (`orrery`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_command: Option<String>,
    /// The daemon's workspace config on the server, passed as `--config`. Absent: the CLI's own default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_config: Option<String>,
    /// Observe only: the profile's credential is issued with the read-only `viewer` preset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
    /// Sign in as the owner (#1740): the credential is issued with the `owner` preset, which the
    /// Agents and Settings surfaces need. Only by the person's explicit choice, for their own
    /// server; absent, an ordinary profile is a bounded `client`. Never with `readOnly`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<bool>,
    /// Bound to a node on the user's tailnet (#1226): ssh dials that node's current Tailscale
    /// address instead of the destination's host, and a node that is gone fails closed. Never
    /// with a jump host. Absent on every profile saved without the `tailnet-hosts` flag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailnet: Option<TailnetBinding>,
}

impl ConnectionProfile {
    /// The fields without a default. The others have theirs.
    pub fn new(id: String, name: String, destination: String) -> Self {
        Self {
            id,
            name,
            destination,
            ssh_port: None,
            identity_file: None,
            jump: None,
            remote_port: 6722,
            server_command: None,
            server_config: None,
            read_only: None,
            owner: None,
            tailnet: None,
        }
    }
}

/// One jump host. The tunnel to it is Orrery's own, with its own pinned host key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfileJump {
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_port: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
}

impl ConnectionProfileJump {
    /// The fields without a default. The others have theirs.
    pub fn new(destination: String) -> Self {
        Self {
            destination,
            ssh_port: None,
            identity_file: None,
        }
    }
}

/// `Port`
pub static PORT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2521);
/// `TailnetBindingSchema`
pub static TAILNET_BINDING_SCHEMA: Schema = Schema::at(&super::GRAPH, 2523);
/// `ConnectionProfileSchema`
pub static CONNECTION_PROFILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2537);
orrery_schema::parsed!(TailnetBinding, TAILNET_BINDING_SCHEMA);
orrery_schema::parsed!(ConnectionProfile, CONNECTION_PROFILE_SCHEMA);
