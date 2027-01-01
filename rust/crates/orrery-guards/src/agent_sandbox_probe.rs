//! The agent namespace preflight (#1862): can this process make the user, pid and mount
//! namespaces that agents' own sandboxes start from? Codex's closed executor runs through the
//! system's bubblewrap in its own user, pid and mount namespaces, and the Claude route's native
//! sandbox uses bubblewrap on Linux too. A default Docker container usually forbids creating a user
//! namespace (its seccomp profile and capability set), Docker's AppArmor profile denies the mounts
//! inside one, and some hosts restrict them (Ubuntu 24.04's
//! `kernel.apparmor_restrict_unprivileged_userns`), so the daemon asks once at start and says which
//! it is.
//!
//! What it runs, and so all a pass shows:
//! - the root-owned system bubblewrap: a new user, pid and mount namespace with `/` bound
//!   read-only, a fresh `/proc` and a minimal `/dev`, running `/bin/true`;
//! - else the system `unshare`: a new user, pid and mount namespace (private propagation),
//!   running `/bin/true`, with no read-only view of anything.
//!
//! `tools/codex-exec-host-probe.mjs` asks a similar first question with its own arguments (it
//! runs `cat /proc/self/attr/current`). Neither is either agent's complete sandbox profile (its
//! binds, network rules and seccomp filter). Nothing is written and no agent is started.
//!
//! Both answers are advisory, for the log only: each route still checks its own sandbox when it
//! starts a session and refuses when it cannot make one. Host settings are read only to explain a
//! failure, never to skip the attempt.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::LocalBoxFuture;
use orrery_base::child_process::Signal;
use orrery_js::regexp;
use orrery_js::string::{len, slice, trim};
use orrery_sys::os::PLATFORM;
use orrery_sys::spawn::{ChildStream, SpawnOptions, spawn};
use tokio::io::AsyncReadExt as _;

use crate::codex_exec_isolation::{system_bubblewrap, system_unshare};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentSandboxVia {
    Bubblewrap,
    Unshare,
}

impl AgentSandboxVia {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bubblewrap => "bubblewrap",
            Self::Unshare => "unshare",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentSandboxStatus {
    Available { via: AgentSandboxVia },
    Unavailable { reason: String },
}

/// How a program ran: its exit code (or a signal as `None`) and the start of its error output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeRun {
    pub code: Option<i32>,
    pub stderr: String,
}

/// Reads a `/proc` value; `None` when it cannot be read.
pub type ReadSysctl = Rc<dyn Fn(&str) -> Option<String>>;
/// Runs a program with these arguments.
pub type RunProbe = Rc<dyn Fn(&str, &[&str]) -> LocalBoxFuture<'static, ProbeRun>>;

#[derive(Clone, Default)]
pub struct AgentSandboxProbeOptions {
    /// By Node's names; this machine's by default.
    pub platform: Option<String>,
    /// The system bubblewrap and unshare; by default [`system_bubblewrap`] and [`system_unshare`].
    /// `Some(None)` when there is none.
    pub bubblewrap: Option<Option<String>>,
    pub unshare: Option<Option<String>>,
    /// Reads a `/proc` value (a sysctl, or this process's AppArmor label).
    pub read_sysctl: Option<ReadSysctl>,
    /// Runs a program; the default starts it with no input and a deadline.
    pub run: Option<RunProbe>,
    /// The deadline of one run. Default 5 s.
    pub timeout: Option<Duration>,
}

/// In Docker, what a refusal asks of the container: requirements, not a particular file.
const SECCOMP_HINT: &str = "creating a user namespace was refused; in Docker, the container's seccomp profile must allow it (Docker's default profile does not)";
const APPARMOR_HINT: &str =
    "on a Docker host with AppArmor, the container needs an AppArmor profile that allows these mounts";
const PROC_HINT: &str =
    "a fresh /proc could not be mounted in the new namespace; in Docker, the container's masked /proc paths prevent it";

const BUBBLEWRAP_ARGS: [&str; 10] = [
    "--unshare-user",
    "--unshare-pid",
    "--ro-bind",
    "/",
    "/",
    "--proc",
    "/proc",
    "--dev",
    "/dev",
    "/bin/true",
];
const UNSHARE_ARGS: [&str; 9] = [
    "--user",
    "--map-current-user",
    "--pid",
    "--fork",
    "--mount",
    "--propagation",
    "private",
    "--",
    "/bin/true",
];

fn read_proc(path: &str) -> Option<String> {
    let text = orrery_sys::fs::sync::read_text(path).ok()?;
    Some(trim(&text).to_owned())
}

async fn spawn_run(program: String, args: Vec<String>, timeout: Duration) -> ProbeRun {
    let options = SpawnOptions {
        env: Some(vec![("PATH".into(), "/usr/bin:/bin".into())]),
        stdin: ChildStream::Ignore,
        stdout: ChildStream::Ignore,
        stderr: ChildStream::Pipe,
        ..SpawnOptions::default()
    };
    let child = match spawn(program, args, options) {
        Ok(child) => child,
        Err(error) => {
            return ProbeRun {
                code: None,
                stderr: error.code.to_owned(),
            };
        }
    };
    let (handle, stderr) = (child.handle, child.stderr);
    let read = async {
        let mut said = String::new();
        if let Some(mut stderr) = stderr {
            let mut chunk = vec![0; 4096];
            while let Ok(length @ 1..) = stderr.read(&mut chunk).await {
                if len(&said) < 400 {
                    said.push_str(&String::from_utf8_lossy(chunk.get(..length).unwrap_or_default()));
                }
            }
        }
        said
    };
    let closed = async { tokio::join!(handle.exited(), read) };
    match tokio::time::timeout(timeout, closed).await {
        Ok((exit, said)) => ProbeRun {
            code: exit.code,
            stderr: slice(trim(&said), 0, Some(300)),
        },
        Err(_) => {
            if let Some(number) = Signal::KILL.number() {
                handle.kill(number);
            }
            ProbeRun {
                code: None,
                stderr: "timed out".to_owned(),
            }
        }
    }
}

/// A host setting that forbids unprivileged user namespaces, when one does: it explains a refusal.
fn host_setting_reason(read: &dyn Fn(&str) -> Option<String>) -> Option<&'static str> {
    if read("/proc/sys/user/max_user_namespaces").as_deref() == Some("0") {
        return Some("user.max_user_namespaces is 0 on this host");
    }
    if read("/proc/sys/kernel/unprivileged_userns_clone").as_deref() == Some("0") {
        return Some("kernel.unprivileged_userns_clone is 0 on this host");
    }
    None
}

/// Probe once; never fails.
pub async fn probe_agent_sandbox(options: AgentSandboxProbeOptions) -> AgentSandboxStatus {
    let no = |reason: String| AgentSandboxStatus::Unavailable { reason };
    if options.platform.as_deref().unwrap_or(PLATFORM) != "linux" {
        return no("namespaces are checked on Linux only".to_owned());
    }
    let read = options.read_sysctl.unwrap_or_else(|| Rc::new(read_proc));
    let timeout = options.timeout.unwrap_or(Duration::from_secs(5));
    let run = options.run.unwrap_or_else(|| {
        Rc::new(move |program, args| {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect();
            Box::pin(spawn_run(program.to_owned(), args, timeout))
        })
    });
    let bubblewrap = options.bubblewrap.unwrap_or_else(system_bubblewrap);
    let unshare = options.unshare.unwrap_or_else(system_unshare);
    let (program, via, args) = match (bubblewrap, unshare) {
        (Some(bubblewrap), _) => (bubblewrap, AgentSandboxVia::Bubblewrap, BUBBLEWRAP_ARGS.as_slice()),
        (None, Some(unshare)) => (unshare, AgentSandboxVia::Unshare, UNSHARE_ARGS.as_slice()),
        (None, None) => return no("no root-owned bwrap or unshare in /usr/bin or /bin".to_owned()),
    };

    // Always attempted: a host setting such as kernel.unprivileged_userns_clone=0 binds only
    // unprivileged callers, so it can only explain a failure, not predict one.
    let attempt = run(&program, args).await;
    if attempt.code == Some(0) {
        return AgentSandboxStatus::Available { via };
    }
    no(why_not(&program, &attempt.stderr, &*read))
}

/// Why the attempt failed, from what the program said and what the host says of itself.
fn why_not(program: &str, stderr: &str, read: &dyn Fn(&str) -> Option<String>) -> String {
    let said = regexp!(r"\s+", "g").replace(stderr, " ");
    let detail = if said.is_empty() {
        String::new()
    } else {
        format!(" ({said})")
    };
    // This process's AppArmor confinement: Docker's `docker-default (enforce)`, or `unconfined`.
    let label = read("/proc/self/attr/apparmor/current").or_else(|| read("/proc/self/attr/current"));
    let label = label.map(|label| trim(&label.replace('\0', "")).to_owned());
    let confined = label.filter(|label| !label.is_empty() && !label.starts_with("unconfined"));
    let denied = regexp!("permission denied", "i").test(&said);
    let host = host_setting_reason(read);
    let apparmor_restricts = || {
        let restricted = read("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").as_deref() == Some("1");
        (restricted && confined.is_none() && denied).then(|| {
            format!(
                "kernel.apparmor_restrict_unprivileged_userns is 1 on this host and no AppArmor profile allows \
                 {program} user namespaces{detail}"
            )
        })
    };

    // ENOSPC from clone/unshare: the user namespace count limit, not a policy refusal.
    if regexp!("no space left on device", "i").test(&said) {
        return format!("the user namespace limit was reached (user.max_user_namespaces or this user's count){detail}");
    }
    // Bubblewrap's and unshare's own words for "the kernel refused to make the namespace".
    let refused = regexp!(
        r"no permissions to create (a )?new namespace|creating new namespace failed|setting up uid map|unshare failed|cannot open \/proc\/self\/uid_map",
        "i"
    );
    if refused.test(&said) {
        if let Some(host) = host {
            return format!("{host}{detail}");
        }
        return apparmor_restricts().unwrap_or_else(|| format!("{SECCOMP_HINT}{detail}"));
    }
    // A namespace was made, then a mount in it was refused: an AppArmor profile such as Docker's
    // docker-default, which denies mount.
    if let Some(label) = &confined
        && denied
        && regexp!("mount|slave|pivot_root|remount", "i").test(&said)
    {
        return format!("AppArmor profile {label} denies the mounts agents' sandboxes need; {APPARMOR_HINT}{detail}");
    }
    // EPERM mounting the fresh /proc: Docker's masked and read-only /proc paths (they make it not fully
    // visible), even where user namespaces themselves are allowed.
    if regexp!("can't mount proc|mount proc on", "i").test(&said) {
        return format!("{PROC_HINT}{detail}");
    }
    if let Some(restricted) = apparmor_restricts() {
        return restricted;
    }
    match host {
        Some(host) => format!("{host}{detail}"),
        None if said.is_empty() => format!("{program} failed"),
        None => format!("{program}: {said}"),
    }
}

/// The log line's subject: a preflight of namespaces, not a claim about either agent's sandbox.
pub const NAMESPACE_PREFLIGHT: &str = "agent namespace preflight";

/// The log line, advisory either way: `agent namespace preflight: passed via bubblewrap (advisory; ...)`
/// or `agent namespace preflight: failed (<reason>) (advisory; ...)`.
pub fn namespace_preflight_line(status: &AgentSandboxStatus) -> String {
    match status {
        AgentSandboxStatus::Available { via } => format!(
            "{NAMESPACE_PREFLIGHT}: passed via {} (advisory: a user, pid and mount namespace can be made here; each \
             agent route still checks its own sandbox when a session starts)",
            via.as_str()
        ),
        AgentSandboxStatus::Unavailable { reason } => format!(
            "{NAMESPACE_PREFLIGHT}: failed ({reason}) (advisory: agent routes that need a sandbox still refuse when \
             they cannot make one)"
        ),
    }
}
