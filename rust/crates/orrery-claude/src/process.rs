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
//!
//! Windows does not end a process's children with it. When the daemon dies there, Claude Code
//! normally ends because `orrery_sys::spawn` puts a child that is not `detached` in a job object,
//! as Node does, which ends it when the daemon's process goes. It goes on without the job if Windows
//! refuses it, so this is not a guarantee: nothing may rely on Claude Code being gone after the
//! daemon crashed.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use orrery_base::child_process::{
    ChildOutput, ChildParts, ChildProcess, ChildStdin, ProcessExit, Signal, SpawnError, StdinPipe, process_env,
};
use orrery_base::{ErrorCode, OrreryError, Promise, Resolver, json};
use orrery_js::string;
use orrery_sys::process;
use orrery_sys::spawn::{self, ChildExit, ChildStream};

/// What the SDK asks to be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnOptions {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: Vec<(String, String)>,
}

/// Starts Claude Code on another machine, through ssh (#1130): the process is ssh's.
pub type Launch = Rc<dyn Fn(SpawnOptions) -> Result<ChildProcess, SpawnRefused>>;

pub struct OwnedClaudeProcess {
    agent_id: String,
    executable: String,
    cwd: Option<String>,
    remote: Option<Launch>,
    on_sdk_abort: Option<Box<dyn Fn()>>,
    child: RefCell<Option<ChildProcess>>,
    spawned: Cell<bool>,
    exited: Resolver<()>,
}

/// The half of a started process the adapter's relay takes.
pub struct ClaudePipes {
    pub stdin: ChildStdin,
    pub stdout: ChildOutput,
    pub exit: Promise<ProcessExit>,
}

pub struct OwnedClaudeProcessOptions {
    pub agent_id: String,
    /// The executable the preflight checked: the only program the SDK may start.
    pub executable: String,
    /// Where it runs when the SDK names no directory.
    pub cwd: Option<String>,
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
            exited: Promise::with_resolver().1,
        })
    }

    /// Starts Claude Code for the SDK; refuses a second start or another program.
    pub fn spawn(&self, s: SpawnOptions) -> Result<ClaudePipes, SpawnRefused> {
        if self.spawned.get() {
            return Err(SpawnRefused::Refused(OrreryError::new(
                ErrorCode::AgentProtocol,
                "the Claude Agent SDK asked to start a second claude for one session",
            )));
        }
        if s.command != self.executable {
            return Err(SpawnRefused::Refused(
                OrreryError::new(
                    ErrorCode::AgentProtocol,
                    "the Claude Agent SDK asked to start a program other than the checked claude",
                )
                .with_details(json!({ "executable": self.executable })),
            ));
        }
        self.spawned.set(true);
        let s = SpawnOptions {
            cwd: s.cwd.or_else(|| self.cwd.clone()),
            ..s
        };
        let started = match &self.remote {
            Some(launch) => launch(s),
            None => spawn_local_claude(s).map_err(SpawnRefused::NotStarted),
        };
        // A spawn that failed has no process to wait for.
        let child = started.inspect_err(|_| self.exited.resolve(()))?;
        let (Some(stdin), Some(stdout)) = (child.take_stdin(), child.take_stdout()) else {
            child.kill(Signal::KILL);
            self.exited.resolve(());
            return Err(SpawnRefused::Refused(OrreryError::new(
                ErrorCode::Internal,
                format!(
                    "agent {}: the Claude Code process has no stdin or stdout pipe",
                    self.agent_id
                ),
            )));
        };
        let exit = child.exited();
        let pid = pid_of(&child);
        if let Some(pid) = pid {
            end_with_daemon(pid);
        }
        orrery_base::spawn({
            let (exit, exited) = (exit.clone(), self.exited.clone());
            async move {
                exit.await;
                let_go(pid);
                exited.resolve(());
            }
        });
        *self.child.borrow_mut() = Some(child);
        Ok(ClaudePipes { stdin, stdout, exit })
    }

    /// Settles once the process has exited (or a start that failed left none).
    pub fn exited(&self) -> Promise<()> {
        self.exited.promise()
    }

    /// The process id, once started.
    pub fn pid(&self) -> Option<u32> {
        self.child.borrow().as_ref().and_then(ChildProcess::pid)
    }

    /// Whether the SDK started it.
    pub fn spawned(&self) -> bool {
        self.spawned.get()
    }

    /// Whether its exit has been seen.
    pub fn exit_observed(&self) -> bool {
        self.exited.is_settled()
    }

    /// Signal Claude Code's own process only; nothing when it never started or has exited.
    pub fn kill(&self, signal: Signal) {
        // Once its exit is reaped this signals nothing, so a reused pid is safe.
        if let Some(child) = &*self.child.borrow() {
            let_go(pid_of(child));
            child.kill(signal);
        }
    }

    /// Signal its whole process group (on Windows, its own process); nothing when it never started
    /// or is gone.
    pub fn kill_group(&self, signal: Signal) {
        if let Some(child) = &*self.child.borrow() {
            kill_group(child, signal);
        }
    }

    /// The SDK's forwarded signal fires only after its own stdin-EOF grace, on a normal close too:
    /// it stops Claude Code itself (#1951). On another machine the local process is ssh, whose
    /// group is killed as before (#1952).
    pub fn sdk_aborted(&self) {
        if self.remote.is_some() {
            self.kill_group(Signal::KILL);
        } else {
            self.kill(Signal::KILL);
        }
        if let Some(on_sdk_abort) = &self.on_sdk_abort {
            on_sdk_abort();
        }
    }
}

/// The process ids of every Claude Code that runs and that nobody has signalled, for a daemon that exits.
static RUNNING: Mutex<Option<BTreeSet<i32>>> = Mutex::new(None);

fn running() -> MutexGuard<'static, Option<BTreeSet<i32>>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A daemon that exits ends its Claude Code, which would otherwise work on until it next needs the daemon. In
/// the TypeScript daemon the Agent SDK sees to it. Here the SDK is in a program of its own, and can signal
/// nothing once the daemon is gone.
fn end_with_daemon(pid: i32) {
    // Windows does it by itself, as far as it does: see above.
    if cfg!(windows) {
        return;
    }
    let mut pids = running();
    if pids.is_none() {
        process::on_exit(|| {
            for pid in running().take().unwrap_or_default() {
                // Its own process, as a normal close does.
                let _ = process::kill(pid, TERM);
            }
        });
    }
    pids.get_or_insert_default().insert(pid);
}

const TERM: i32 = 15;

/// It has ended, or has been told to.
fn let_go(pid: Option<i32>) {
    if let (Some(pid), Some(pids)) = (pid, running().as_mut()) {
        pids.remove(&pid);
    }
}

fn pid_of(child: &ChildProcess) -> Option<i32> {
    child.pid().and_then(|pid| i32::try_from(pid).ok())
}

/// Why `OwnedClaudeProcess::spawn` started nothing.
#[derive(Debug)]
pub enum SpawnRefused {
    /// The SDK asked for something this session never starts.
    Refused(OrreryError),
    NotStarted(SpawnError),
}

fn spawn_local_claude(s: SpawnOptions) -> Result<ChildProcess, SpawnError> {
    spawn_in_own_group(&s.command, &s.args, s.cwd, s.env, ChildStream::Pipe)
}

/// `spawn(file, args, { detached: process.platform !== "win32", windowsHide: true })`: a program in
/// a process group of its own. On Windows that would instead take its console away, and every
/// command it runs would open a window of its own. Its standard error goes nowhere: nothing the CLI
/// prints is kept.
pub(crate) fn spawn_in_own_group(
    file: &str,
    args: &[impl AsRef<str>],
    cwd: Option<String>,
    env: impl IntoIterator<Item = (String, String)>,
    stdin: ChildStream,
) -> Result<ChildProcess, SpawnError> {
    let options = spawn::SpawnOptions {
        cwd: cwd.map(Into::into),
        stdin,
        detached: cfg!(not(windows)),
        ..spawn::SpawnOptions::default()
    };
    start(file, args, env, options)
}

/// `spawn(file, args, { detached: true, windowsHide: true })`, with this process's own environment.
pub(crate) fn spawn_detached(file: &str, args: &[impl AsRef<str>]) -> Result<ChildProcess, SpawnError> {
    let options = spawn::SpawnOptions {
        detached: true,
        ..spawn::SpawnOptions::default()
    };
    start(file, args, process_env(), options)
}

fn start(
    file: &str,
    args: &[impl AsRef<str>],
    env: impl IntoIterator<Item = (String, String)>,
    options: spawn::SpawnOptions,
) -> Result<ChildProcess, SpawnError> {
    let env = env
        .into_iter()
        .map(|(name, value)| (name.into(), string::to_utf8(&value).into_owned().into()))
        .collect::<Vec<(OsString, OsString)>>();
    let options = spawn::SpawnOptions {
        env: Some(env),
        stderr: ChildStream::Ignore,
        windows_hide: true,
        ..options
    };
    let args = args.iter().map(|arg| string::to_utf8(arg.as_ref()).into_owned());
    let child = spawn::spawn(file, args, options).map_err(|error| SpawnError {
        code: error.code,
        file: file.to_owned(),
    })?;
    let handle = child.handle;
    // Windows has no signals: the process is ended, and Node reports the one it was sent.
    let sent = Rc::new(Cell::new(None));
    let (stdin, input) = child.stdin.map(StdinPipe::new).unzip();
    let exited = Promise::spawn({
        let (exited, sent) = (handle.exited(), sent.clone());
        async move {
            let exit = exited.await;
            if let Some(input) = input {
                input.close();
            }
            exit_of(exit, sent.get())
        }
    });
    Ok(ChildProcess::from_parts(ChildParts {
        pid: Some(handle.pid()),
        stdin,
        stdout: child.stdout.map(|stream| Box::new(stream) as ChildOutput),
        stderr: None,
        exited,
        kill: Box::new(move |signal| {
            if signal.number().is_some_and(|number| handle.kill(number)) && cfg!(windows) {
                sent.set(Some(signal));
            }
        }),
    }))
}

fn exit_of(exit: ChildExit, sent: Option<Signal>) -> ProcessExit {
    match sent {
        Some(signal) => ProcessExit::signal(signal),
        None => ProcessExit {
            code: exit.code,
            signal: exit.signal.and_then(Signal::from_number),
        },
    }
}

/// An exit code as Node gives it. Windows' are unsigned: a crash there is `3221225477`.
pub(crate) fn exit_code(code: i32) -> i64 {
    if cfg!(windows) {
        i64::from(code.cast_unsigned())
    } else {
        i64::from(code)
    }
}

/// `process.kill(-child.pid, signal)`: everything in the group the child leads. On Windows, which
/// has none, the child itself.
pub(crate) fn kill_group(child: &ChildProcess, signal: Signal) {
    if cfg!(windows) {
        return child.kill(signal);
    }
    if let (Some(pid), Some(number)) = (pid_of(child), signal.number()) {
        // An error is ESRCH: the group is already gone.
        let _ = process::kill(-pid, number);
    }
}
