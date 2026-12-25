//! The one `claude` process a Claude Agent SDK session owns (#1120): started when the SDK asks for
//! it, in its own process group, with its exit observed. A session starts one itself, or takes
//! over the one a prewarmed spare started (#1143, `prewarm`); either way exactly one process is
//! started, and only the executable Orrery's preflight checked.
//!
//! Its own group is so that a stop that needs it can reach everything Claude started: a revoked
//! host grant, a stuck or failed session, a spare no session took. A normal close stops Claude
//! Code itself and leaves what it started (#1951), so `kill` signals that one process and
//! `kill_group` the whole group.
//!
//! Windows has no process groups and no signals (#1803). Every stop, `kill_group` included, ends
//! Claude Code's own process at once; what it started can keep running. A feature that needs all of
//! it gone is refused on Windows (`host_grants`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Stdio;
use std::rc::Rc;

use futures_util::future::{FutureExt, LocalBoxFuture, Shared};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};

use crate::shim::{OrreryError, OrreryErrorCode};

/// What the SDK asks to be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnOptions {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Int,
    Term,
    Kill,
}

impl Signal {
    pub fn named(name: &str) -> Self {
        match name {
            "SIGKILL" => Self::Kill,
            "SIGINT" => Self::Int,
            _ => Self::Term,
        }
    }
}

/// How a process ended, as Node reports it: a code, or the name of the signal that ended it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<String>,
}

/// A process that was started: its pipes, its exit, and how to signal it alone.
pub struct Started {
    pub pid: Option<u32>,
    pub stdin: Box<dyn AsyncWrite + Unpin>,
    pub stdout: Box<dyn AsyncRead + Unpin>,
    /// Settles once the process has been reaped.
    pub exit: LocalBoxFuture<'static, Exit>,
    /// Never called once `exit` has settled.
    pub kill: Rc<dyn Fn(Signal)>,
}

/// Why nothing was started: the system's error code (`ENOENT`, …), never a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotStarted(pub String);

/// Starts Claude Code: on this machine, or through ssh on another one (#1130).
pub type Launch = Rc<dyn Fn(SpawnOptions) -> Result<Started, NotStarted>>;

pub struct OwnedClaudeProcess {
    agent_id: String,
    executable: String,
    cwd: Option<PathBuf>,
    remote: Option<Launch>,
    on_sdk_abort: Option<Box<dyn Fn()>>,
    child: RefCell<Option<RunningChild>>,
    spawned: Cell<bool>,
    exit_observed: Rc<Cell<bool>>,
    exited: tokio::sync::watch::Sender<bool>,
}

struct RunningChild {
    pid: Option<u32>,
    kill: Rc<dyn Fn(Signal)>,
}

/// The half of a started process the adapter's relay takes.
pub struct ClaudePipes {
    pub stdin: Box<dyn AsyncWrite + Unpin>,
    pub stdout: Box<dyn AsyncRead + Unpin>,
    pub exit: Shared<LocalBoxFuture<'static, Exit>>,
}

pub struct OwnedClaudeProcessOptions {
    pub agent_id: String,
    /// The executable the preflight checked: the only program the SDK may start.
    pub executable: String,
    /// Where it runs when the SDK names no directory.
    pub cwd: Option<PathBuf>,
    /// Claude Code on another machine (#1130): started there instead of as Orrery's own child.
    pub remote: Option<Launch>,
    /// Called when the SDK's own signal fires (after its stdin-EOF grace), beside the kill.
    pub on_sdk_abort: Option<Box<dyn Fn()>>,
}

impl OwnedClaudeProcess {
    pub fn new(o: OwnedClaudeProcessOptions) -> Rc<Self> {
        Rc::new(Self {
            agent_id: o.agent_id,
            executable: o.executable,
            cwd: o.cwd,
            remote: o.remote,
            on_sdk_abort: o.on_sdk_abort,
            child: RefCell::new(None),
            spawned: Cell::new(false),
            exit_observed: Rc::new(Cell::new(false)),
            exited: tokio::sync::watch::Sender::new(false),
        })
    }

    /// Starts Claude Code for the SDK; refuses a second start or another program.
    pub fn spawn(&self, s: SpawnOptions) -> Result<ClaudePipes, SpawnRefused> {
        if self.spawned.get() {
            return Err(SpawnRefused::Refused(OrreryError::new(
                OrreryErrorCode::AgentProtocol,
                "the Claude Agent SDK asked to start a second claude for one session",
            )));
        }
        if s.command != self.executable {
            return Err(SpawnRefused::Refused(
                OrreryError::new(
                    OrreryErrorCode::AgentProtocol,
                    "the Claude Agent SDK asked to start a program other than the checked claude",
                )
                .with_details(json!({ "executable": self.executable })),
            ));
        }
        self.spawned.set(true);
        let s = SpawnOptions { cwd: s.cwd.or_else(|| self.cwd.clone()), ..s };
        let started = match &self.remote {
            Some(launch) => launch(s),
            None => spawn_local_claude(s, &self.agent_id),
        };
        let started = started.map_err(|e| {
            // A spawn that failed has no process to wait for.
            self.mark_exited();
            SpawnRefused::NotStarted(e)
        })?;
        *self.child.borrow_mut() = Some(RunningChild { pid: started.pid, kill: started.kill });
        let exit = started.exit.shared();
        let exited = self.exited.clone();
        let observed = self.exit_observed.clone();
        tokio::task::spawn_local({
            let exit = exit.clone();
            async move {
                exit.await;
                observed.set(true);
                exited.send_replace(true);
            }
        });
        Ok(ClaudePipes { stdin: started.stdin, stdout: started.stdout, exit })
    }

    fn mark_exited(&self) {
        self.exit_observed.set(true);
        self.exited.send_replace(true);
    }

    /// Settles once the process has exited (or a start that failed left none).
    pub fn exited(&self) -> impl Future<Output = ()> + 'static {
        let mut exited = self.exited.subscribe();
        async move {
            // The sender lives in the exit task or in this process: an error means neither does.
            let _ = exited.wait_for(|gone| *gone).await;
        }
    }

    /// The process id, once started.
    pub fn pid(&self) -> Option<u32> {
        self.child.borrow().as_ref().and_then(|c| c.pid)
    }

    /// Whether the SDK started it.
    pub fn spawned(&self) -> bool {
        self.spawned.get()
    }

    /// Whether its exit has been seen.
    pub fn exit_observed(&self) -> bool {
        self.exit_observed.get()
    }

    /// Signal Claude Code's own process only; nothing when it never started or has exited.
    pub fn kill(&self, signal: Signal) {
        // Once its exit is reaped this signals nothing, so a reused pid is safe.
        if self.exit_observed.get() {
            return;
        }
        let kill = self.child.borrow().as_ref().map(|c| c.kill.clone());
        if let Some(kill) = kill {
            kill(signal);
        }
    }

    /// Signal its whole process group (on Windows, its own process); nothing when it never started
    /// or is gone.
    pub fn kill_group(&self, signal: Signal) {
        #[cfg(windows)]
        self.kill(signal);
        #[cfg(unix)]
        if let Some(pid) = self.pid() {
            signal_unix(pid, signal, true);
        }
    }

    /// The SDK's forwarded signal fires only after its own stdin-EOF grace, on a normal close too:
    /// it stops Claude Code itself (#1951). On another machine the local process is ssh, whose
    /// group is killed as before (#1952).
    pub fn sdk_aborted(&self) {
        if self.remote.is_some() {
            self.kill_group(Signal::Kill);
        } else {
            self.kill(Signal::Kill);
        }
        if let Some(on_sdk_abort) = &self.on_sdk_abort {
            on_sdk_abort();
        }
    }
}

/// Why `OwnedClaudeProcess::spawn` started nothing.
#[derive(Debug)]
pub enum SpawnRefused {
    /// The SDK asked for something this session never starts.
    Refused(OrreryError),
    NotStarted(NotStarted),
}

fn spawn_local_claude(s: SpawnOptions, _agent_id: &str) -> Result<Started, NotStarted> {
    let mut command = Command::new(&s.command);
    command
        .args(&s.args)
        .env_clear()
        .envs(s.env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // stderr is not read: nothing the CLI prints is kept.
        .stderr(Stdio::null());
    if let Some(cwd) = &s.cwd {
        command.current_dir(cwd);
    }
    started(own_group(&mut command))
}

/// Gives `command` a process group of its own. On Windows that would instead take its console away,
/// and every command it runs would open a window of its own; there its window is only hidden.
pub(crate) fn own_group(command: &mut Command) -> &mut Command {
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Starts `command`, whose stdin and stdout are piped.
pub(crate) fn started(command: &mut Command) -> Result<Started, NotStarted> {
    let mut child = command.spawn().map_err(|e| NotStarted(error_code(&e)))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(NotStarted("EPIPE".to_owned()));
    };
    let pid = child.id();
    let (kill, killed) = tokio::sync::mpsc::unbounded_channel();
    Ok(Started {
        pid,
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
        exit: reap(child, killed).boxed_local(),
        kill: Rc::new(move |signal| {
            #[cfg(unix)]
            if let Some(pid) = pid
                && !kill.is_closed()
            {
                signal_unix(pid, signal, false);
            }
            // Windows ends a process through its handle, which `reap` holds.
            #[cfg(windows)]
            let _ = kill.send(signal);
            #[cfg(unix)]
            let _ = &kill;
        }),
    })
}

/// Waits for the process, whose handle it owns. The channel closes with the wait, so nothing
/// signals the pid once it is reaped and may be another process's.
async fn reap(mut child: Child, mut killed: tokio::sync::mpsc::UnboundedReceiver<Signal>) -> Exit {
    let status = loop {
        tokio::select! {
            biased;
            status = child.wait() => break status,
            Some(_) = killed.recv() => {
                let _ = child.start_kill();
            }
        }
    };
    killed.close();
    match status {
        Ok(status) => Exit { code: status.code(), signal: exit_signal(&status) },
        Err(_) => Exit::default(),
    }
}

#[cfg(unix)]
fn exit_signal(status: &std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map(signal_name)
}

#[cfg(windows)]
fn exit_signal(_status: &std::process::ExitStatus) -> Option<String> {
    None
}

#[cfg(unix)]
pub(crate) fn signal_name(signal: i32) -> String {
    use rustix::process::Signal as S;
    let named = [
        (S::HUP, "SIGHUP"),
        (S::INT, "SIGINT"),
        (S::QUIT, "SIGQUIT"),
        (S::ILL, "SIGILL"),
        (S::TRAP, "SIGTRAP"),
        (S::ABORT, "SIGABRT"),
        (S::BUS, "SIGBUS"),
        (S::FPE, "SIGFPE"),
        (S::KILL, "SIGKILL"),
        (S::USR1, "SIGUSR1"),
        (S::SEGV, "SIGSEGV"),
        (S::USR2, "SIGUSR2"),
        (S::PIPE, "SIGPIPE"),
        (S::ALARM, "SIGALRM"),
        (S::TERM, "SIGTERM"),
        (S::XCPU, "SIGXCPU"),
        (S::XFSZ, "SIGXFSZ"),
        (S::SYS, "SIGSYS"),
    ];
    named
        .iter()
        .find(|(s, _)| s.as_raw() == signal)
        .map_or_else(|| format!("SIG{signal}"), |(_, name)| (*name).to_owned())
}

#[cfg(unix)]
pub(crate) fn signal_unix(pid: u32, signal: Signal, group: bool) {
    use rustix::process::{Pid, Signal as S, kill_process, kill_process_group};
    let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else { return };
    let signal = match signal {
        Signal::Int => S::INT,
        Signal::Term => S::TERM,
        Signal::Kill => S::KILL,
    };
    // An error is ESRCH: the process or the group is already gone.
    let _ = if group { kill_process_group(pid, signal) } else { kill_process(pid, signal) };
}

/// Node's name for a start that failed.
pub(crate) fn error_code(e: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => "ENOENT",
        K::PermissionDenied => "EACCES",
        K::NotADirectory => "ENOTDIR",
        K::ArgumentListTooLong => "E2BIG",
        K::ExecutableFileBusy => "ETXTBSY",
        K::OutOfMemory => "ENOMEM",
        K::WouldBlock => "EAGAIN",
        _ => "UNKNOWN",
    }
    .to_owned()
}
