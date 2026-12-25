//! The tailnet ingress socket (#1644): where the second, opt-in listener lives that only
//! `tailscale serve` is configured to reach (`tailscale serve --https=443 unix:<socket>`). The same
//! socket, under the name "proxy socket" (#1863), is what a TLS-terminating sidecar reaches when the
//! daemon runs in a container: a Tailscale or Caddy container that shares the socket's directory as a
//! volume and runs as root or as the daemon's own user.
//!
//! Linux only - serve proxies to Unix sockets on Linux and macOS, and daemon hosts are Linux.
//! Everything here fails closed: a directory that is not the daemon user's private directory, or
//! anything at the socket path that is not a dead socket of ours, refuses the ingress rather than being
//! repaired or replaced. The transport rules for requests that arrive on the socket are
//! `TransportGate`'s ingress profile (orrery-auth's transport.rs); `docs/daemon-security.md` has both.
//!
//! Only root and the daemon's own user can connect to a 0600 socket. tailscaled is root. A process
//! running as the daemon's user can connect too, and can forge serve's headers; it can already read the
//! local owner token, so the credential stays the boundary.

use std::time::Duration;

use orrery_auth::transport::security_error;
use orrery_base::{Result, node_path};
use orrery_sys::fs::{FileKind, lstat, unlink};

/// `sun_path` holds 108 bytes on Linux, including the terminating NUL.
const MAX_SOCKET_PATH_BYTES: usize = 107;
/// How long the stale-socket probe waits for an answer before it counts as uncertain.
const PROBE_DEADLINE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Default)]
pub struct IngressSocketChecks<'a> {
    /// The daemon's user id; this process's user when it is not given.
    pub uid: Option<u32>,
    /// The stale-socket probe's deadline; tests shorten it.
    pub probe_deadline: Option<Duration>,
    /// What the listener is called in a refusal: "tailnet ingress" (the default) or "proxy socket".
    pub label: Option<&'a str>,
}

/// Check the socket's directory and clear a stale socket, or fail with `DaemonSecurityError`. Returns
/// the absolute socket path to listen on.
pub async fn prepare_ingress_socket(socket_path: &str, checks: IngressSocketChecks<'_>) -> Result<String> {
    let label = checks.label.unwrap_or("tailnet ingress");
    if !cfg!(target_os = "linux") {
        let message = format!("the {label} listener is available on Linux hosts only");
        return Err(security_error(message));
    }
    if !node_path::is_absolute(socket_path) {
        let message = format!("{label} socket '{socket_path}' is not an absolute path");
        return Err(security_error(message));
    }
    let path = node_path::resolve(&[socket_path]);
    if path.len() > MAX_SOCKET_PATH_BYTES {
        let message = format!("{label} socket '{path}' is longer than a Unix socket path may be");
        return Err(security_error(message));
    }
    let Some(uid) = checks.uid.or_else(orrery_sys::process::getuid) else {
        return Err(security_error("cannot tell which user the daemon runs as"));
    };
    check_private_directory(node_path::dirname(&path), uid, label).await?;
    clear_stale_socket(&path, uid, checks.probe_deadline.unwrap_or(PROBE_DEADLINE), label).await?;
    Ok(path)
}

/// The directory must already exist as a real directory owned by the daemon's user with no group or
/// other access, and no ancestor may let anyone else swap it: each must be owned by that user or root
/// and not group- or world-writable, except a root-owned sticky directory such as `/tmp`, whose entries
/// only their owners can rename.
async fn check_private_directory(dir: &str, uid: u32, label: &str) -> Result<()> {
    let refuse = |message: String| Err(security_error(message));
    let own = lstat(dir).await.ok().filter(orrery_sys::fs::Stat::is_directory);
    let Some(own) = own else {
        return refuse(format!("{label} directory '{dir}' is not an existing directory"));
    };
    if own.uid != uid {
        return refuse(format!("{label} directory '{dir}' is not owned by the daemon's user"));
    }
    if own.mode & 0o077 != 0 {
        return refuse(format!("{label} directory '{dir}' must be private (mode 0700)"));
    }
    let mut child = dir;
    loop {
        let parent = node_path::dirname(child);
        if parent == child {
            return Ok(());
        }
        let stat = lstat(parent).await.ok().filter(orrery_sys::fs::Stat::is_directory);
        let Some(stat) = stat else {
            return refuse(format!(
                "'{parent}' above the {label} directory is not a real directory"
            ));
        };
        if stat.uid != uid && stat.uid != 0 {
            return refuse(format!(
                "'{parent}' above the {label} directory is owned by another user"
            ));
        }
        let shared_writable = stat.mode & 0o022 != 0;
        let root_sticky = stat.uid == 0 && stat.mode & 0o1000 != 0;
        if shared_writable && !root_sticky {
            return refuse(format!(
                "'{parent}' above the {label} directory is writable by other users"
            ));
        }
        child = parent;
    }
}

/// Remove what a previous daemon left at the socket path, and only that: a socket owned by the daemon's
/// user that refused a connection within the deadline, and is still the same file (device and inode)
/// when it is removed. A live socket, a probe that did not answer in time or failed another way, a
/// symlink, a file, a directory, another user's socket, or an entry that changed while it was probed
/// refuses the ingress instead. The directory is private to the daemon's user, so only that user or root
/// could swap the entry between the last check and the unlink.
async fn clear_stale_socket(path: &str, uid: u32, deadline: Duration, label: &str) -> Result<()> {
    let refuse = |message: String| Err(security_error(message));
    let found = match lstat(path).await {
        Ok(found) => found,
        Err(error) if error.is("ENOENT") => return Ok(()),
        Err(error) => {
            return refuse(format!("cannot inspect {label} socket '{path}': {}", error.code));
        }
    };
    if found.kind() != FileKind::Socket {
        return refuse(format!("'{path}' exists and is not a socket; refusing to replace it"));
    }
    if found.uid != uid {
        return refuse(format!(
            "socket '{path}' belongs to another user; refusing to replace it"
        ));
    }
    match probe(path, deadline).await {
        Some(false) => {}
        Some(true) => return refuse(format!("socket '{path}' is in use by another process")),
        None => return refuse(format!("cannot tell whether socket '{path}' is still in use")),
    }
    let same = lstat(path).await.is_ok_and(|again| {
        again.kind() == FileKind::Socket && again.uid == uid && again.dev == found.dev && again.ino == found.ino
    });
    if !same {
        return refuse(format!(
            "socket '{path}' changed while it was checked; refusing to replace it"
        ));
    }
    unlink(path).await?;
    Ok(())
}

/// Whether something answers at a socket, or `None` when that cannot be told.
#[cfg(unix)]
async fn probe(path: &str, deadline: Duration) -> Option<bool> {
    let connecting = tokio::net::UnixStream::connect(path);
    match tokio::time::timeout(deadline, connecting).await {
        Ok(Ok(_)) => Some(true),
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::ConnectionRefused => Some(false),
        Ok(Err(_)) | Err(_) => None,
    }
}

#[cfg(not(unix))]
async fn probe(_path: &str, _deadline: Duration) -> Option<bool> {
    None
}
