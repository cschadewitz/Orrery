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
//! - `done`: `claude` exited and the launch confirmed that nothing of it is left.
//!
//! The remote shell holds the lock from before `claude` starts until `claude` carries the marker, and
//! again while it stops what `claude` left; a stop (Orrery's, or the host's own) holds it while it marks
//! the launch `stopping` and kills what carries the marker. So a stop never runs while a launch is
//! started but not yet visible, and a launch a stop overtook never starts. `stopped` and `done` are
//! written only on evidence that no marked process runs or can start; otherwise it stays `stopping`,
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
//! **Orrery confirms it.** After every session end Orrery also runs the stop over a new SSH connection
//! and checks that no marked process of the launch runs ([`ClaudeSdkRemoteLaunch::stop`]). A stop that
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

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::{
    ChildParts, ChildProcess, ChildStdin, ProcessExit, SpawnOptions as ChildOptions, Stdio, process_env,
};
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Promise, Result, json};
use orrery_hosts::ssh_host::SshHost;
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
use crate::process::{SpawnOptions, SpawnRefused};

/// The line that ends the environment Orrery writes to stdin before `claude` starts.
pub const CLAUDE_SDK_REMOTE_ENV_END: &str = "Orrery-CLAUDE-SDK-ENV-END";
/// Orrery's heartbeat line on `claude`'s input, which the remote relay drops.
pub const CLAUDE_SDK_REMOTE_PING: &str = "Orrery-CLAUDE-SDK-PING";
/// The environment marker every process of a launch carries.
pub const CLAUDE_SDK_LAUNCH_VARIABLE: &str = "ORRERY_CLAUDE_SDK_LAUNCH";
/// How long the stop's own SSH connection may take beyond the host's connect timeout: the lock's wait,
/// the kills, a margin.
const STOP_MARGIN_MS: i64 = 30_000;

/// Exit codes the remote scripts use.
mod exit {
    pub(super) const REFUSED: i32 = 125;
    pub(super) const UNSUPPORTED: i32 = 126;
    pub(super) const MISSING: i32 = 127;
    pub(super) const STOPPED: i32 = 137;
    pub(super) const SURVIVED: i32 = 4;
    pub(super) const BUSY: i32 = 5;
    pub(super) const STATE: i32 = 6;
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
fn ssh_args(host: &SshHost, script: &str) -> Vec<String> {
    let mut args = host.base_args();
    args.push("--".to_owned());
    args.extend(host.remote_command(script));
    args
}

/// Runs `script` on `host`. ssh itself runs with the daemon's environment (its agent socket, its
/// config); nothing of it is forwarded.
fn ssh_bounded(
    host: &SshHost,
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
    run_bounded(&host.ssh_spec().ssh_binary, &ssh_args(host, script), bounded)
}

/// What a stop found: `Ok` once no marked process of the launch runs on the host, otherwise why it
/// could not be confirmed: the stop's own exit, timeout or cancellation.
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
async fn stop_remote(host: &SshHost, token: &str) -> ClaudeSdkRemoteStop {
    let script = claude_sdk_remote_stop_script(token).map_err(|error| error.message().to_owned())?;
    let timeout_ms = host.ssh_spec().connect_timeout_ms + STOP_MARGIN_MS;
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
    pub host: Rc<SshHost>,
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
    pub fn new(host: Rc<SshHost>, agent: &'a AgentSpec, cwd: String) -> Self {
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
    use orrery_contracts::agents::AgentHost;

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
        let result = ssh_bounded(host, &script, o.timeout_ms, o.signal.clone(), input).await;
        // A probe cut short may still run there; it is stopped before the preflight answers.
        if (result.timed_out || result.aborted || result.over_limit || result.signal.is_some())
            && let Err(reason) = stop_remote(host, &token).await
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
/// ssh runs in its own process group so a kill reaches it, stdin (with Orrery's heartbeat) and stdout
/// piped for stream-json, stderr dropped; the host owns the launch (see the module comment), and
/// [`stop`](Self::stop) ends it there.
#[derive(Clone)]
pub struct ClaudeSdkRemoteLaunch(Rc<Launch>);

struct Launch {
    host: Rc<SshHost>,
    agent_id: String,
    withheld: Vec<String>,
    heartbeat: ClaudeSdkRemoteHeartbeat,
    token: String,
    /// The stop that runs, or the one that was confirmed.
    stop: RefCell<Option<Promise<ClaudeSdkRemoteStop>>>,
}

/// The launch of one session's `claude` on `host`.
pub fn claude_sdk_ssh_launch(
    host: Rc<SshHost>,
    agent_id: &str,
    withheld: Vec<String>,
    heartbeat: ClaudeSdkRemoteHeartbeat,
) -> ClaudeSdkRemoteLaunch {
    ClaudeSdkRemoteLaunch(Rc::new(Launch {
        host,
        agent_id: agent_id.to_owned(),
        withheld,
        heartbeat,
        token: claude_sdk_remote_token(),
        stop: RefCell::new(None),
    }))
}

impl ClaudeSdkRemoteLaunch {
    pub fn host_id(&self) -> &str {
        self.0.host.ssh_spec().id.as_str()
    }

    /// Start `claude`; the environment is written to its stdin before the SDK writes anything.
    pub fn spawn(&self, o: &SpawnOptions) -> Result<ChildProcess, SpawnRefused> {
        let Launch { host, heartbeat, .. } = &*self.0;
        let env: Env = o.env.iter().cloned().collect();
        let script = claude_sdk_remote_script(&ClaudeSdkRemoteScriptOptions {
            agent_id: &self.0.agent_id,
            host_id: self.host_id(),
            command: &o.command,
            args: &o.args,
            cwd: o.cwd.as_deref().unwrap_or_default(),
            names: env.keys().map(String::as_str).collect(),
            withheld: &self.0.withheld,
            token: &self.0.token,
            heartbeat: Some(*heartbeat),
        })
        .map_err(SpawnRefused::Refused)?;
        let child = ChildProcess::spawn(
            &host.ssh_spec().ssh_binary,
            &ssh_args(host, &script),
            &ChildOptions {
                stderr: Stdio::Ignore,
                detached: true,
                windows_hide: true,
                ..ChildOptions::default()
            },
        )
        .map_err(SpawnRefused::NotStarted)?;
        // First on stdin, ahead of anything the SDK writes.
        let environment = claude_sdk_remote_env_input(&env);
        let stdin = child.take_stdin();
        Ok(ChildProcess::from_parts(ChildParts {
            pid: child.pid(),
            stdin: stdin.map(|stdin| {
                Box::new(with_heartbeat(
                    stdin,
                    environment,
                    heartbeat.interval_ms,
                    child.exited(),
                )) as ChildStdin
            }),
            stdout: child.take_stdout(),
            stderr: None,
            exited: child.exited(),
            kill: Box::new(move |signal| child.kill(signal)),
        }))
    }

    /// Stop what this launch started on the host and confirm it is gone. A confirmed stop is kept; a
    /// failed one is tried again.
    pub fn stop(&self) -> Promise<ClaudeSdkRemoteStop> {
        let mut stop = self.0.stop.borrow_mut();
        let kept = stop.as_ref().filter(|stop| stop.peek().is_none_or(|stop| stop.is_ok()));
        if let Some(kept) = kept {
            return kept.clone();
        }
        let launch = self.0.clone();
        let attempt = Promise::spawn(async move { stop_remote(&launch.host, &launch.token).await });
        *stop = Some(attempt.clone());
        attempt
    }
}

/// A writer that sends `first`, then forwards the SDK's input to `stdin` and, while it is between lines,
/// adds Orrery's heartbeat, until the input ends or the process exits.
fn with_heartbeat(
    mut stdin: ChildStdin,
    first: String,
    interval_ms: u64,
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
