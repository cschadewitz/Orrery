//! The distinct ways a tunnel fails. Each has one fixed message: ssh's own stderr can carry user
//! names, paths and banners, so it is classified here and never shown or logged.

use std::fmt;

use orrery_base::OrreryError;
use orrery_js::regexp;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TunnelRefusalCode {
    SshMissing,
    HostKeyChanged,
    HostKeyMissing,
    PinWriteFailed,
    AuthFailed,
    Unreachable,
    ForwardFailed,
    Timeout,
    Closed,
    SshFailed,
    TailnetUnavailable,
    TailnetMoved,
    TailnetOffline,
    ApprovalNeeded,
}

impl TunnelRefusalCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SshMissing => "ssh-missing",
            Self::HostKeyChanged => "host-key-changed",
            Self::HostKeyMissing => "host-key-missing",
            Self::PinWriteFailed => "pin-write-failed",
            Self::AuthFailed => "auth-failed",
            Self::Unreachable => "unreachable",
            Self::ForwardFailed => "forward-failed",
            Self::Timeout => "timeout",
            Self::Closed => "closed",
            Self::SshFailed => "ssh-failed",
            Self::TailnetUnavailable => "tailnet-unavailable",
            Self::TailnetMoved => "tailnet-moved",
            Self::TailnetOffline => "tailnet-offline",
            Self::ApprovalNeeded => "approval-needed",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::SshMissing => {
                "No ssh client was found. Install OpenSSH (on Windows: Settings > Optional features > OpenSSH Client) and try again."
            }
            Self::HostKeyChanged => {
                "The server's SSH host key does not match the key pinned for this profile. If the server was reinstalled or its key rotated on purpose, forget the pinned key and connect again; otherwise do not connect."
            }
            Self::HostKeyMissing => {
                "The SSH host key pinned for this profile is missing, empty or unreadable. Orrery will not trust whatever key the server presents now: if you expect this, forget the pinned key and connect again; otherwise do not connect."
            }
            Self::PinWriteFailed => {
                "Orrery could not record this server's pinned host key on this computer, so it did not use the connection. Check that the app's data folder is writable and has free space, then connect again."
            }
            Self::AuthFailed => {
                "SSH authentication failed. Orrery uses your existing SSH keys and agent without prompting: check that `ssh <destination>` works without a password prompt."
            }
            Self::Unreachable => "The SSH server could not be reached. Check the host name, port and network.",
            Self::ForwardFailed => {
                "SSH connected but could not open the local tunnel port. Another program may be using it; try again."
            }
            Self::Timeout => "The SSH connection did not finish opening in time.",
            Self::Closed => "The tunnel was closed.",
            Self::SshFailed => "ssh exited before the tunnel opened.",
            Self::TailnetUnavailable => {
                "This profile connects through your tailnet, and Tailscale is not running or not signed in on this computer. Start Tailscale and connect again."
            }
            Self::TailnetMoved => {
                "The machine this profile was set up for is no longer on your tailnet, or its name now belongs to a different machine. Orrery will not connect to another machine in its place: pick the machine from your tailnet again."
            }
            Self::TailnetOffline => "The machine this profile connects to is offline on your tailnet.",
            Self::ApprovalNeeded => {
                "This machine's tailnet policy asks you to approve the login in your browser (Tailscale SSH check mode), and nobody can be asked here. Approve one yourself from this computer, as the same account: connect to the machine in the desktop app, or run `tailscale ssh` to it. Then try again. For unattended use, your tailnet policy needs an `accept` rule for this machine."
            }
        }
    }

    /// A failure that a restart cannot fix: it needs the person.
    pub(super) fn permanent(self) -> bool {
        matches!(
            self,
            Self::SshMissing
                | Self::HostKeyChanged
                | Self::HostKeyMissing
                | Self::PinWriteFailed
                | Self::AuthFailed
                | Self::TailnetMoved
        )
    }
}

impl fmt::Display for TunnelRefusalCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a tunnel, a stream of it or a command over it was refused. Its text is the fixed message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TunnelRefusal(pub TunnelRefusalCode);

impl fmt::Display for TunnelRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.message())
    }
}

impl std::error::Error for TunnelRefusal {}

impl From<TunnelRefusalCode> for TunnelRefusal {
    fn from(code: TunnelRefusalCode) -> Self {
        TunnelRefusal(code)
    }
}

impl From<TunnelRefusal> for OrreryError {
    fn from(refusal: TunnelRefusal) -> Self {
        OrreryError::foreign(refusal)
    }
}

/// Classify ssh's stderr into one refusal. Only ssh's own error lines count: `-v` debug lines mention
/// every option and address it tried. Order matters: a changed key also says "verification failed",
/// and a dropped forward logs "Connection refused" for its channel.
pub fn classify_ssh_failure(stderr: &str) -> TunnelRefusalCode {
    let lines: Vec<String> = regexp!(r"\r?\n")
        .split(stderr)
        .into_iter()
        .flatten()
        .filter(|line| !regexp!(r"^debug\d:").test(line) && !regexp!(r"^channel \d+: open failed").test(line))
        .collect();
    let stderr = lines.join("\n");
    if regexp!(
        "REMOTE HOST IDENTIFICATION HAS CHANGED|Host key verification failed|host key for .* has changed",
        "i"
    )
    .test(&stderr)
    {
        return TunnelRefusalCode::HostKeyChanged;
    }
    // Before auth: Windows reports a taken port as "bind [127.0.0.1]:N: Permission denied".
    if regexp!(
        "cannot listen to port|Could not request local forwarding|Address already in use|^bind .*:",
        "im"
    )
    .test(&stderr)
    {
        return TunnelRefusalCode::ForwardFailed;
    }
    if regexp!(
        r"Permission denied \(|Too many authentication failures|no matching host key type|Authentication failed",
        "i"
    )
    .test(&stderr)
    {
        return TunnelRefusalCode::AuthFailed;
    }
    if regexp!(
        "Could not resolve hostname|Name or service not known|No route to host|Connection refused|Connection timed out|Network is unreachable|Operation timed out|Connection closed by|kex_exchange_identification|Connection reset",
        "i"
    )
    .test(&stderr)
    {
        return TunnelRefusalCode::Unreachable;
    }
    TunnelRefusalCode::SshFailed
}
