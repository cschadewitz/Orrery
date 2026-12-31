//! Sandbox host grants on the Claude Agent SDK route (#1150), judged or from a person, and the restart that
//! revokes them.
//!
//! Claude Code keeps a host it was allowed (`SandboxNetworkAccess`) for the rest of its session, whatever
//! Orrery decides later, so Orrery cannot take a grant back by answering differently: it can only end the
//! Claude Code that holds it. With the agent's sandbox on, Claude Code on Orrery's own machine, no role
//! subagents (#1141: a grant is the whole process's, so a role held to stricter rules would share it), and a
//! judge (its `network` class on) or a person to ask ([`claude_sdk_host_grants_on`]):
//!
//! - a host no rule covers may be allowed for the rest of one Claude Code process (the bridge's host grants):
//!   by the judge where a judged rule covers it, otherwise by a person on a card that says so ("Allow for this
//!   Claude session");
//! - every grant is checked against the policy as it is now at every tool call, every ask, before every
//!   prompt, and every [`CLAUDE_SDK_HOST_GRANT_CHECK_MS`] while a turn runs (a command may use the host between
//!   calls); once one no longer holds, or the policy cannot be read, Claude Code and every command it started
//!   are killed, and the live turn fails saying why;
//! - the grant is gone only once that is confirmed ([`confirm_claude_sdk_stopped`]): Claude Code's exit was
//!   observed (the sandbox's proxy, which carries every allowed host, runs in it) and no process is left in its
//!   process group. Anything less, and the session ends with no replacement;
//! - the Orrery session itself goes on ([`ClaudeSdkRestartState::wrap`]): its next prompt (or the prompt whose
//!   check found the grant gone, which was never sent) starts a new Claude Code that resumes the same
//!   transcript, with no grants, under the same session id, the same listeners, the same model and effort, and
//!   the same tool-call telemetry. A restart that fails, or that cannot show the model and effort back as they
//!   were, ends the session; nothing is retried.
//! - live controls (#1144) reach the Claude Code running now. A restart takes the step's live permission mode
//!   and MCP servers turned off back too (a new Claude Code starts in `default` with every server on), with
//!   Claude Code's confirmation, or ends the session. Neither a diagnostics read nor a step's put-back starts a
//!   Claude Code: with none running, the put-back is what the next one starts with; with another one running,
//!   it is set on that one.

mod controls;
mod restarting;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::child_process::Signal;
use orrery_base::{LocalBoxFuture, Promise, Result};
use orrery_contracts::agents::AgentSession;
use orrery_guards::claude_code_options::claude_sandbox_requested;
use tokio::time::Instant;

use self::restarting::RestartingSession;
use crate::process::OwnedClaudeProcess;
pub use crate::session::ClaudeSdkProcessHooks;
use crate::session::ClaudeSdkSessionOptions;
use crate::tool_telemetry::InProcessHookTelemetry;

/// How often a judged host grant is checked again while a turn runs.
pub const CLAUDE_SDK_HOST_GRANT_CHECK_MS: u64 = 2_000;
/// How long a stopped Claude Code and its process group get to be confirmed gone.
pub const CLAUDE_SDK_HOST_GRANT_STOP_MS: u64 = 5_000;
const STOP_POLL_MS: u64 = 25;

/// What a signal-0 probe of a process group finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessGroupFound {
    Alive,
    /// Only on ESRCH.
    Gone,
    Unknown,
}

pub type ProcessGroupProbe = Rc<dyn Fn(u32) -> ProcessGroupFound>;

pub fn probe_process_group(pgid: u32) -> ProcessGroupFound {
    // No process groups there: the probe's ESRCH would say nothing about what Claude started (#1803).
    if cfg!(windows) {
        return ProcessGroupFound::Unknown;
    }
    let Ok(pgid) = i32::try_from(pgid) else {
        return ProcessGroupFound::Unknown;
    };
    match orrery_sys::process::kill(-pgid, 0) {
        Ok(()) => ProcessGroupFound::Alive,
        Err(error) if error.is("ESRCH") => ProcessGroupFound::Gone,
        // EPERM (a member Orrery may not signal) or anything else proves nothing.
        Err(_) => ProcessGroupFound::Unknown,
    }
}

pub struct ConfirmClaudeSdkStopped {
    pub pid: Option<u32>,
    pub exited: Promise<()>,
    pub kill: Rc<dyn Fn()>,
    pub probe: ProcessGroupProbe,
    pub timeout_ms: u64,
    pub poll_ms: u64,
}

impl ConfirmClaudeSdkStopped {
    pub fn new(pid: Option<u32>, exited: Promise<()>, kill: Rc<dyn Fn()>) -> Self {
        Self {
            pid,
            exited,
            kill,
            probe: Rc::new(probe_process_group),
            timeout_ms: CLAUDE_SDK_HOST_GRANT_STOP_MS,
            poll_ms: STOP_POLL_MS,
        }
    }

    pub(crate) fn of(process: &Rc<OwnedClaudeProcess>) -> Self {
        let killed = process.clone();
        Self::new(
            process.pid(),
            process.exited(),
            Rc::new(move || killed.kill_group(Signal::KILL)),
        )
    }
}

/// Whether the Claude Code that held a host grant is confirmed stopped: its exit observed in time, then its
/// process group empty (killed again while anything is left in it). A group Orrery cannot probe, a pid it never
/// had, or a deadline passed is not confirmation.
pub async fn confirm_claude_sdk_stopped(o: ConfirmClaudeSdkStopped) -> bool {
    let deadline = Instant::now() + Duration::from_millis(o.timeout_ms);
    let Some(pid) = o.pid else { return false };
    if tokio::time::timeout_at(deadline, o.exited).await.is_err() {
        return false;
    }
    loop {
        match (o.probe)(pid) {
            ProcessGroupFound::Gone => return true,
            ProcessGroupFound::Unknown => return false,
            ProcessGroupFound::Alive if Instant::now() >= deadline => return false,
            ProcessGroupFound::Alive => {}
        }
        (o.kill)();
        tokio::time::sleep(Duration::from_millis(o.poll_ms)).await;
    }
}

/// Whether this session may grant sandbox hosts (#1150): the judge (its `network` class on) or a person (an
/// answerer is wired) can be asked, and no role subagent shares the process; see the module comment. Never on
/// Windows, where Orrery cannot confirm that everything Claude started is gone (#1803); the command sandbox
/// these grants belong to is refused there too.
pub fn claude_sdk_host_grants_on(o: &ClaudeSdkSessionOptions) -> bool {
    let judge = o.judge_permission.is_some() && o.judge_kinds.network.is_some();
    cfg!(not(windows))
        && claude_sandbox_requested(o.agent.claude_code.as_ref())
        && o.remote.is_none()
        // A grant is Claude Code's whole process's, and a command's later connections are no new asks: a role
        // subagent (#1141) held to stricter rules would share it unasked. None then.
        && o.subagents.is_empty()
        && (judge || o.ask_permission.is_some())
}

/// Starts the next Claude Code of a session, on the same transcript.
pub type ReopenClaudeSdkSession =
    Rc<dyn Fn(ClaudeSdkProcessHooks) -> LocalBoxFuture<'static, Result<Rc<dyn AgentSession>>>>;

/// What every Claude Code process of one restarting session shares.
pub struct ClaudeSdkRestartState {
    telemetry: Option<InProcessHookTelemetry>,
    grants: Rc<Grants>,
}

/// Whether the running process was stopped for a grant.
struct Grants {
    /// Set when it was; cleared when the next one starts.
    revoked: Cell<bool>,
    /// Whether that stop was confirmed: no replacement starts until it is.
    stopped: RefCell<Promise<bool>>,
}

impl Grants {
    fn stopped(&self) -> Promise<bool> {
        self.stopped.borrow().clone()
    }
}

impl ClaudeSdkRestartState {
    pub fn new(keep_telemetry: bool) -> Self {
        Self {
            telemetry: keep_telemetry.then(InProcessHookTelemetry::default),
            grants: Rc::new(Grants {
                revoked: Cell::default(),
                stopped: RefCell::new(Promise::resolved(false)),
            }),
        }
    }

    pub fn hooks(&self) -> ClaudeSdkProcessHooks {
        let grants = self.grants.clone();
        ClaudeSdkProcessHooks {
            session_id: None,
            telemetry: self.telemetry.clone(),
            on_host_grant_revoked: Some(Rc::new(move |confirmed| {
                grants.revoked.set(true);
                grants.stopped.replace(confirmed);
            })),
        }
    }

    /// Wraps the first process's session; `reopen` starts the next on the same transcript.
    pub fn wrap(&self, first: Rc<dyn AgentSession>, reopen: ReopenClaudeSdkSession) -> Rc<dyn AgentSession> {
        let hooks = ClaudeSdkProcessHooks {
            session_id: Some(first.id().to_owned()),
            ..self.hooks()
        };
        Rc::new(RestartingSession::new(
            first,
            Rc::new(move || reopen(hooks.clone())),
            self.telemetry.clone(),
            self.grants.clone(),
        ))
    }
}
