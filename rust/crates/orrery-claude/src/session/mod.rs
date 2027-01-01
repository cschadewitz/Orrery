//! The Claude Agent SDK session driver (#1120, tracking #1153).
//!
//! One Orrery session is one streaming-input `query()` of the Claude Agent SDK, which runs the person's own
//! `claude` (already resolved and checked by `claude_sdk_preflight`, #1118) with `--input-format
//! stream-json`. Orrery owns that process: it is started here ([`process`](crate::process)), in its own
//! process group. Closing the session ends Claude Code itself and leaves what it started (#1951); a stuck or
//! failed session, or a revoked host grant, ends the whole group.
//!
//! - **Turns.** `prompt` sends one user message and settles on the turn's `result` message. `cancel` (or the
//!   prompt's signal or timeout) asks the SDK to `interrupt()`; a turn that still has not ended
//!   `cancel_grace_ms` later is failed and Claude Code's whole process group stopped.
//! - **Updates.** Assistant text and thinking blocks, tool uses, tool results and `TodoWrite` plans are
//!   mapped to the ACP session updates every other Orrery session reports.
//! - **Model and effort.** The models Claude Code lists at `initialize` become a `model` option
//!   (`setModel`), and a model's effort levels an `effort` option (`applyFlagSettings`), so a run's model
//!   selection (#187) reaches Claude.
//! - **Fixed setup.** No settings files unless the agent's `claudeCode.settingSources` lists some
//!   (`claude_sdk_setting_options`, #1126), with Claude Code's sandbox when it says `sandbox: on` (#1134);
//!   no MCP servers but Orrery's relayed ones, Claude Code's own system prompt, permission mode `default`.
//! - **Resume (#1121).** Claude Code keeps each session's transcript where it always does (its own config
//!   directory), under the id Orrery chose for it, which is the session's `acp_session_id`.
//!   `resume_session_id` opens that transcript again (`resume`), with the same guarantees as the ACP route's
//!   `session/load`: when recovery is required a failed or timed-out resume is refused and no fresh session
//!   is opened; otherwise it falls back to a fresh session and `on_session_continuity` says so. Only a UUID
//!   is passed on: Claude Code would also resume a session by its title, which Orrery never asks for.
//! - **Live controls (#1144).** `live_controls` switches the model (in a running turn too), the permission
//!   mode (`default` or `plan` only), stops a background task and reconnects or turns off one of Orrery's
//!   MCP servers, and reports what Claude Code says about the session. A model switch is refused while
//!   Claude Code's offer to retry a flagged turn is open or picked (#1135), so the retry stays the one a
//!   person was shown.
//! - **Forks (#1140).** `fork` opens a new session that branches an earlier one: Claude Code copies its
//!   transcript, up to and including the chain entry `fork.at` when given, under a new id of Orrery's
//!   choosing (`forkSession`, `resumeSessionAt`), so the source and every fork share the history up to that
//!   point and diverge after it. A fork never works in the source's workspace: one whose `cwd` or extra
//!   directories overlap any directory the source could write to (`fork.source_cwd`,
//!   `fork.source_additional_directories`), or any of them unverifiable on disk, is refused before anything
//!   starts. A fork is always a required recovery: one Claude Code cannot open is refused, never turned into
//!   a fresh session that silently lost the shared history. `fork_point` (on the session and on each turn's
//!   result) is the chain entry a later fork from that point names.
//! - **Typed results (#1137).** A session opened with `output_schema` passes it as Claude Code's
//!   `outputFormat`, which Claude Code takes only at start: every turn of that session ends with an answer of
//!   that shape (`TurnResult::final_answer`), and a prompt for another shape is refused.
//! - **Role subagents (#1141).** `subagents` defines Orrery roles as Claude Code subagents (its `agents`
//!   option): each has its own prompt, tools and model, and every tool call one of them makes is held to its
//!   role's rules as well as the session agent's (`permission_bridge`), and asked about under the role's
//!   name. `SessionSubagents` lists those started and stops one (Claude Code's `stopTask`), leaving the turn
//!   that started it running.
//! - **Tool-only (#1904).** `tool_only` opens Claude Code with no built-in tools and only the given
//!   in-process servers, checks every turn's `system/init` and denies any other tool per call; such a session
//!   reports `own_tools_none` ([`tool_only`](crate::tool_only)).
//! - **Tools (#1122).** Every tool call is decided by Orrery's permission policy, its people and the run's
//!   answerer, in a `PreToolUse` hook and in `canUseTool` (`permission_bridge`). An allow is for one call
//!   only: Claude is never told to remember it.
//! - **Prewarmed processes (#1143).** With `spares`, a session that may use one claims a parked Claude Code
//!   ([`prewarm`](crate::prewarm)); one that cannot serve it is let go, and the session starts its own.
//!
//! Nothing Claude prints reaches an Orrery error: the CLI's output is untrusted, and its stderr is not read
//! at all.

mod checks;
mod controls;
mod events;
mod file_rewinds;
mod handle;
mod live;
mod messages;
mod open;
mod redacted;
mod settings;
mod stopping;
mod turns;
mod wiring;

use std::rc::Rc;

use orrery_base::{
    AbortSignal, Clock, ErrorCode, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result, finish, json,
};
use orrery_contracts::agents::{
    AgentHost, AgentOwnMemoryMode, AgentSession, AgentSpec, AskElicitation, AskPermission, ContextRecoveryReason,
    ForkSession, JudgeKinds, JudgePermission, LocalMcpServer, OpenSessionSubagent, PermissionInfo, ProtectedPaths,
    RecordFsOperation, SessionContinuity, SessionContinuityMode, SessionContinuityReason, ToolHooks,
    context_recovery_failure, startup_termination, with_startup_termination,
};
use orrery_guards::claude_code_options::{
    ClaudeSdkSettingsWhere, claude_sandbox_availability, claude_sandbox_requested, claude_sdk_setting_options,
};
use orrery_guards::judged_lane::ReloadPolicy;
use orrery_mcp::RelayedMcpServer;
use orrery_sys::os;

pub use self::checks::{claude_sdk_dirs_overlap, claude_sdk_ssh_from_windows_unsupported};
pub use self::messages::{claude_content, session_updates};
pub use self::open::ClaudeSdkProcessHooks;
use self::open::{Start, open_process};
use crate::adapter::ClaudeAdapterProgram;
use crate::attestation::{AttestClaudeSdkRuntimeOptions, ClaudeSdkRuntimeAttestation, ClaudeSdkVerifiedPair};
use crate::host_grants::{ClaudeSdkRestartState, claude_sdk_host_grants_on};
use crate::launch::ClaudeSdkPreflight;
use crate::prewarm::ClaudeSdkSparePool;
use crate::refusal_fallback::ClaudeSdkFallbackOfferSetting;
use crate::remote::ClaudeSdkRemoteLaunch;
use crate::tool_only::ClaudeSdkToolOnly;

pub const CLAUDE_SDK_STARTUP_TIMEOUT_MS: u64 = 30_000;
pub const CLAUDE_SDK_EXIT_GRACE_MS: u64 = 5_000;

/// Replaces how the child is attested (tests).
pub type Attest = Rc<dyn Fn(AttestClaudeSdkRuntimeOptions) -> LocalBoxFuture<'static, ClaudeSdkRuntimeAttestation>>;

/// Which Claude Code a session runs (#1124), attested from Orrery's own side once it has answered
/// `initialize`.
#[derive(Clone, Default)]
pub struct ClaudeSdkSessionAttestation {
    /// The session is refused, before any work, unless the image is the one pinned for this SDK and Claude
    /// Code version; otherwise a mismatch is only logged.
    pub required: bool,
    /// Replaces the pinned pairs (tests).
    pub pairs: Option<Vec<ClaudeSdkVerifiedPair>>,
    /// Receives the outcome.
    pub on_result: Option<Rc<dyn Fn(&ClaudeSdkRuntimeAttestation)>>,
    pub attest: Option<Attest>,
}

/// How a session that answers one question starts (`ClaudeSdkSessionOptions::one_question`).
#[derive(Clone)]
pub struct ClaudeSdkOneQuestion {
    pub system_prompt: String,
    /// Told the model behind each main-loop answer, as Claude Code names it (never an alias).
    pub on_model: Option<Rc<dyn Fn(&str)>>,
}

/// The prewarmed processes a session may take from (`ClaudeSdkSessionOptions::spares`).
#[derive(Clone)]
pub struct ClaudeSdkSpares {
    pub pool: ClaudeSdkSparePool,
    pub count: i64,
}

/// What a Claude session is opened with. Make one with [`ClaudeSdkSessionOptions::new`] and set what the
/// caller needs; everything else is off.
#[derive(Clone)]
pub struct ClaudeSdkSessionOptions {
    /// The Node process that holds the SDK.
    pub program: ClaudeAdapterProgram,
    pub agent: AgentSpec,
    pub host_id: String,
    pub cwd: String,
    /// What `claude_sdk_preflight` found: the executable to run and the environment to run it with.
    pub preflight: ClaudeSdkPreflight,
    /// In-turn steering (#1854; experimental `peer-collaboration`): `steer` hands text to the running turn at
    /// its next main-thread tool boundary, through Orrery's own `PostToolUse` hook (`additionalContext`),
    /// never as a second prompt. A turn that ends with no further tool call takes none of it. Claude Code
    /// does not say whether a hook's added context reached the model, and nothing it sends afterwards is
    /// tied to that output, so text the hook handed over is `unknown`, never `steered`: a peer batch comes
    /// back as a possible repeat.
    pub live_steer: bool,
    /// Orrery's peer tools (#376; experimental `peer-collaboration`): the engine's `orrery-peers` server,
    /// served on the in-process `orrery` server (`mcp__orrery__peer_send`, …), so they work on an SSH host
    /// too. A session with them never takes a prewarmed spare. Not beside role subagents, whose calls Orrery
    /// cannot yet hold to their role's rules: `served_local_mcp_servers` then says it got none. Each call is
    /// decided by Orrery's policy as on the ACP relay (`authorize_peer_tool`).
    pub peer_tools: Option<Rc<dyn LocalMcpServer>>,
    /// Orrery's project memory tools (#1815), those the owner opted in to (`in_process_memory_server`),
    /// served on the in-process `orrery` server like the peer tools and under the same limits: such a
    /// session never takes a prewarmed spare, and one with role subagents, or a tool-only one, goes without
    /// them.
    pub memory_tools: Option<Rc<dyn LocalMcpServer>>,
    /// Where this machine's running Claude Codes are recorded, spares included, so that a daemon starting after
    /// a crash can stop the ones left (#1953, `stop_left_claude_code`). `None`: none is recorded.
    pub launches_dir: Option<String>,
    pub runtime_attestation: ClaudeSdkSessionAttestation,
    /// Claude Code on another machine (#1130): how its process is started there and stopped there (over SSH,
    /// `claude_sdk_ssh_launch`) instead of as Orrery's own child. Its image is not attested (so
    /// `runtime_attestation.required` is refused with it), no call it makes is taken to run inside the
    /// workspace (`remote_workspace` in the bridge), and the session counts as closed only once the remote
    /// stop has run.
    pub remote: Option<ClaudeSdkRemoteLaunch>,
    /// Orrery's own files, which no rule opens to a tool call (C4-01).
    pub protected_paths: Option<ProtectedPaths>,
    /// Permission sidecars layered under the agent's configured rules, read again for every call.
    pub permission_files: Vec<String>,
    /// Reads the effective policy; the agent's rules over `permission_files` when left out (tests replace it).
    pub load_policy: Option<ReloadPolicy>,
    /// The run's answerer for a call Orrery's policy asks about; absent, such a call is denied.
    pub ask_permission: Option<AskPermission>,
    /// Puts Claude's question (`AskUserQuestion`) to a person (#1135). Absent, Claude's questions are refused
    /// unasked.
    pub ask_elicitation: Option<AskElicitation>,
    /// Claude Code's auto memory under project memory (#1399, #1585): set to this in the settings layer
    /// Orrery passes (Claude Code's `--settings`), as on the ACP route, and recorded on the session
    /// (`own_memory`). Absent (project memory off), Claude Code starts as it ships.
    pub own_memory: Option<AgentOwnMemoryMode>,
    /// The agent's setting for Claude Code's offers to retry a flagged turn on another model (#1135,
    /// `refusal_fallback`). Absent, or off, no offer is taken and a flagged turn ends with the refusal.
    pub model_fallback_offer: Option<Rc<dyn ClaudeSdkFallbackOfferSetting>>,
    /// A typed step result (#1137): the JSON Schema every turn's final answer must match, given to Claude
    /// Code as the query's `outputFormat`. Claude Code takes it only when it starts, so a session has one for
    /// its whole life: it reports `structured_output` and takes only prompts that ask for this same schema.
    /// Absent, it takes only prompts that ask for none.
    pub output_schema: Option<JsonObject>,
    /// The plain-language rule judge prepared for this session (#701), and its experimental classes (#1146,
    /// #1147), as on the ACP route: see the bridge's options. With `orrery_read`, it also judges the reads
    /// Orrery performs itself (#1148). Omitted, no judge is asked.
    pub judge_permission: Option<JudgePermission>,
    pub judge_kinds: JudgeKinds,
    /// The owner's `tool.pre` and `permission.request` hooks (#1939): see the bridge's options.
    pub tool_hooks: Option<Rc<dyn ToolHooks>>,
    /// Where the session's prompts come from, when not from this daemon (#1152): see the bridge's.
    pub incoming_prompts: Option<&'static str>,
    /// Each permission decision, for the run log.
    pub on_permission: Option<Rc<dyn Fn(PermissionInfo)>>,
    /// Claude Code's file checkpoints (#1139, `claudeCode.fileCheckpoints: on`): Claude Code copies each file
    /// before its edit tools change it, a turn's message carries the id its caller chose
    /// (`PromptOptions::file_checkpoint`), and the session offers `file_checkpoints` to wind back to it.
    pub file_checkpoints: bool,
    /// The `acp_session_id` of an earlier session to continue (#1121). Explicit opt-in only.
    pub resume_session_id: Option<String>,
    /// Refuse to open at all unless `resume_session_id` is resumed; never fall back to a fresh session.
    pub require_context_recovery: bool,
    /// Branch an earlier session instead of starting a new one (#1140): see the module comment. Not with
    /// `resume_session_id`, and not on another machine (`remote`).
    pub fork: Option<ForkSession>,
    /// Orrery roles defined as Claude subagents (#1141): see the module comment.
    pub subagents: Vec<OpenSessionSubagent>,
    /// Whether the session continued an earlier one, told once it is open.
    pub on_session_continuity: Option<Rc<dyn Fn(SessionContinuity)>>,
    /// More directories Claude may work in beside `cwd` (Claude Code's `additionalDirectories`).
    pub additional_directories: Vec<String>,
    /// The values the agent's secret references were delivered (`claude_sdk_secrets`, #1126): taken out of
    /// everything this session logs or fails with. Never logged or shown.
    pub secret_values: Vec<String>,
    /// The agent's MCP servers, their secrets filled in (#1125). Orrery runs each one itself through its MCP
    /// relay, on `host`, and Claude is given only an in-process SDK server by that name.
    pub mcp_servers: Vec<RelayedMcpServer>,
    /// Where Orrery runs the MCP servers: the session's own host (Orrery's machine).
    pub host: Option<Rc<dyn AgentHost>>,
    /// A session with no tools of its own (#1904, `tool_only`): Claude Code starts with no built-in tools, no
    /// settings files, plugins or subagents, and these servers as its only tools. Anything that would add a
    /// tool is refused before anything starts; the session reports `own_tools_none`.
    pub tool_only: Option<ClaudeSdkToolOnly>,
    /// A tool-only session opened to answer one question (`orrery_acp::ask_agent`): Claude Code runs with
    /// this system prompt in place of its own and keeps no transcript. Refused without `tool_only`.
    pub one_question: Option<ClaudeSdkOneQuestion>,
    /// Orrery reads Claude's files itself (#1142, the agent's `claudeCode.read: orrery`): Claude Code's `Read`
    /// is taken away and its name points at Orrery's `read_file` (`orrery_tools`), which `host` performs bound
    /// to the file it decided. Refused for a session on another machine.
    pub orrery_read: bool,
    /// The engine's durable record of Orrery's own file executor (#703), as on the ACP route: each read Orrery
    /// performs is recorded before its I/O and its outcome after. Required with `orrery_read`.
    pub record_fs_operation: Option<RecordFsOperation>,
    /// Variables of Orrery's environment kept from Claude, and so from its MCP servers.
    pub withheld_env: Vec<String>,
    /// The in-process hook records one line per decided call (#1123), which the session offers as
    /// `hook_telemetry` for the engine to store (`diagnostics.toolCalls: keep`).
    pub tool_call_telemetry: bool,
    /// Prewarmed Claude Code processes (#1143, `prewarm`): with `count` above 0 a session that may use one
    /// claims a spare from `pool` when one is parked, and the pool is topped up to `count` once the session is
    /// open. Absent or 0, every session starts its own process.
    pub spares: Option<ClaudeSdkSpares>,
    /// Aborts the open while it is starting.
    pub signal: AbortSignal,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    /// How long `claude` has to answer the SDK's `initialize`.
    pub startup_timeout_ms: u64,
    /// How long a turn has to end after an interrupt. Default: the agent's `cancel_grace_ms`.
    pub cancel_grace_ms: Option<i64>,
    /// How long `claude` has to exit after its input ends before it is stopped: SIGTERM, then SIGKILL, or its
    /// whole process group SIGKILLed when the stop takes the group.
    pub exit_grace_ms: u64,
}

impl ClaudeSdkSessionOptions {
    pub fn new(
        program: ClaudeAdapterProgram,
        agent: AgentSpec,
        host_id: impl Into<String>,
        cwd: impl Into<String>,
        preflight: ClaudeSdkPreflight,
    ) -> Self {
        Self {
            program,
            agent,
            host_id: host_id.into(),
            cwd: cwd.into(),
            preflight,
            live_steer: false,
            peer_tools: None,
            memory_tools: None,
            launches_dir: None,
            runtime_attestation: ClaudeSdkSessionAttestation::default(),
            remote: None,
            protected_paths: None,
            permission_files: Vec::new(),
            load_policy: None,
            ask_permission: None,
            ask_elicitation: None,
            own_memory: None,
            model_fallback_offer: None,
            output_schema: None,
            judge_permission: None,
            judge_kinds: JudgeKinds::default(),
            tool_hooks: None,
            incoming_prompts: None,
            on_permission: None,
            file_checkpoints: false,
            resume_session_id: None,
            require_context_recovery: false,
            fork: None,
            subagents: Vec::new(),
            on_session_continuity: None,
            additional_directories: Vec::new(),
            secret_values: Vec::new(),
            mcp_servers: Vec::new(),
            host: None,
            tool_only: None,
            one_question: None,
            orrery_read: false,
            record_fs_operation: None,
            withheld_env: Vec::new(),
            tool_call_telemetry: false,
            spares: None,
            signal: AbortSignal::never(),
            logger: orrery_base::silent_logger(),
            clock: orrery_base::system_clock(),
            startup_timeout_ms: CLAUDE_SDK_STARTUP_TIMEOUT_MS,
            cancel_grace_ms: None,
            exit_grace_ms: CLAUDE_SDK_EXIT_GRACE_MS,
        }
    }

    /// The host level's settings, or why Orrery cannot enforce the agent's as written.
    fn setting_options(&self) -> Result<orrery_guards::claude_code_options::ClaudeSdkSettingOptions> {
        claude_sdk_setting_options(
            self.agent.claude_code.as_ref(),
            self.protected_paths.as_ref(),
            ClaudeSdkSettingsWhere {
                remote: self.remote.is_some(),
                // With judged sandbox host grants (#1150) Claude Code must ask about hosts.
                host_asks: claude_sdk_host_grants_on(self),
            },
        )
    }
}

/// Open a session that runs Claude through the Claude Agent SDK, continuing one when asked (#1121). With
/// `secret_values` (#1126), as on the ACP route, every error the open or a later call fails with and
/// everything the session logs has those values taken out, so a caller can return or write it as it is.
pub async fn open_claude_sdk_session(options: ClaudeSdkSessionOptions) -> Result<Rc<dyn AgentSession>> {
    // The open runs to its end whatever becomes of its caller, as every process it starts must be ended.
    finish(redacted::open(options)).await
}

async fn open_continuing(options: ClaudeSdkSessionOptions) -> Result<Rc<dyn AgentSession>> {
    let o = Rc::new(options);
    // Checked before anything starts: a config Orrery cannot enforce as written is refused.
    o.setting_options()?;
    check_sandbox(&o)?;
    if let Some(fork) = &o.fork {
        checks::check_fork(&o, fork)?;
    }
    let resume = o
        .resume_session_id
        .as_ref()
        .filter(|id| !orrery_js::string::trim(id).is_empty());
    // A fork is always a required recovery: without the shared history it is not a fork.
    let required = o.require_context_recovery || o.fork.is_some();
    let start = match (&o.fork, resume) {
        (Some(fork), _) => Some(Start::Fork(fork.clone())),
        (None, Some(id)) => Some(Start::Resume(id.clone())),
        (None, None) if required => {
            return Err(context_recovery_failure(ContextRecoveryReason::MissingSessionId));
        }
        (None, None) => None,
    };
    let restarts = claude_sdk_host_grants_on(&o).then(|| ClaudeSdkRestartState::new(o.tool_call_telemetry));
    let hooks = || restarts.as_ref().map(ClaudeSdkRestartState::hooks).unwrap_or_default();

    let mut reason = SessionContinuityReason::New;
    if let Some(start) = start {
        // Claude Code would also resume a session by its title, which Orrery never asks for.
        if start.names_a_session() {
            let failure = match open_process(&o, start, hooks()).await {
                Ok(session) => {
                    let loaded = SessionContinuity {
                        mode: SessionContinuityMode::Loaded,
                        reason: SessionContinuityReason::LoadSupported,
                    };
                    return Ok(opened(&o, session, restarts, loaded));
                }
                Err(failure) => failure,
            };
            // A cancelled open, or one refused before Claude Code started, is the open's own failure.
            if failure.is(ErrorCode::Cancelled) || failure.is(ErrorCode::NotSupported) {
                return Err(failure);
            }
            let exit = startup_termination(&failure).unwrap_or_else(|| Promise::resolved(Ok(())));
            if required {
                let timed_out = failure.detail("startup") == Some(&json!("timeout"));
                let reason = if timed_out {
                    ContextRecoveryReason::LoadTimeout
                } else {
                    ContextRecoveryReason::LoadFailed
                };
                return Err(with_startup_termination(context_recovery_failure(reason), exit));
            }
            // One Claude Code at a time: the fresh one starts once the refused one is gone.
            let _ = exit.await;
        } else if required {
            return Err(context_recovery_failure(ContextRecoveryReason::LoadFailed));
        }
        reason = SessionContinuityReason::LoadFailed;
    }
    let session = open_process(&o, Start::New, hooks()).await?;
    let fresh = SessionContinuity {
        mode: SessionContinuityMode::Fresh,
        reason,
    };
    Ok(opened(&o, session, restarts, fresh))
}

/// The open decides the session and its continuity; only then is the observer told. With judged sandbox host
/// grants (#1150), a grant that no longer holds stops Claude Code; the session then starts it again on the
/// same transcript at its next prompt.
fn opened(
    o: &Rc<ClaudeSdkSessionOptions>,
    session: Rc<dyn AgentSession>,
    restarts: Option<ClaudeSdkRestartState>,
    continuity: SessionContinuity,
) -> Rc<dyn AgentSession> {
    if let Some(tell) = &o.on_session_continuity {
        tell(continuity);
    }
    let Some(restarts) = restarts else { return session };
    let (o, transcript) = (o.clone(), session.acp_session_id().to_owned());
    restarts.wrap(
        session,
        Rc::new(move |hooks| {
            let (o, start) = (o.clone(), Start::Resume(transcript.clone()));
            Box::pin(async move { open_process(&o, start, hooks).await })
        }),
    )
}

/// A sandbox asked for and unable to start here is refused now, with what is missing (#1136). Claude Code
/// refuses it at startup too (`failIfUnavailable`); on an SSH host only that holds.
fn check_sandbox(o: &ClaudeSdkSessionOptions) -> Result<()> {
    if !claude_sandbox_requested(o.agent.claude_code.as_ref()) || o.remote.is_some() {
        return Ok(());
    }
    let own = std::env::var_os("PATH").map(|path| path.to_string_lossy().into_owned());
    let path = o.preflight.env.get("PATH").or(own.as_ref());
    claude_sandbox_availability(os::PLATFORM, path.map(String::as_str)).map_err(|reason| {
        OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {} asks for Claude Code's command sandbox, which cannot start here: {reason}. Orrery refuses \
                 the session rather than run its commands unsandboxed.",
                o.agent.id
            ),
        )
        .with_details(json!({ "agentId": o.agent.id, "platform": os::PLATFORM }))
    })
}
