//! The Codex app-server on an SSH host (#1166).
//!
//! Orrery's driver stays in the daemon; only `codex app-server` runs on the other machine, started
//! over the host's own SSH configuration (identity file, port, login shell) the way the ACP route
//! starts an agent there, with the app-server's JSON-RPC on the connection's stdin and stdout. It
//! runs as the person's own login on that machine, with the Codex, `CODEX_HOME` and sign-in found
//! there. Orrery reads no credentials there and offers no login: a signed-out Codex is refused with
//! `codex login` guidance, as on Orrery's own machine. The host must be Linux (the checks and the
//! ownership below read `/proc`) with bash as the remote shell, `flock` (util-linux) and
//! coreutils; anything else is refused before Codex starts.
//!
//! **The image is checked there, before and after the start.** Before anything starts, the remote
//! shell finds the agent's `command` on its own `PATH`, resolves it to the file itself, and reports
//! that file's SHA-256 and inode (read through one descriptor whose file is unchanged across the
//! read), the digest of each package file Orrery pins (#1286; each reached through no link), whether
//! every `bwrap` on Codex's `PATH` is root's alone (`namei`), and the machine (`uname`). Orrery
//! compares the report with the pins for that machine (`CODEX_VERIFIED_IMAGES`,
//! `CODEX_VERIFIED_PACKAGE_FILES`) and answers go or no: on no, nothing starts. On go, the shell
//! starts exactly the file it checked (its resolved path), and once the started process runs it
//! (it carries the launch marker, which it gets only by that `exec`), the shell reads
//! `/proc/<pid>/exe` and requires the same inode and digest; otherwise it kills the process before
//! Orrery sends it anything and exits 123. Only then does it say `bound`, and only then does Orrery
//! speak to Codex. These are the host's own reports: they bind what runs to what was checked on
//! that machine, they do not defend against the remote account itself.
//!
//! **No value in an argument list.** The remote command line holds names, the directory, the
//! command and its arguments, never an environment value: Orrery writes each value to the
//! connection's stdin first (`NAME base64`, then an end line), and the remote shell reads and
//! exports them with builtins before Codex starts. Secret references are not carried to an SSH
//! host on this route: an agent with one is refused (`open_codex_app_server_session`).
//!
//! **Ownership is a marker, not a number.** Every process of a launch carries
//! `ORRERY_CODEX_APP_SERVER_LAUNCH=<token>` in its environment, the token unique to that launch. A
//! stop (by the host or by Orrery) signals a process only after reading that marker in its
//! `/proc/<pid>/environ`, immediately before the signal, so a reused pid, or another launch's
//! process, is never signalled. A process that clears its own environment is not followed.
//!
//! **One supervisor, explicit states**, as for Claude Code on an SSH host (#1130): each launch
//! has a state file on the host (`starting`, `admitted`, `running`, `stopping`, `stopped`, `done`)
//! written only while holding the launch's lock (`flock`), so a stop never runs while a launch is
//! started but not yet visible, and a launch a stop overtook never starts. `stopped` and `done` are
//! written only on evidence that no marked process runs or can start.
//!
//! **The host stops it by itself.** Codex's stdin comes through a relay in the remote shell, which
//! forwards Orrery's lines, drops Orrery's heartbeat ([`CODEX_SSH_PING`]) and records a beat for every
//! line. A watchdog stops the launch when no beat comes for `timeout_s`, or `grace_s` after the
//! input ended, with elapsed time (`/proc/uptime`), not the wall clock.
//!
//! **Orrery confirms it.** Whenever the connection ends, and on every cleanup, Orrery runs the stop over
//! a new SSH connection and checks that no marked process of the launch runs. The handle's `exited`
//! settles only once that is confirmed, so a session counts the app-server gone only on that
//! evidence; a stop that cannot be confirmed fails the cleanup (`remote-cleanup-unconfirmed`), and
//! the host's own heartbeat stop is what remains.

mod report;
mod script;

use std::cell::{Cell, RefCell};
use std::io::Cursor;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::child_process::{ChildOutput, ChildStdin};
use orrery_base::{
    ChildProcess, ErrorCode, OrreryError, ProcessExit, Promise, Resolver, Result, Signal, SpawnOptions, Stdio, json,
};
use orrery_contracts::acp::MessageStream;
use orrery_contracts::agents::{AgentProcessHandle, AgentStdio, SshTransport, StderrTail};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::time::{Instant, MissedTickBehavior};

pub use report::{
    CodexSshAccepted, CodexSshBwrap, CodexSshEntry, CodexSshFile, CodexSshPins, CodexSshRefusal, CodexSshReport,
    CodexSshReportRead, CodexSshView, codex_local_view, codex_ssh_package_paths, codex_ssh_report_line,
    codex_ssh_separation, codex_ssh_target, codex_ssh_verdict,
};
pub use script::{CodexSshScriptOptions, codex_ssh_env_input, codex_ssh_remote_script, codex_ssh_stop_script};

use crate::json::quote;
use crate::start::start;

/// The prefix of every line the remote shell reports before Codex speaks.
pub const CODEX_SSH_REPORT: &str = "Orrery-CODEX-SSH";
/// The line that ends the environment Orrery writes to stdin before anything else.
pub const CODEX_SSH_ENV_END: &str = "Orrery-CODEX-SSH-ENV-END";
/// Orrery's answer to the report: start the Codex that was checked.
pub const CODEX_SSH_GO: &str = "Orrery-CODEX-SSH-GO";
/// Orrery's heartbeat line on Codex's input, which the remote relay drops.
pub const CODEX_SSH_PING: &str = "Orrery-CODEX-SSH-PING";
/// The environment marker every process of a launch carries.
pub const CODEX_SSH_LAUNCH_VARIABLE: &str = "ORRERY_CODEX_APP_SERVER_LAUNCH";

/// How long the stop's own SSH connection may take beyond the host's connect timeout.
const STOP_MARGIN_MS: i64 = 30_000;
/// How long the report and the binding may take beyond the host's connect timeout (hashing Codex there).
const START_MARGIN_MS: i64 = 60_000;

/// Exit codes the remote scripts use before Codex runs.
mod exit {
    pub(super) const REFUSED: i32 = 125;
    pub(super) const UNSUPPORTED: i32 = 126;
    pub(super) const MISSING: i32 = 127;
    pub(super) const STOPPED: i32 = 137;
    pub(super) const UNBOUND: i32 = 123;
    pub(super) const CWD: i32 = 122;
    pub(super) const SURVIVED: i32 = 4;
    pub(super) const BUSY: i32 = 5;
    pub(super) const STATE: i32 = 6;
}

/// The host-side stop when Orrery goes silent: a heartbeat this often, given up after `timeout_s`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodexSshHeartbeat {
    pub interval_ms: u32,
    pub timeout_s: u32,
    /// After the input ends, how long Codex has to exit before the host stops it.
    pub grace_s: u32,
}

pub const CODEX_SSH_HEARTBEAT: CodexSshHeartbeat = CodexSshHeartbeat {
    interval_ms: 5_000,
    timeout_s: 30,
    grace_s: 10,
};

/// A fresh launch token: names this launch's marker and state files on the host.
pub fn codex_ssh_token() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(OrreryError::foreign)?;
    Ok(hex::encode(bytes))
}

/// ssh's own argument list for `script` on `host`: its configuration, then the login shell. ssh
/// itself runs with the daemon's environment (its agent socket, its config); nothing of it is
/// forwarded.
fn ssh_args(host: &dyn SshTransport, script: &str) -> Vec<String> {
    let mut args = host.base_args();
    args.push("--".to_owned());
    args.extend(host.remote_command(script));
    args
}

fn millis(ms: i64) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

/// What a stop found: `Ok` once no marked process of the launch runs on the host, or why Orrery
/// cannot say so.
pub type CodexSshStop = std::result::Result<(), String>;

fn stop_reason(exit: ProcessExit, timed_out: bool) -> CodexSshStop {
    if timed_out {
        return Err("the stop did not answer in time".to_owned());
    }
    if let Some(signal) = exit.signal {
        return Err(format!("the stop ended on {signal}"));
    }
    Err(match exit.code {
        Some(0) => return Ok(()),
        Some(exit::SURVIVED) => "a process of the launch outlived the kills".to_owned(),
        Some(exit::BUSY) => "the launch's lock was not free in time".to_owned(),
        Some(exit::STATE) => "the launch's state on the host could not be read or written".to_owned(),
        Some(exit::UNSUPPORTED) => "the host lacks bash, /proc, flock or coreutils".to_owned(),
        Some(255) => "ssh could not reach the host".to_owned(),
        Some(code) => format!("the stop exited with {code}"),
        None => "the stop exited with null".to_owned(),
    })
}

/// Stop the launch `token` on `host` over a connection of its own, bounded.
pub async fn codex_ssh_stop(host: &dyn SshTransport, token: &str) -> CodexSshStop {
    let script = codex_ssh_stop_script(token).map_err(|error| error.message().to_owned())?;
    let options = SpawnOptions {
        stdin: Stdio::Ignore,
        stdout: Stdio::Ignore,
        stderr: Stdio::Ignore,
        windows_hide: true,
        ..SpawnOptions::default()
    };
    let child = ChildProcess::spawn(host.ssh_binary(), &ssh_args(host, &script), &options)
        .map_err(|error| format!("ssh could not be started ({error})"))?;
    let limit = millis(host.connect_timeout_ms() + STOP_MARGIN_MS);
    match tokio::time::timeout(limit, child.exited()).await {
        Ok(exit) => stop_reason(exit, false),
        Err(_) => {
            child.kill(Signal::KILL);
            stop_reason(child.exited().await, true)
        }
    }
}

/// The error a session reports when it cannot confirm the host stopped its launch.
pub fn codex_ssh_cleanup_unconfirmed(agent_id: &str, host_id: &str, reason: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::AgentTransport,
        format!(
            "agent {agent_id}: Orrery could not confirm that the Codex app-server stopped on host {host_id} \
             ({reason}); the host stops it by itself once Orrery's heartbeat stops arriving"
        ),
    )
    .with_details(json!({
        "agentId": agent_id,
        "host": host_id,
        "reason": "remote-cleanup-unconfirmed",
        "detail": reason,
    }))
}

/// How the session words an image refusal (`codex_image_refusal`), so both routes say it alike:
/// from the target, why, and the details.
pub type CodexSshImageRefusal = Rc<dyn Fn(&str, &str, Option<Value>) -> OrreryError>;

#[derive(Clone)]
pub struct CodexSshLaunchOptions {
    pub host: Rc<dyn SshTransport>,
    pub agent_id: String,
    /// The agent's `command`, as the remote login shell finds it.
    pub command: String,
    /// Codex's arguments: the agent's own, the session flags, then `app-server`.
    pub args: Vec<String>,
    /// The working directory on that machine.
    pub cwd: String,
    /// The environment set there on top of the remote login shell's: names and values.
    pub env: IndexMap<String, String>,
    /// Names unset there before Codex starts.
    pub withheld: Vec<String>,
    pub image_refusal: CodexSshImageRefusal,
    pub heartbeat: Option<CodexSshHeartbeat>,
    /// For tests: the pins the report is checked against.
    pub pins: Option<CodexSshPins>,
    /// For tests: how long the report and the binding may take.
    pub start_timeout_ms: Option<i64>,
}

/// Why a launch ended before Codex started, from the remote shell's exit.
fn start_exit(o: &CodexSshLaunchOptions, exit: ProcessExit, target: &str) -> OrreryError {
    let agent_id = &o.agent_id;
    let host_id = o.host.id();
    let error = |code: ErrorCode, message: String| {
        OrreryError::new(code, message).with_details(json!({
            "agentId": agent_id,
            "host": host_id,
            "exitCode": exit.code,
        }))
    };
    match exit.code {
        Some(exit::UNSUPPORTED) => error(
            ErrorCode::NotSupported,
            format!(
                "agent {agent_id}: host {host_id} is not one Orrery runs the Codex app-server on; it needs Linux, bash \
                 as the remote shell, flock and coreutils."
            ),
        ),
        Some(exit::MISSING) => error(
            ErrorCode::AgentNotFound,
            format!(
                "agent {agent_id} has driver: codex-app-server, but host {host_id} has no Codex CLI at {} on its login \
                 shell's PATH. Install Codex there (npm install -g @openai/codex) or set command to the path of its \
                 native codex executable.",
                quote(&o.command)
            ),
        ),
        Some(exit::CWD) => error(
            ErrorCode::ConfigInvalid,
            format!(
                "agent {agent_id}: the working directory {} does not exist on host {host_id}, or cannot be entered \
                 there",
                o.cwd
            ),
        ),
        Some(exit::UNBOUND) => (o.image_refusal)(
            target,
            &format!(
                "the process Orrery started on host {host_id} does not run the Codex file the host checked before \
                 starting it"
            ),
            None,
        ),
        Some(exit::STOPPED) => error(
            ErrorCode::AgentTransport,
            format!("agent {agent_id}: the launch on host {host_id} was stopped before Codex started"),
        ),
        Some(255) => error(
            ErrorCode::AgentTransport,
            format!("agent {agent_id}: ssh could not reach host {host_id}"),
        ),
        code => {
            let how = match (code, exit.signal) {
                (Some(code), _) => code.to_string(),
                (None, Some(signal)) => signal.to_string(),
                (None, None) => "null".to_owned(),
            };
            error(
                ErrorCode::AgentTransport,
                format!("agent {agent_id}: the connection to host {host_id} ended (exit {how}) before Codex started"),
            )
        }
    }
}

/// What the relay has passed on of what was written to it.
#[derive(Default)]
struct Relayed {
    /// Bytes on their way.
    waiting: Cell<usize>,
    /// Why the relay stopped: the write to ssh that failed.
    failed: RefCell<Option<std::io::Error>>,
    flushing: RefCell<Option<Waker>>,
}

impl Relayed {
    fn passed_on(&self, bytes: usize) {
        self.waiting.set(self.waiting.get().saturating_sub(bytes));
        self.wake();
    }

    fn fail(&self, error: std::io::Error) {
        *self.failed.borrow_mut() = Some(error);
        self.wake();
    }

    fn wake(&self) {
        if let Some(flushing) = self.flushing.take() {
            flushing.wake();
        }
    }

    fn failure(&self) -> std::io::Result<()> {
        match &*self.failed.borrow() {
            None => Ok(()),
            Some(error) => Err(match error.raw_os_error() {
                Some(number) => std::io::Error::from_raw_os_error(number),
                None => error.kind().into(),
            }),
        }
    }
}

/// The input of the relay. What is written to it is flushed once ssh has it, so a line that could not
/// be sent fails for the one who sent it, and the session hears of the broken connection at once.
struct RelayInput {
    lines: DuplexStream,
    relayed: Rc<Relayed>,
}

impl AsyncWrite for RelayInput {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        self.relayed.failure()?;
        let written = ready!(Pin::new(&mut self.lines).poll_write(cx, bytes))?;
        self.relayed.waiting.set(self.relayed.waiting.get() + written);
        Poll::Ready(Ok(written))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.relayed.failure()?;
        if self.relayed.waiting.get() == 0 {
            return Poll::Ready(Ok(()));
        }
        *self.relayed.flushing.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.lines).poll_shutdown(cx)
    }
}

/// `with_heartbeat` (#1130): a writer that forwards Orrery's lines to `stdin` and, while it is
/// between lines, adds the heartbeat, until the input or the connection ends.
fn with_heartbeat(
    mut stdin: impl AsyncWrite + Unpin + 'static,
    interval_ms: u32,
    ended: Promise<ProcessExit>,
) -> impl AsyncWrite + Unpin {
    let (writer, mut lines) = tokio::io::duplex(64 * 1024);
    let relayed = Rc::new(Relayed::default());
    let input = RelayInput {
        lines: writer,
        relayed: relayed.clone(),
    };
    orrery_base::spawn(async move {
        let every = Duration::from_millis(u64::from(interval_ms.max(1)));
        let mut beat = tokio::time::interval_at(Instant::now() + every, every);
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut at_line_start = true;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            // A failed write ends the relay, and with it the writer's own writes.
            let written = tokio::select! {
                biased;
                read = lines.read(&mut buffer) => match read {
                    Ok(n) if n > 0 => {
                        at_line_start = buffer[n - 1] == b'\n';
                        let written = write(&mut stdin, &buffer[..n]).await;
                        if written.is_ok() {
                            relayed.passed_on(n);
                        }
                        written
                    }
                    _ => break,
                },
                _ = beat.tick(), if at_line_start && !ended.is_settled() => {
                    write(&mut stdin, format!("{CODEX_SSH_PING}\n").as_bytes()).await
                }
            };
            if let Err(error) = written {
                return relayed.fail(error);
            }
        }
        // The input ended, so the connection's does too. It may be gone already.
        let _ = stdin.shutdown().await;
    });
    input
}

async fn write(stdin: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> std::io::Result<()> {
    stdin.write_all(bytes).await?;
    stdin.flush().await
}

struct Launch {
    options: CodexSshLaunchOptions,
    token: String,
    /// `None` when ssh itself never started: nothing can run there.
    child: Option<ChildProcess>,
    ssh_exited: Promise<ProcessExit>,
    /// The host confirmed that nothing of the launch runs.
    confirmed: Cell<bool>,
    attempt: RefCell<Option<Promise<CodexSshStop>>>,
    exited: Promise<Result<ProcessExit>>,
    exit: Resolver<Result<ProcessExit>>,
    ready: Promise<Result<CodexSshAccepted>>,
    settle_ready: Resolver<Result<CodexSshAccepted>>,
    stdio: RefCell<Option<AgentStdio>>,
    started: Cell<bool>,
    tail: RefCell<StderrTail>,
}

impl Launch {
    fn gone(&self) -> bool {
        self.confirmed.get() || self.child.is_none()
    }

    /// `exited` settles once ssh ended and the host confirmed the launch is stopped.
    fn settle(&self) {
        if let Some(exit) = self.ssh_exited.peek()
            && self.gone()
        {
            self.exit.resolve(Ok(exit));
        }
    }

    /// Ask the host to stop the launch and say whether it did; one attempt at a time.
    fn stop(self: &Rc<Self>) -> Promise<CodexSshStop> {
        if self.gone() {
            return Promise::resolved(Ok(()));
        }
        if let Some(attempt) = &*self.attempt.borrow() {
            return attempt.clone();
        }
        let launch = self.clone();
        // The host is asked before this returns: a caller that kills and goes has asked.
        let attempt = start(async move {
            let stopped = codex_ssh_stop(&*launch.options.host, &launch.token).await;
            launch.attempt.borrow_mut().take();
            if stopped.is_ok() {
                launch.confirmed.set(true);
            }
            launch.settle();
            stopped
        });
        if !attempt.is_settled() {
            *self.attempt.borrow_mut() = Some(attempt.clone());
        }
        attempt
    }

    fn kill_ssh(&self, signal: Signal) {
        if let Some(child) = &self.child {
            child.kill(signal);
        }
    }

    fn failure(&self, code: ErrorCode, message: &str) -> OrreryError {
        let (agent_id, host_id) = (&self.options.agent_id, self.options.host.id());
        OrreryError::new(code, format!("agent {agent_id}: host {host_id} {message}"))
            .with_details(json!({ "agentId": agent_id, "host": host_id }))
    }

    /// The report, the verdict, go and the binding, then the app-server's stdio.
    async fn start(&self, stdin: ChildStdin, stdout: ChildOutput, pins: &CodexSshPins, package_paths: &[String]) {
        let limit = self
            .options
            .start_timeout_ms
            .unwrap_or_else(|| self.options.host.connect_timeout_ms() + START_MARGIN_MS);
        let input = Input::new(stdin);
        // First on stdin, ahead of anything else.
        input.line(&codex_ssh_env_input(&self.options.env));
        let mut accepted = None;
        let mut stdout = Lines::new(stdout);
        let bound = tokio::select! {
            // What the host said before it went counts.
            biased;
            stdin = async {
                self.converse(&input, &mut stdout, &mut accepted, pins, package_paths).await?;
                // Within the limit too: a host that never read its input would hold this for good.
                Ok(input.into_inner().await)
            } => stdin,
            exit = self.ssh_exited.clone() => {
                let target = accepted.as_ref().map_or("unknown", |a: &CodexSshAccepted| a.target.as_str());
                Err(start_exit(&self.options, exit, target))
            }
            () = tokio::time::sleep(millis(limit)) => {
                Err(self.failure(ErrorCode::AgentTransport, "did not start Codex in time"))
            }
        };
        match (bound, accepted) {
            (Ok(stdin), Some(accepted)) => {
                let interval_ms = self.options.heartbeat.unwrap_or(CODEX_SSH_HEARTBEAT).interval_ms;
                let stdin = with_heartbeat(stdin, interval_ms, self.ssh_exited.clone());
                *self.stdio.borrow_mut() = Some(AgentStdio {
                    stdin: Box::new(stdin),
                    stdout: Box::new(stdout.into_rest()),
                });
                self.started.set(true);
                self.settle_ready.resolve(Ok(accepted));
            }
            (bound, _) => {
                let error = bound
                    .err()
                    .unwrap_or_else(|| self.failure(ErrorCode::Internal, "was bound before it was accepted"));
                // The connection's input ended with `input`; what else it says is read and dropped.
                self.settle_ready.resolve(Err(error));
                let _ = tokio::io::copy(&mut stdout.into_rest(), &mut tokio::io::sink()).await;
            }
        }
    }

    /// Read the host's report and answer it; `Ok` once the started process is bound. It never
    /// ends by itself when the host's output does: ssh's exit says why.
    async fn converse(
        &self,
        input: &Input,
        stdout: &mut Lines,
        accepted: &mut Option<CodexSshAccepted>,
        pins: &CodexSshPins,
        package_paths: &[String],
    ) -> Result<()> {
        let mut report = CodexSshReport::default();
        loop {
            let Some(line) = stdout.next().await else {
                return std::future::pending().await;
            };
            if accepted.is_some() {
                if line == format!("{CODEX_SSH_REPORT} bound") {
                    return Ok(());
                }
                return Err(self.failure(
                    ErrorCode::AgentProtocol,
                    "did not confirm the Codex it started; Orrery does not talk to it",
                ));
            }
            match codex_ssh_report_line(&line, &mut report) {
                CodexSshReportRead::Taken => {}
                CodexSshReportRead::Unknown => {
                    return Err(self.failure(
                        ErrorCode::AgentProtocol,
                        "answered Orrery's checks with output Orrery does not know; Codex was not started",
                    ));
                }
                CodexSshReportRead::End => {
                    match codex_ssh_verdict(self.options.host.id(), &report, pins, package_paths) {
                        Ok(verdict) => *accepted = Some(verdict),
                        Err(no) => return Err((self.options.image_refusal)(&no.target, &no.refusal, no.details)),
                    }
                    input.line(&format!("{CODEX_SSH_GO}\n"));
                }
            }
        }
    }
}

/// ssh's stdin while the launch starts: what is written goes in order, without waiting for ssh to
/// take it, and a failure says nothing (ssh's exit does).
struct Input {
    lines: tokio::sync::mpsc::UnboundedSender<String>,
    written: tokio::task::JoinHandle<ChildStdin>,
}

impl Input {
    fn new(mut stdin: ChildStdin) -> Self {
        let (lines, mut queued) = tokio::sync::mpsc::unbounded_channel::<String>();
        let written = orrery_base::spawn(async move {
            while let Some(line) = queued.recv().await {
                let _ = write(&mut stdin, line.as_bytes()).await;
            }
            stdin
        });
        Input { lines, written }
    }

    fn line(&self, text: &str) {
        let _ = self.lines.send(text.to_owned());
    }

    /// The stream itself, once everything queued is written.
    async fn into_inner(self) -> ChildStdin {
        drop(self.lines);
        match self.written.await {
            Ok(stdin) => stdin,
            Err(failed) => std::panic::resume_unwind(failed.into_panic()),
        }
    }
}

/// ssh's stdout while the launch starts, by lines.
struct Lines {
    stdout: ChildOutput,
    buffered: Vec<u8>,
}

impl Lines {
    fn new(stdout: ChildOutput) -> Self {
        Lines {
            stdout,
            buffered: Vec::new(),
        }
    }

    /// The next line without its newline; `None` once the output ended or failed.
    async fn next(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.buffered.iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&self.buffered[..end]).into_owned();
                self.buffered.drain(..=end);
                return Some(line);
            }
            if self.stdout.read_buf(&mut self.buffered).await.ok()? == 0 {
                return None;
            }
        }
    }

    /// What follows the last line taken.
    fn into_rest(self) -> impl AsyncRead + Unpin {
        Cursor::new(self.buffered).chain(self.stdout)
    }
}

/// One launch of `codex app-server` on an SSH host.
#[derive(Clone)]
pub struct CodexSshLaunch(Rc<Launch>);

impl CodexSshLaunch {
    /// The process as the session sees it: stdio once `ready`, `exited` once the connection ended
    /// and the host confirmed nothing of the launch runs, `kill` ends ssh here and asks the host to stop.
    pub fn handle(&self) -> Rc<dyn AgentProcessHandle> {
        Rc::new(self.clone())
    }

    /// Settles once the host's report was accepted and the started process bound to it, or with
    /// the refusal.
    pub fn ready(&self) -> Promise<Result<CodexSshAccepted>> {
        self.0.ready.clone()
    }

    /// Stop the launch there and confirm it; fails with `remote-cleanup-unconfirmed` when it cannot.
    pub async fn cleanup(&self) -> Result<()> {
        let launch = &self.0;
        let (agent_id, host_id) = (&launch.options.agent_id, launch.options.host.id());
        launch.kill_ssh(Signal::TERM);
        if let Err(reason) = launch.stop().await {
            return Err(codex_ssh_cleanup_unconfirmed(agent_id, host_id, &reason));
        }
        if !launch.ssh_exited.is_settled() {
            launch.kill_ssh(Signal::KILL);
            // Whether it went is asked below.
            let _ = tokio::time::timeout(Duration::from_secs(2), launch.ssh_exited.clone()).await;
        }
        if !launch.ssh_exited.is_settled() {
            return Err(OrreryError::new(
                ErrorCode::AgentTransport,
                "agent cleanup incomplete: the ssh connection did not exit",
            )
            .with_details(json!({ "agentId": agent_id, "host": host_id })));
        }
        launch.settle();
        Ok(())
    }
}

impl AgentProcessHandle for CodexSshLaunch {
    fn stream(&self) -> Result<MessageStream> {
        Err(OrreryError::plain("the Codex app-server does not speak ACP"))
    }

    fn stdio(&self) -> Option<Result<AgentStdio>> {
        let taken = self.0.stdio.borrow_mut().take();
        Some(taken.ok_or_else(|| {
            OrreryError::plain(if self.0.started.get() {
                "the Codex app-server's stdio is already in use"
            } else {
                "the Codex app-server on the SSH host has not started yet"
            })
        }))
    }

    fn pid(&self) -> Option<u32> {
        self.0.child.as_ref().and_then(ChildProcess::pid)
    }

    fn exited(&self) -> Promise<Result<ProcessExit>> {
        self.0.exited.clone()
    }

    fn stderr_tail(&self) -> String {
        self.0.tail.borrow().text()
    }

    fn kill(&self, signal: Signal) -> Result<()> {
        self.0.kill_ssh(signal);
        self.0.stop();
        Ok(())
    }
}

/// Start `codex app-server` on the host (see the module comment): ssh in its own process group,
/// the environment first on stdin, the host's report checked against the pins, go, the binding,
/// then the app-server's stdio.
pub fn codex_ssh_launch(options: CodexSshLaunchOptions) -> Result<CodexSshLaunch> {
    let pins = options.pins.clone().unwrap_or_else(CodexSshPins::own);
    let package_paths = codex_ssh_package_paths(&pins)?;
    let token = codex_ssh_token()?;
    let host = options.host.clone();
    let names: Vec<&str> = options.env.keys().map(String::as_str).collect();
    let withheld: Vec<&str> = options.withheld.iter().map(String::as_str).collect();
    let script = codex_ssh_remote_script(&CodexSshScriptOptions {
        agent_id: &options.agent_id,
        host_id: host.id(),
        command: &options.command,
        args: &options.args,
        cwd: &options.cwd,
        names: &names,
        withheld: &withheld,
        token: &token,
        heartbeat: options.heartbeat,
        package_paths: &package_paths,
    })?;
    let spawned = ChildProcess::spawn(
        host.ssh_binary(),
        &ssh_args(&*host, &script),
        &SpawnOptions {
            detached: true,
            windows_hide: true,
            ..SpawnOptions::default()
        },
    );
    let child = spawned.ok();
    let (exited, exit) = Promise::with_resolver();
    let (ready, settle_ready) = Promise::with_resolver();
    let launch = Rc::new(Launch {
        ssh_exited: match &child {
            Some(child) => child.exited(),
            None => Promise::resolved(ProcessExit {
                code: None,
                signal: None,
            }),
        },
        options,
        token,
        child,
        confirmed: Cell::new(false),
        attempt: RefCell::default(),
        exited,
        exit,
        ready,
        settle_ready,
        stdio: RefCell::default(),
        started: Cell::new(false),
        tail: RefCell::new(StderrTail::new(50)),
    });
    let streams = launch
        .child
        .as_ref()
        .and_then(|child| Some((child.take_stdin()?, child.take_stdout()?, child.take_stderr()?)));
    let Some((stdin, stdout, stderr)) = streams else {
        launch.settle_ready.resolve(Err(OrreryError::new(
            ErrorCode::AgentTransport,
            format!("cannot start ssh for host '{}'", host.id()),
        )
        .with_details(json!({ "hostId": host.id() }))));
        launch.settle();
        return Ok(CodexSshLaunch(launch));
    };
    orrery_base::spawn(read_tail(stderr, launch.clone()));
    orrery_base::spawn({
        let launch = launch.clone();
        async move {
            launch.ssh_exited.clone().await;
            launch.settle();
            launch.stop();
        }
    });
    orrery_base::spawn({
        let launch = launch.clone();
        async move { launch.start(stdin, stdout, &pins, &package_paths).await }
    });
    Ok(CodexSshLaunch(launch))
}

async fn read_tail(mut stderr: ChildOutput, launch: Rc<Launch>) {
    let mut buffer = Vec::with_capacity(4096);
    while let Ok(read) = stderr.read_buf(&mut buffer).await {
        // A character cut by the end of the read waits for its rest.
        let whole = match std::str::from_utf8(&buffer) {
            Err(error) if error.error_len().is_none() && read > 0 => error.valid_up_to(),
            _ => buffer.len(),
        };
        launch
            .tail
            .borrow_mut()
            .push(&String::from_utf8_lossy(&buffer[..whole]));
        buffer.drain(..whole);
        if read == 0 {
            return;
        }
    }
}

#[cfg(test)]
mod tests;
