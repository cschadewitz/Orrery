//! Remote access to a daemon over SSH (#874), from packages/protocol/src/remote-access.ts: what this
//! daemon needs to delegate steps to another one (#883).
//!
//! - **Connection profiles**: the nonsecret description of a remote daemon as typed fields only
//!   (`user@host`, ssh port, key file, one jump host, the daemon's port on the remote loopback). No
//!   free-form ssh options, and no ssh config file is read.
//! - [`SshTunnel`]: one `ssh -F none -W 127.0.0.1:<daemon port>` per connection, so every connection
//!   that carries a credential is its own authenticated ssh channel (behind a jump host, through a
//!   persistent app-owned ssh to it), with each server's host key pinned in an app-owned known-hosts
//!   file and that pin as the only trust source, and distinct refusals for the ways it fails.
//!
//! What only the desktop app uses of that file is not here: the tunnel's loopback address, its
//! uploads and followed commands, a login approved in the browser, and the credential slots.

#[cfg(test)]
mod fake_ssh;
mod hops;
mod login;
mod pins;
mod refusal;
mod server_command;
mod stream;
#[cfg(test)]
mod tests;
mod tunnel;

pub use crate::generated::remote_access::*;
pub use hops::{
    HopCarries, HopSpec, RemoteCommandRefused, TunnelHops, command_args, ephemeral_loopback_port, hop_args,
    ssh_option_path, tunnel_hops,
};
pub use login::login_approval_url;
pub use pins::{PinState, mark_pin_enrolled, pin_state, tunnel_key_identity};
pub use refusal::{TunnelRefusal, TunnelRefusalCode, classify_ssh_failure};
pub use server_command::{RemoteResult, command_not_found, listed_json, with_legacy_server_command};
pub use stream::TunnelStream;
pub use tunnel::{
    Backoff, Connection, RemoteTunnel, ResolveHost, SpawnSsh, SshStdin, SshTunnel, SshTunnelOptions, TunnelState,
};
