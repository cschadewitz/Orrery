//! The ssh processes of a tunnel, as their full argument lists.

use std::fmt;
use std::net::TcpListener;

use orrery_base::{OrreryError, Result};
use orrery_js::regexp;

use super::pins::pinned;
use crate::generated::remote_access::ConnectionProfile;

/// What one ssh carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HopCarries {
    /// A persistent `-L` forward, `127.0.0.1:<local>:<host>:<port>` (the jump host).
    Forward(String),
    /// One connection's `-W <host>:<port>`, on its standard input and output (the daemon).
    Connection(String),
}

/// One ssh process: who to reach, which pin and alias to check it against, what to carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HopSpec {
    /// `[user@]host` to hand ssh. For the hop behind a jump host, `[user@]127.0.0.1`.
    pub target: String,
    pub port: Option<i64>,
    pub identity_file: Option<String>,
    pub known_hosts_file: String,
    /// The name the pin is recorded under, independent of the address ssh dials.
    pub host_key_alias: String,
    pub carries: HopCarries,
}

/// A profile's ssh processes: the optional persistent jump, and the per-connection daemon hop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelHops {
    pub jump: Option<HopSpec>,
    pub daemon: HopSpec,
}

/// Escape a path for an ssh `-o` value: `%` tokens, whitespace-split lists, Windows separators.
pub fn ssh_option_path(path: &str) -> Result<String> {
    if path.contains(['"', '\r', '\n']) {
        return Err(OrreryError::plain("Unsupported character in an ssh option path"));
    }
    Ok(format!("\"{}\"", path.replace('\\', "/").replace('%', "%%")))
}

/// Refused before ssh starts: a remote command word could be read by a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCommandRefused(&'static str);

impl fmt::Display for RemoteCommandRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for RemoteCommandRefused {}

impl From<RemoteCommandRefused> for OrreryError {
    fn from(refused: RemoteCommandRefused) -> Self {
        OrreryError::foreign(refused)
    }
}

/// Refuse a command with a word a shell could read as anything but itself. OpenSSH joins the words
/// with spaces into one command text for the remote shell, so each is restricted to characters that
/// mean the same literal text to sh, cmd and PowerShell alike: no quoting, escaping or expansion
/// applies, and nothing can be injected. No backslash (an escape to sh): Windows paths use `/`.
fn assert_remote_command(command: &[String]) -> std::result::Result<(), RemoteCommandRefused> {
    if command.is_empty() {
        return Err(RemoteCommandRefused("No remote command"));
    }
    for word in command {
        if !regexp!(r"^[A-Za-z0-9._:/-]{1,1024}$").test(word) {
            return Err(RemoteCommandRefused("A remote command word has unsupported characters"));
        }
    }
    Ok(())
}

/// The arguments for running `command` on the hop's server instead of forwarding (see [`hop_args`]).
pub fn command_args(hop: &HopSpec, command: &[String]) -> Result<Vec<String>> {
    assert_remote_command(command)?;
    let mut args = args(hop, None)?;
    args.extend(command.iter().cloned());
    Ok(args)
}

/// The full arguments for one hop. Nothing from an ssh config file applies (`-F none`: not the
/// user's, not the system's), so `Host *` blocks, `Include`, `Match exec`, `ProxyCommand`,
/// `LocalCommand`, extra forwards and other trust sources cannot change the tunnel. Every option that
/// matters is set here, and the pin file is both the user and the global known-hosts source, so the
/// pin is the only host trust.
pub fn hop_args(hop: &HopSpec) -> Result<Vec<String>> {
    args(hop, Some(&hop.carries))
}

fn args(hop: &HopSpec, carries: Option<&HopCarries>) -> Result<Vec<String>> {
    let pins = ssh_option_path(&hop.known_hosts_file)?;
    let identity_file = hop.identity_file.as_ref().filter(|file| !file.is_empty());
    let checking = if pinned(&hop.known_hosts_file) {
        "yes"
    } else {
        "accept-new"
    };
    let mut args = vec!["-F".to_owned(), "none".to_owned()];
    if matches!(carries, Some(HopCarries::Forward(_))) {
        args.push("-N".to_owned());
    }
    args.push("-T".to_owned());
    // `-v` is what tells Orrery that the server is authenticated and the forward bound ("Entering
    // interactive session"). Its output is parsed, never shown or logged.
    args.push("-v".to_owned());
    let mut option = |option: &str| args.extend(["-o".to_owned(), option.to_owned()]);
    option("BatchMode=yes");
    option("ExitOnForwardFailure=yes");
    option(&format!("StrictHostKeyChecking={checking}"));
    option(&format!("UserKnownHostsFile={pins}"));
    option(&format!("GlobalKnownHostsFile={pins}"));
    option(&format!("HostKeyAlias={}", hop.host_key_alias));
    option("CheckHostIP=no");
    option("UpdateHostKeys=no");
    option("VerifyHostKeyDNS=no");
    option("CanonicalizeHostname=no");
    option("ProxyCommand=none");
    option("ProxyJump=none");
    option("ControlMaster=no");
    option("ControlPath=none");
    option("ForwardAgent=no");
    option("ForwardX11=no");
    option("PermitLocalCommand=no");
    option("ClearAllForwardings=no");
    option("Tunnel=no");
    option("AddKeysToAgent=no");
    option("ConnectTimeout=15");
    option("ServerAliveInterval=15");
    option("ServerAliveCountMax=3");
    if identity_file.is_some() {
        option("IdentitiesOnly=yes");
    }
    if let Some(file) = identity_file {
        // `-i` goes through ssh's `%` token expansion; the path is absolute, so no `~`.
        args.extend(["-i".to_owned(), file.replace('%', "%%")]);
    }
    if let Some(port) = hop.port {
        args.extend(["-p".to_owned(), port.to_string()]);
    }
    match carries {
        Some(HopCarries::Connection(to)) => args.extend(["-W".to_owned(), to.clone()]),
        Some(HopCarries::Forward(forward)) => args.extend(["-L".to_owned(), forward.clone()]),
        None => {}
    }
    args.extend(["--".to_owned(), hop.target.clone()]);
    Ok(args)
}

pub(super) fn host_of(destination: &str) -> &str {
    destination.rsplit_once('@').map_or(destination, |(_, host)| host)
}

pub(super) fn user_of(destination: &str) -> Option<&str> {
    destination.rsplit_once('@').map(|(user, _)| user)
}

/// `[user@]host`: no option-looking leading dash, no whitespace, nothing a shell would read.
pub(super) fn is_destination(text: &str) -> bool {
    regexp!(r"^(?:[A-Za-z0-9._][A-Za-z0-9._-]{0,63}@)?(?:[A-Za-z0-9][A-Za-z0-9._-]{0,252}|\[[0-9A-Fa-f:.]+\])$")
        .test(text)
}

/// The ssh processes for a profile. The daemon hop is one `ssh -W 127.0.0.1:<daemon port>` per
/// connection. Behind a jump host, a persistent ssh to the jump host forwards the private loopback
/// port `jump_port` to the server's sshd, and each daemon hop reaches the server through that port;
/// each server has its own pinned key.
pub fn tunnel_hops(profile: &ConnectionProfile, known_hosts_file: &str, jump_port: u16) -> TunnelHops {
    let daemon = HopSpec {
        target: profile.destination.clone(),
        port: profile.ssh_port,
        identity_file: profile.identity_file.clone(),
        known_hosts_file: known_hosts_file.to_owned(),
        host_key_alias: format!("orca-{}", profile.id), // rename-keep: the alias existing known_hosts entries are pinned under
        carries: HopCarries::Connection(format!("127.0.0.1:{}", profile.remote_port)),
    };
    let Some(jump) = &profile.jump else {
        return TunnelHops { jump: None, daemon };
    };
    TunnelHops {
        jump: Some(HopSpec {
            target: jump.destination.clone(),
            port: jump.ssh_port,
            identity_file: jump.identity_file.clone(),
            known_hosts_file: format!("{known_hosts_file}.jump"),
            host_key_alias: format!("orca-{}-jump", profile.id), // rename-keep: the alias existing known_hosts entries are pinned under
            carries: HopCarries::Forward(format!(
                "127.0.0.1:{jump_port}:{}:{}",
                host_of(&profile.destination),
                profile.ssh_port.unwrap_or(22)
            )),
        }),
        daemon: HopSpec {
            target: match user_of(&profile.destination) {
                Some(user) if !user.is_empty() => format!("{user}@127.0.0.1"),
                _ => "127.0.0.1".to_owned(),
            },
            port: Some(i64::from(jump_port)),
            ..daemon
        },
    }
}

/// A port of this machine's loopback that nothing listens on now.
pub fn ephemeral_loopback_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}
