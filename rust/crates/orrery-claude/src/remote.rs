//! Claude Code on an SSH host through the Claude Agent SDK (#1130).
//!
//! The SDK and Orrery's permission bridge stay on Orrery's machine; only `claude` runs on the other
//! machine, started over the host's own SSH configuration (identity file, port, login shell) the way
//! the ACP route starts an agent there, with the SDK's stream-json on the connection's stdin and
//! stdout. It runs as the person's own login on that machine, with the Claude Code and sign-in found
//! there. Orrery reads no credentials there and offers no login: an unauthenticated `claude` is refused
//! with `claude auth login` guidance that names the host. The host must be Linux (ownership below reads
//! `/proc`) with bash as the remote shell (the relay below uses `read -t`) and `flock` (util-linux);
//! anything else is refused before `claude` starts.
//!
//! **No value in an argument list.** The remote command line holds names, the directory, the command
//! and its arguments, never an environment value: Orrery writes each value to the connection's stdin
//! first (`NAME base64`, then an end line), and the remote shell reads and exports them with builtins
//! (`read`, `export`; `base64 -d` reads its input from a pipe) before `claude` starts. So a value
//! appears in no process's arguments on either machine, and in no error or log Orrery writes.
//!
//! **Ownership is a marker, not a number.** Every process of a launch carries
//! `ORRERY_CLAUDE_SDK_LAUNCH=<token>` in its environment, the token unique to that launch. A stop (by
//! the host or by Orrery) signals a process only after reading that marker in its
//! `/proc/<pid>/environ`, immediately before the signal, so a reused pid or group id, or another
//! launch's process, is never signalled. A process that clears its own environment is not followed.
//!
//! **One supervisor, explicit states.** Each launch has a state file on the host (`supervisor.sh`)
//! that is written only while holding the launch's lock (`flock`):
//! - `starting`: admission began; `claude` may not start yet (its process waits for `admitted`).
//! - `admitted <pid> <start>`: the one process that may start `claude`, named by pid and `/proc` start
//!   time, is allowed to.
//! - `running <pid> <start>`: that process carries the marker, or has exited.
//! - `stopping [<pid> <start>]`: a stop was asked for and is not confirmed yet.
//! - `stopped`: a stop confirmed that no marked process runs and nothing can start.
//! - `done`: `claude` exited and the launch confirmed that nothing of it is left, or what it started was left
//!   running on purpose.
//!
//! The remote shell holds the lock from before `claude` starts until `claude` carries the marker, and
//! again while it stops what `claude` left; a stop (Orrery's, or the host's own) holds it while it marks
//! the launch `stopping` and kills what carries the marker. So a stop never runs while a launch is
//! started but not yet visible, and a launch a stop overtook never starts. `stopped` and `done` are
//! written only on evidence that no marked process runs or can start (after a normal close, below, that
//! `claude` itself does not); otherwise it stays `stopping`,
//! the stop is reported unconfirmed, and the watchdog keeps trying ([`claude_sdk_remote_script`],
//! [`claude_sdk_remote_stop_script`]).
//!
//! **The host stops it by itself.** `claude`'s stdin comes through a relay in the remote shell, which
//! forwards Orrery's lines, drops Orrery's heartbeat ([`CLAUDE_SDK_REMOTE_PING`], every `interval_ms`
//! while the input is between lines), and records a beat for every line it reads. A watchdog, a
//! separate process that forwards nothing, stops the launch as a stop does when no beat is recorded for
//! `timeout_s` (Orrery unreachable, the connection silently gone, or a `claude` that stopped reading so
//! the relay is stuck writing to it), or `grace_s` after the input ended (Orrery closed it, or the
//! connection did). Its deadlines are elapsed time (`/proc/uptime`), not the wall clock. None of this
//! needs a connection back, and the relay and the watchdog end by themselves once the launch is `done`
//! or `stopped`.
//!
//! **A normal close leaves what `claude` started (#1952).** As on Orrery's own machine (#1951), a dev
//! server or a watcher goes on. Orrery says so with a line on the input just before it ends it
//! ([`CLAUDE_SDK_REMOTE_LEAVE`]), which the relay records. Only then does the host end `claude` alone
//! (`orrery_leave`: by its pid and start time, SIGTERM and then SIGKILL). Without that line, every end stops
//! everything: a connection that was lost, a heartbeat that stopped, a session that failed, and a `claude`
//! that ended by itself, which the host cannot tell from one that crashed. A full stop that was already
//! asked for is finished, never weakened. What is left running is no longer watched by anything.
//!
//! **Orrery confirms it.** After every session end Orrery also runs the stop over a new SSH connection
//! and checks that no marked process of the launch runs, or after a normal close that `claude` itself does
//! not ([`ClaudeSdkRemoteLaunch::stop`]). A stop that
//! cannot be confirmed (the host unreachable, the lock not free in time) is not reported as closure: the
//! session's `terminated` fails with reason `remote-cleanup-unconfirmed`, and the host's own heartbeat
//! stop is what remains.
//!
//! What "confirmed" covers is the supervised processes, those that carry the marker: a descendant that
//! drops it from its environment is not one, and an empty scan says nothing about it. A host that
//! crashes is not covered either. A stop that cannot show that no marked process runs and none can start
//! (a state record it cannot read or write included) leaves the launch `stopping` or as it was, and
//! reports it unconfirmed.
//!
//! What does not hold on that machine yet, and so is refused or left out:
//! - The pre-tool hook's qualification (`nativeToolHook: experimental`) is refused on any non-local host
//!   by the session factory, as on the ACP route: the image there is not attested.
//! - Secret references are read only on Orrery's own machine (`claude_sdk_secrets`), so an agent with one
//!   is refused on an SSH host.
//! - The bridge cannot check a call's directory on that machine, so no rule allows a call that runs
//!   there: each is a person's to allow (`remote_workspace` in the bridge), and deny rules and protected
//!   paths apply as everywhere.
//!
//! The environment handed to `claude` is only what the session sets (the agent's own `env`, what Orrery
//! adds, and the SDK's own variables), on top of the remote login shell's. None of the daemon's
//! environment crosses. Withheld names are unset there before `claude` starts.

mod script;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::{ChildProcess, ChildStdin, ProcessExit, process_env};
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Promise, Result, json};
use orrery_contracts::agents::SshTransport;
use orrery_model::{AgentSpec, CLAUDE_SDK_DEFAULT_COMMAND, EnvValue};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{Instant, MissedTickBehavior};

pub use script::{
    ClaudeSdkRemoteScriptOptions, claude_sdk_remote_env_input, claude_sdk_remote_script, claude_sdk_remote_stop_script,
};

use crate::launch::{
    BoundedResult, CLAUDE_SDK_PREFLIGHT_TIMEOUT_MS, ClaudeProbePlace, ClaudeSdkPreflight, Env, RunBounded,
    is_claude_credential_variable, probe_claude, run_bounded,
};
use crate::process::{Launch, SpawnOptions, SpawnRefused, spawn_detached};

/// The line that ends the environment Orrery writes to stdin before `claude` starts.
pub const CLAUDE_SDK_REMOTE_ENV_END: &str = "Orrery-CLAUDE-SDK-ENV-END";
/// Orrery's heartbeat line on `claude`'s input, which the remote relay drops.
pub const CLAUDE_SDK_REMOTE_PING: &str = "Orrery-CLAUDE-SDK-PING";
/// Orrery's line that the end of the input is a normal close, which the remote relay drops too.
pub const CLAUDE_SDK_REMOTE_LEAVE: &str = "Orrery-CLAUDE-SDK-LEAVE";
/// The environment marker every process of a launch carries.
pub const CLAUDE_SDK_LAUNCH_VARIABLE: &str = "ORRERY_CLAUDE_SDK_LAUNCH";
/// How long the stop's own SSH connection may take beyond the host's connect timeout: the lock's wait,
/// the kills, a margin.
const STOP_MARGIN_MS: i64 = 30_000;

/// Exit codes the remote scripts use.
mod exit {
    pub(super) const REFUSED: i64 = 125;
    pub(super) const UNSUPPORTED: i64 = 126;
    pub(super) const MISSING: i64 = 127;
    pub(super) const STOPPED: i64 = 137;
    pub(super) const SURVIVED: i64 = 4;
    pub(super) const BUSY: i64 = 5;
    pub(super) const STATE: i64 = 6;
}

/// The host-side stop when Orrery goes silent: a heartbeat this often, given up after `timeout_s`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaudeSdkRemoteHeartbeat {
    pub interval_ms: u64,
    pub timeout_s: u32,
    /// After the input ends, how long `claude` has to exit before the host stops it.
    pub grace_s: u32,
}

pub const CLAUDE_SDK_REMOTE_HEARTBEAT: ClaudeSdkRemoteHeartbeat = ClaudeSdkRemoteHeartbeat {
    interval_ms: 5_000,
    timeout_s: 30,
    grace_s: 10,
};

/// The remote session's environment: the agent's literal `env` and what Orrery adds, without Claude
/// credential variables Orrery itself would carry (a person's own `env` keeps theirs) and without the
/// withheld names.
pub fn claude_sdk_remote_environment(agent: &AgentSpec, orrery_env: &Env, withheld: &[String]) -> Result<Env> {
    let unset: HashSet<String> = withheld.iter().map(|name| name.to_uppercase()).collect();
    let mut env: Env = orrery_env
        .iter()
        .filter(|(name, _)| !is_claude_credential_variable(name) && !unset.contains(&name.to_uppercase()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    for (name, value) in &agent.env {
        match value {
            EnvValue::String(value) => env.insert(name.clone(), value.clone()),
            EnvValue::SecretRef(_) => {
                return Err(OrreryError::new(
                    ErrorCode::NotSupported,
                    format!(
                        "agent {} takes {name} from a secret reference; with driver: claude-agent-sdk secrets are \
                         read only on Orrery's own machine.",
                        agent.id
                    ),
                )
                .with_details(json!({ "agentId": agent.id, "variable": name })));
            }
        };
    }
    Ok(env)
}

/// A fresh launch token: names this launch's marker and state files on the host.
pub fn claude_sdk_remote_token() -> String {
    orrery_sys::crypto::random_bytes::<16>()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// ssh's own argument list for `script` on `host`: its configuration, then the login shell.
fn ssh_args(host: &dyn SshTransport, script: &str) -> Vec<String> {
    let mut args = host.base_args();
    args.push("--".to_owned());
    args.extend(host.remote_command(script));
    args
}

/// Runs `script` on `host`. ssh itself runs with the daemon's environment (its agent socket, its
/// config); nothing of it is forwarded.
fn ssh_bounded(
    host: &dyn SshTransport,
    script: &str,
    timeout_ms: i64,
    signal: Option<AbortSignal>,
    input: Option<String>,
) -> Promise<BoundedResult> {
    let bounded = RunBounded {
        cwd: ".".to_owned(),
        env: process_env().into_iter().collect(),
        timeout_ms,
        signal,
        input,
    };
    run_bounded(host.ssh_binary(), &ssh_args(host, script), bounded)
}

/// What a stop found: `Ok` once no marked process of the launch runs on the host (or, when what `claude`
/// started is left, once `claude` itself does not), otherwise why it could not be confirmed: the stop's own exit, timeout or cancellation.
pub type ClaudeSdkRemoteStop = Result<(), String>;

fn stopped(r: &BoundedResult) -> ClaudeSdkRemoteStop {
    if r.timed_out {
        return Err("the stop did not answer in time".to_owned());
    }
    if let Some(code) = &r.spawn_error {
        return Err(format!("ssh could not be started ({code})"));
    }
    if let Some(signal) = &r.signal {
        return Err(format!("the stop ended on {signal}"));
    }
    Err(match r.code {
        Some(0) => return Ok(()),
        Some(exit::SURVIVED) => "a process of the launch outlived the kills".to_owned(),
        Some(exit::BUSY) => "the launch's lock was not free in time".to_owned(),
        Some(exit::STATE) => "the launch's state on the host could not be read or written".to_owned(),
        Some(exit::UNSUPPORTED) => "the host lacks bash, /proc or flock".to_owned(),
        Some(255) => "ssh could not reach the host".to_owned(),
        Some(code) => format!("the stop exited with {code}"),
        None => "the stop exited with null".to_owned(),
    })
}

/// Stop the launch `token` on `host` over a connection of its own, bounded.
async fn stop_remote(host: &dyn SshTransport, token: &str, everything: bool) -> ClaudeSdkRemoteStop {
    let script = claude_sdk_remote_stop_script(token, everything).map_err(|error| error.message().to_owned())?;
    let timeout_ms = host.connect_timeout_ms() + STOP_MARGIN_MS;
    stopped(&ssh_bounded(host, &script, timeout_ms, None, None).await)
}

/// The error a session or preflight reports when it cannot confirm the host stopped its launch.
pub fn claude_sdk_remote_cleanup_unconfirmed(agent_id: &str, host_id: &str, reason: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::AgentTransport,
        format!(
            "agent {agent_id}: Orrery could not confirm that Claude Code stopped on host {host_id} ({reason}); the \
             host stops it by itself once Orrery's heartbeat stops arriving"
        ),
    )
    .with_details(json!({
        "agentId": agent_id, "host": host_id, "reason": "remote-cleanup-unconfirmed", "detail": reason,
    }))
}

pub struct ClaudeSdkSshPreflightOptions<'a> {
    pub host: Rc<dyn SshTransport>,
    pub agent: &'a AgentSpec,
    /// The working directory on that machine.
    pub cwd: String,
    /// What Orrery adds to the session's environment.
    pub orrery_env: Env,
    /// Names unset on that machine before `claude` runs.
    pub withheld_env: Vec<String>,
    pub timeout_ms: i64,
    pub signal: Option<AbortSignal>,
}

impl<'a> ClaudeSdkSshPreflightOptions<'a> {
    pub fn new(host: Rc<dyn SshTransport>, agent: &'a AgentSpec, cwd: String) -> Self {
        Self {
            host,
            agent,
            cwd,
            orrery_env: Env::new(),
            withheld_env: Vec::new(),
            timeout_ms: CLAUDE_SDK_PREFLIGHT_TIMEOUT_MS,
            signal: None,
        }
    }
}

/// [`claude_sdk_preflight`](crate::launch::claude_sdk_preflight) for `claude` on an SSH host: its version
/// and whether it is signed in, asked there over the host's SSH configuration, each probe bounded and,
/// when it did not finish, stopped there (a stop that cannot be confirmed fails the preflight). The
/// executable is the agent's `command` as the remote login shell finds it; the environment is the remote
/// one, written to stdin.
pub async fn claude_sdk_ssh_preflight(o: ClaudeSdkSshPreflightOptions<'_>) -> Result<ClaudeSdkPreflight> {
    let ClaudeSdkSshPreflightOptions { host, agent, cwd, .. } = &o;
    let host_id = host.id();
    let env = claude_sdk_remote_environment(agent, &o.orrery_env, &o.withheld_env)?;
    let executable = if agent.command.is_empty() {
        CLAUDE_SDK_DEFAULT_COMMAND
    } else {
        &agent.command
    };
    let run = async |args: &[&str]| {
        let token = claude_sdk_remote_token();
        let script = claude_sdk_remote_script(&ClaudeSdkRemoteScriptOptions {
            agent_id: &agent.id,
            host_id,
            command: executable,
            args: &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
            cwd,
            names: env.keys().map(String::as_str).collect(),
            withheld: &o.withheld_env,
            token: &token,
            heartbeat: None,
        })?;
        let input = Some(claude_sdk_remote_env_input(&env));
        let result = ssh_bounded(&**host, &script, o.timeout_ms, o.signal.clone(), input).await;
        // A probe cut short may still run there; it is stopped before the preflight answers.
        if (result.timed_out || result.aborted || result.over_limit || result.signal.is_some())
            && let Err(reason) = stop_remote(&**host, &token, true).await
        {
            return Err(claude_sdk_remote_cleanup_unconfirmed(&agent.id, host_id, &reason));
        }
        if result.code == Some(exit::UNSUPPORTED) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "agent {}: host {host_id} is not one Orrery runs Claude Code on through the Claude Agent SDK; it \
                     needs Linux, bash as the remote shell, and flock.",
                    agent.id
                ),
            )
            .with_details(json!({ "agentId": agent.id, "host": host_id })));
        }
        Ok(result)
    };
    let place = ClaudeProbePlace {
        on: format!("on host {host_id}"),
        there: format!("on {host_id}"),
    };
    let probe = probe_claude(&agent.id, executable, run, Some(&place), None).await?;
    Ok(ClaudeSdkPreflight {
        executable: executable.to_owned(),
        probe,
        env,
    })
}

/// How one session on a remote host starts and stops its `claude` (`ClaudeSdkSessionOptions::remote`).
#[derive(Clone)]
pub struct ClaudeSdkRemoteLaunch {
    pub host_id: String,
    /// Start `claude`; the environment is written to its stdin before the SDK writes anything.
    pub spawn: Launch,
    /// Whether the end of the input is a normal close, which leaves what `claude` started running there.
    pub leave_on_end: Rc<dyn Fn(bool)>,
    /// Stop `claude` on the host, with `true` also what it started, and confirm it is gone. A confirmed stop is
    /// kept, one of everything for both; a failed one is tried again.
    pub stop: Rc<dyn Fn(bool) -> Promise<ClaudeSdkRemoteStop>>,
}

/// The launch of one session's `claude` on `host`: ssh, in its own process group so a kill reaches it, stdin
/// (with Orrery's heartbeat) and stdout piped for stream-json, stderr dropped; the host owns the launch (see
/// the module comment), and `stop` ends it there.
pub fn claude_sdk_ssh_launch(
    host: Rc<dyn SshTransport>,
    agent_id: &str,
    withheld: Vec<String>,
    heartbeat: ClaudeSdkRemoteHeartbeat,
) -> ClaudeSdkRemoteLaunch {
    let launch = Rc::new(SshLaunch {
        host,
        agent_id: agent_id.to_owned(),
        withheld,
        heartbeat,
        token: claude_sdk_remote_token(),
        leave: Rc::default(),
        everything_stopped: RefCell::new(None),
        claude_stopped: RefCell::new(None),
    });
    ClaudeSdkRemoteLaunch {
        host_id: launch.host.id().to_owned(),
        spawn: Rc::new({
            let launch = launch.clone();
            move |o| launch.spawn(&o)
        }),
        leave_on_end: Rc::new({
            let leave = launch.leave.clone();
            move |on| leave.set(on)
        }),
        stop: Rc::new(move |everything| launch.stop(everything)),
    }
}

struct SshLaunch {
    host: Rc<dyn SshTransport>,
    agent_id: String,
    withheld: Vec<String>,
    heartbeat: ClaudeSdkRemoteHeartbeat,
    token: String,
    leave: Rc<Cell<bool>>,
    /// The stop of everything, and the one of `claude` alone: the one that runs, or the last one that did.
    everything_stopped: RefCell<Option<Promise<ClaudeSdkRemoteStop>>>,
    claude_stopped: RefCell<Option<Promise<ClaudeSdkRemoteStop>>>,
}

impl SshLaunch {
    fn spawn(&self, o: &SpawnOptions) -> Result<ChildProcess, SpawnRefused> {
        let env: Env = o.env.iter().cloned().collect();
        let script = claude_sdk_remote_script(&ClaudeSdkRemoteScriptOptions {
            agent_id: &self.agent_id,
            host_id: self.host.id(),
            command: &o.command,
            args: &o.args,
            cwd: o.cwd.as_deref().unwrap_or_default(),
            names: env.keys().map(String::as_str).collect(),
            withheld: &self.withheld,
            token: &self.token,
            heartbeat: Some(self.heartbeat),
        })
        .map_err(SpawnRefused::Refused)?;
        let child = spawn_detached(self.host.ssh_binary(), &ssh_args(&*self.host, &script))
            .map_err(SpawnRefused::NotStarted)?;
        if let Some(stdin) = child.take_stdin() {
            // First on stdin, ahead of anything the SDK writes.
            let environment = claude_sdk_remote_env_input(&env);
            let relay = with_heartbeat(
                stdin,
                environment,
                self.heartbeat.interval_ms,
                self.leave.clone(),
                child.exited(),
            );
            child.put_stdin(Box::new(relay));
        }
        Ok(child)
    }

    fn stop(self: &Rc<Self>, everything: bool) -> Promise<ClaudeSdkRemoteStop> {
        let kept = |stop: &RefCell<Option<Promise<ClaudeSdkRemoteStop>>>| {
            let stop = stop.borrow();
            stop.clone().filter(|stop| stop.peek().is_none_or(|stop| stop.is_ok()))
        };
        if let Some(kept) = kept(&self.everything_stopped) {
            return kept;
        }
        let own = if everything {
            &self.everything_stopped
        } else {
            &self.claude_stopped
        };
        if let Some(kept) = kept(own) {
            return kept;
        }
        let launch = self.clone();
        let attempt = Promise::spawn(async move { stop_remote(&*launch.host, &launch.token, everything).await });
        *own.borrow_mut() = Some(attempt.clone());
        attempt
    }
}

/// A writer that sends `first`, then forwards the SDK's input to `stdin` and, while it is between lines,
/// adds Orrery's heartbeat, until the input ends or the process exits. When `leave` says so at the end, the
/// line that makes it a normal close goes first.
fn with_heartbeat(
    mut stdin: ChildStdin,
    first: String,
    interval_ms: u64,
    leave: Rc<Cell<bool>>,
    ended: Promise<ProcessExit>,
) -> impl AsyncWrite + Unpin {
    let (writer, mut lines) = tokio::io::duplex(64 * 1024);
    orrery_base::spawn(async move {
        let every = Duration::from_millis(interval_ms.max(1));
        let mut beat = tokio::time::interval_at(Instant::now() + every, every);
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut at_line_start = true;
        let mut buffer = vec![0; 64 * 1024];
        let mut written = write(&mut stdin, first.as_bytes()).await;
        // A failed write ends the relay, and with it the SDK's own writes.
        while written.is_ok() {
            written = tokio::select! {
                biased;
                read = lines.read(&mut buffer) => match read {
                    Ok(read) if read > 0 => {
                        at_line_start = buffer[read - 1] == b'\n';
                        write(&mut stdin, &buffer[..read]).await
                    }
                    // The input ended, so the connection's does too. It may be gone already.
                    _ => {
                        // In the middle of a line it would be part of that line, and the host then stops everything.
                        if leave.get() && at_line_start {
                            let _ = write(&mut stdin, format!("{CLAUDE_SDK_REMOTE_LEAVE}\n").as_bytes()).await;
                        }
                        let _ = stdin.shutdown().await;
                        return;
                    }
                },
                _ = beat.tick(), if at_line_start && !ended.is_settled() => {
                    write(&mut stdin, format!("{CLAUDE_SDK_REMOTE_PING}\n").as_bytes()).await
                }
            };
        }
    });
    writer
}

async fn write(stdin: &mut ChildStdin, bytes: &[u8]) -> std::io::Result<()> {
    stdin.write_all(bytes).await?;
    stdin.flush().await
}
