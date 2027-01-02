//! The one `claude` process a Claude Agent SDK session owns (#1120): started when the SDK asks for
//! it, in its own process group, with its exit observed. A session starts one itself, or takes
//! over the one a prewarmed spare started (#1143, `prewarm`); either way exactly one process is
//! started, and only the executable Orrery's preflight checked.
//!
//! A normal close stops Claude Code itself and leaves what it started (#1951): `kill` signals that one
//! process. A stop that takes everything (a revoked host grant, a stuck or failed session, a spare no
//! session took) uses `kill_tree`: Claude Code's process group and, on Linux, every process carrying the
//! launch's marker (`launches`), because Claude Code starts each command in a group of its own (#1954).
//! On macOS only the group is reached, so a command can outlive that stop there.
//!
//! Windows has no process groups and no signals (#1803). Every stop, `kill_tree` included, ends
//! Claude Code's own process at once; what it started can keep running. A feature that needs all of
//! it gone is refused on Windows (`host_grants`).
//!
//! Windows does not end a process's children with it. When the daemon dies there, Claude Code
//! normally ends because `orrery_sys::spawn` puts a child that is not `detached` in a job object,
//! as Node does, which ends it when the daemon's process goes. It goes on without the job if Windows
//! refuses it, so this is not a guarantee: nothing may rely on Claude Code being gone after the
//! daemon crashed.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::rc::Rc;

use orrery_base::child_process::{
    ChildOutput, ChildParts, ChildProcess, ChildStdin, ProcessExit, Signal, SpawnError, StdinPipe, process_env,
};
use orrery_base::{ErrorCode, Logger, OrreryError, Promise, Resolver, json, silent_logger};
use orrery_contracts::agents::{KillAtExit, end_with_this_process};
use orrery_js::string;
use orrery_sys::process;
use orrery_sys::spawn::{self, ChildExit, ChildStream};

use crate::launches::{
    ClaudeLaunch, RecordedClaudeLaunch, StartedClaudeLaunch, claude_launch_processes, claude_launch_start,
    claude_launch_token, kill_claude_launch, record_claude_launch,
};
use crate::process_group::{ProcessGroupFound, probe_process_group};
use crate::remote::CLAUDE_SDK_LAUNCH_VARIABLE;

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
    launches_dir: Option<String>,
    logger: Rc<dyn Logger>,
    on_sdk_abort: Option<Box<dyn Fn()>>,
    /// This launch's marker, and when it started: what is older cannot be its. `None` on another machine,
    /// where the launch has a marker of its own (`remote`), and where nothing could read it back.
    launch: RefCell<Option<ClaudeLaunch>>,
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
    /// Where a local launch is recorded while it runs, so that the next daemon can stop it after a crash
    /// (`launches`).
    pub launches_dir: Option<String>,
    pub logger: Rc<dyn Logger>,
    /// Called when the SDK's own signal fires (after its stdin-EOF grace), beside the kill.
    pub on_sdk_abort: Option<Box<dyn Fn()>>,
}

impl OwnedClaudeProcessOptions {
    /// `executable` for `agent_id` on this machine, recorded nowhere.
    pub fn new(agent_id: impl Into<String>, executable: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            executable: executable.into(),
            cwd: None,
            remote: None,
            launches_dir: None,
            logger: silent_logger(),
            on_sdk_abort: None,
        }
    }
}

impl OwnedClaudeProcess {
    pub fn new(o: OwnedClaudeProcessOptions) -> Rc<Self> {
        let token = if o.remote.is_some() {
            None
        } else {
            claude_launch_token()
        };
        Rc::new(Self {
            launch: RefCell::new(token.map(|token| ClaudeLaunch { token, start: None })),
            agent_id: o.agent_id,
            executable: o.executable,
            cwd: o.cwd,
            remote: o.remote,
            launches_dir: o.launches_dir,
            logger: o.logger,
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
        let mut s = SpawnOptions {
            cwd: s.cwd.or_else(|| self.cwd.clone()),
            ..s
        };
        // A launch's own, never one inherited from a Claude Code that Orrery itself runs under.
        s.env.retain(|(name, _)| name != CLAUDE_SDK_LAUNCH_VARIABLE);
        if let Some(launch) = &*self.launch.borrow() {
            s.env
                .push((CLAUDE_SDK_LAUNCH_VARIABLE.to_owned(), launch.token.clone()));
        }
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
        let at_exit = match self.remote {
            Some(_) => KillAtExit::Group,
            None => KillAtExit::Process,
        };
        end_with_this_process(&child, at_exit);
        let recorded = child.pid().and_then(|pid| self.record(pid));
        let exit = child.exited();
        orrery_base::spawn({
            let (exit, exited) = (exit.clone(), self.exited.clone());
            async move {
                exit.await;
                if let Some(recorded) = recorded {
                    recorded.forget();
                }
                exited.resolve(());
            }
        });
        *self.child.borrow_mut() = Some(child);
        Ok(ClaudePipes { stdin, stdout, exit })
    }

    /// Note when a local launch started, and record it where the next daemon looks.
    fn record(&self, pid: u32) -> Option<RecordedClaudeLaunch> {
        let mut launch = self.launch.borrow_mut();
        let launch = launch.as_mut()?;
        launch.start = claude_launch_start(pid);
        let started = StartedClaudeLaunch {
            token: &launch.token,
            pid,
            agent_id: &self.agent_id,
        };
        Some(record_claude_launch(
            self.launches_dir.as_deref()?,
            &started,
            &*self.logger,
        ))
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
            child.kill(signal);
        }
    }

    /// SIGKILL its process group and, on Linux, everything that carries this launch's marker (on Windows,
    /// its own process only); nothing when it never started or is gone.
    pub fn kill_tree(&self) {
        let child = self.child.borrow();
        let Some(child) = &*child else { return };
        kill_group(child, Signal::KILL);
        if let Some(launch) = &*self.launch.borrow() {
            kill_claude_launch(launch);
        }
    }

    /// What is left of what `kill_tree` reaches: `Unknown` when Orrery cannot tell.
    pub fn probe_tree(&self) -> ProcessGroupFound {
        let Some(pid) = self.pid() else {
            return ProcessGroupFound::Unknown;
        };
        let group = probe_process_group(pid);
        if group != ProcessGroupFound::Gone {
            return group;
        }
        let Some(launch) = &*self.launch.borrow() else {
            return ProcessGroupFound::Gone;
        };
        let left = claude_launch_processes(launch);
        match (left.pids.is_empty(), left.complete) {
            (false, _) => ProcessGroupFound::Alive,
            (true, true) => ProcessGroupFound::Gone,
            // One that could not be read may be the launch's.
            (true, false) => ProcessGroupFound::Unknown,
        }
    }

    /// This launch's marker, and when it started. `None` before it has.
    pub(crate) fn launch(&self) -> Option<ClaudeLaunch> {
        self.launch.borrow().clone().filter(|_| self.spawned.get())
    }

    /// The SDK's forwarded signal fires only after its own stdin-EOF grace, on a normal close too:
    /// it stops Claude Code itself (#1951). On another machine the local process is ssh, whose
    /// group is killed: what is stopped there is the host's (`remote`).
    pub fn sdk_aborted(&self) {
        if self.remote.is_some() {
            self.kill_tree();
        } else {
            self.kill(Signal::KILL);
        }
        if let Some(on_sdk_abort) = &self.on_sdk_abort {
            on_sdk_abort();
        }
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
