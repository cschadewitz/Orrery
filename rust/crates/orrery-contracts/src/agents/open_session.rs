//! What a session is opened with, whichever driver opens it, and what it tells its caller while it
//! runs. From the shared half of packages/agents/src/acp-session.ts.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{
    AbortSignal, Clock, ErrorCode, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result, node_path,
};
use orrery_js::string;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::host::AgentHost;
use super::judge::JudgePermission;
use super::local_mcp::LocalMcpServer;
use super::model::{
    AgentSpec, ConfiguredPermissionPolicy, ElicitationAnswer, ElicitationForm, JudgedDecision, SecretsConfig,
};
use super::owned_fs::FsAccess;
use super::permission::{PermissionRuleRecord, ProtectedPaths};
use super::secrets::{AgentSecretDelivery, AuthorizeSecretUse};
use super::session::AgentSession;
use super::tool_hooks::ToolHooks;
use super::usage_limits::AgentUsageLimits;
use crate::acp::{Implementation, RequestPermissionRequest};

/// How a daemon opens a session: `openAcpSession`, a driver's own opener, or a test's.
pub type OpenSession = Rc<dyn Fn(OpenSessionOptions) -> LocalBoxFuture<'static, Result<Rc<dyn AgentSession>>>>;

/// An Orrery role given to a session's agent as a subagent (#1141).
#[derive(Clone, Debug)]
pub struct OpenSessionSubagent {
    pub role: String,
    /// The agent that fills the role, whose rules hold the subagent's calls.
    pub agent_id: String,
    pub permissions: ConfiguredPermissionPolicy,
    pub description: String,
    pub prompt: String,
    pub tools: Option<Vec<String>>,
    pub model: Option<String>,
    pub background: Option<bool>,
}

/// How long a stdio stand-in has, once the agent took the session, to be listed as ready (#1855).
pub const STDIO_FALLBACK_CONFIRM_MS: i64 = 5_000;

/// The one extension request a session's metadata may be decided with, bounded by the handshake
/// timeout.
pub type ExtRequest = Rc<dyn Fn(String, JsonObject) -> LocalBoxFuture<'static, Result<Value>>>;

/// What [`OpenSessionOptions::session_meta`] is decided from.
#[derive(Clone)]
pub struct SessionMetaContext {
    /// Who the agent said it is at `initialize`.
    pub agent_info: Option<Implementation>,
    pub ext: ExtRequest,
    /// The agent process's id, so the hook can tell its runtime's processes from others.
    pub agent_pid: Option<u32>,
    /// Aborts when the session ends before it is open (the agent exits, its connection closes, or
    /// startup fails), so admission work stops with it.
    pub signal: AbortSignal,
}

pub type SessionMeta = Rc<dyn Fn(SessionMetaContext) -> LocalBoxFuture<'static, Result<Option<JsonObject>>>>;

/// Decides about an agent from who it said it is at `initialize`.
pub type AgentInfoTest = Rc<dyn Fn(Option<&Implementation>) -> bool>;

/// See [`OpenSessionOptions::relay_mcp_servers`].
#[derive(Clone)]
pub enum RelayMcpServers {
    Always(bool),
    /// Decided once the agent has said at `initialize` who it is.
    When(AgentInfoTest),
}

/// See [`OpenSessionOptions::relay_local_only`].
#[derive(Clone)]
pub struct RelayLocalOnly {
    pub servers: Vec<String>,
    pub agent: AgentInfoTest,
    /// Offer the stdio stand-ins (#1855). Off unless set; `orrery serve` sets it only on the owner's
    /// explicit opt-in (the experimental `peer-stdio-shim` flag). The stand-in is started by the
    /// agent from `session/new`, so the agent process (and anything it runs) sees its environment,
    /// including its session token. That token's reach is the one participant's peer tools, at the
    /// generation its session took, during that session's live turns, until the session ends; see
    /// "The stdio shim's credential boundary" in `docs/peer-collaboration.md`.
    pub stdio_fallback: bool,
    /// How long a stand-in has, after `session/new`, to be listed as ready
    /// ([`STDIO_FALLBACK_CONFIRM_MS`]).
    pub stdio_fallback_confirm_ms: Option<i64>,
}

/// See [`OpenSessionOptions::fork`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkSession {
    /// The earlier session's `acp_session_id`.
    pub session_id: String,
    /// A `fork_point` it reported; `None` for all of its history.
    pub at: Option<String>,
    /// The workspace it worked in.
    pub source_cwd: String,
    pub source_additional_directories: Vec<String>,
}

/// The tool call an elicitation came from, and the judge's advice on the form (#1152), where a route
/// asks one; never an answer.
#[derive(Clone, Debug, Default)]
pub struct AboutElicitation {
    pub tool_call_id: Option<String>,
    pub judged: Option<JudgedDecision>,
}

/// One decision, with what decided it (#702): the basis and, when the rule's origin is known, its
/// layer, index and sidecar revision. `rule` is absent where no policy was read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionInfo {
    pub tool_call_id: Option<String>,
    pub title: String,
    pub decision: String,
    pub rule: Option<PermissionRuleRecord>,
    pub subagent: Option<String>,
}

pub type AskPermission = Rc<
    dyn Fn(
        RequestPermissionRequest,
        Option<PermissionInvocation>,
        Option<JudgedDecision>,
    ) -> LocalBoxFuture<'static, Result<Option<String>>>,
>;

pub type AskElicitation = Rc<
    dyn Fn(
        ElicitationForm,
        PermissionInvocation,
        AboutElicitation,
    ) -> LocalBoxFuture<'static, Result<Option<ElicitationAnswer>>>,
>;

/// The experimental judge classes (#701 per-kind switches). See [`OpenSessionOptions::judge_kinds`].
#[derive(Clone, Default)]
pub struct JudgeKinds {
    pub edit: Option<JudgePermission>,
    pub mcp: Option<JudgePermission>,
    pub command: Option<JudgePermission>,
    pub network: Option<JudgePermission>,
    pub outside_path: Option<JudgePermission>,
    pub plan: Option<JudgePermission>,
    pub elicitation: Option<JudgePermission>,
    pub prompt: Option<JudgePermission>,
}

/// What a session is opened with. Make one with [`OpenSessionOptions::new`] and set what the caller
/// needs; everything else is off.
#[derive(Clone)]
pub struct OpenSessionOptions {
    /// The step's node opted in to in-turn steering (#1854; experimental `peer-collaboration`). Only
    /// a driver that must set its steer up when the agent starts reads it (the Claude Agent SDK
    /// route, whose steer is a hook); Codex app-server steers natively, and ACP has no steer.
    pub live_steer: bool,
    /// The typed result the step asks for (#1137), for a driver that takes it only when the agent
    /// starts (the Claude Agent SDK route). Other drivers ignore it: a session that cannot ask for a
    /// shape does not report `structured_output`, and the engine refuses the step.
    pub output_schema: Option<JsonObject>,
    /// Called with the usage limits of the login the agent runs on whenever the session learns them
    /// (#1179), or `None` once what it reported no longer holds. Only a session that can read them
    /// calls it (the Codex app-server driver, for a ChatGPT login); the engine keeps them as the
    /// agent's, for its card and for a workflow's usage hold.
    pub on_usage_limits: Option<Rc<dyn Fn(Option<AgentUsageLimits>)>>,
    /// The session may not change the workspace (#1176): the step runs the agent's own code review.
    /// A session factory opens such a session read-only or refuses it; an ACP session has no
    /// read-only mode and is not opened for one.
    pub read_only: bool,
    /// Where each `{ secret: <id> }` in the agent's env, or its MCP servers' env, is read (#336).
    /// Every reference is resolved on `host` before the agent is spawned; a missing, unreadable or
    /// other-host reference fails the open with nothing started.
    pub secrets: Option<SecretsConfig>,
    /// The use check for this session's secret references (#336), asked at every open before
    /// anything is read. Without one, a session whose agent uses a reference is refused.
    pub authorize_secret_use: Option<AuthorizeSecretUse>,
    /// How the secrets the agent's own `env` refers to reach it (#704). Default
    /// `ENV_SECRET_DELIVERY`: in its process environment. The one place a key store or broker would
    /// be put instead.
    pub secret_delivery: Option<Rc<dyn AgentSecretDelivery>>,
    /// The use decision for this session's catalog MCP servers (#337), asked again immediately
    /// before `session/new` (or `session/load`) hands the agent its servers, after the process is up
    /// and initialized. A denial fails the open, and startup cleanup stops the process.
    pub authorize_capability_delivery: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>,
    /// Set when the session will carry skills as embedded `resource` blocks (#337): an agent that
    /// does not say at `initialize` that it accepts embedded context is refused right there, with
    /// the error this returns, before `session/new` or `session/load` configures anything.
    pub require_embedded_context: Option<Rc<dyn Fn() -> OrreryError>>,
    /// Set when Orrery switched Codex's own memories off for this session (`own_memory`, #1399).
    /// Codex's adapter would read them all the same in the thread it titles a session with, so the
    /// session is refused unless the adapter takes Orrery's name for it, which keeps that thread
    /// from starting (#2507). Any other agent ignores it.
    pub codex_own_memory_off: bool,
    /// The `_meta` for `session/new` and `session/load`, decided once the agent has said at
    /// `initialize` who it is (#704). The CLI's session factory uses it to install Orrery's pre-tool
    /// hook in an agent that takes one (`native_tool_hook_session`), and to check through `ext` that
    /// an agent which took it at spawn has it in force (#705); `agent_pid` is the agent process's id,
    /// so it can find the runtime the agent actually started. `None` sends none. An error fails the
    /// open, and startup cleanup stops the process.
    pub session_meta: Option<SessionMeta>,
    /// Settles once the session may use Orrery's host services (#704). Until it fulfils, every
    /// request the agent makes of Orrery (`fs/read_text_file`, `fs/write_text_file`, a permission
    /// ask) waits; if it fails, each is refused and nothing is read, written or asked. The CLI's
    /// session factory sets it for a session with Orrery's pre-tool hook, and fulfils it only once
    /// the runtime that session runs has been admitted. `None`: no wait.
    pub admission: Option<Promise<Result<()>>>,
    /// Orrery runs the agent's MCP servers itself and serves them over the ACP connection (#704):
    /// the agent is told each server's name and nothing else, and a server is started, with its
    /// secrets, only for a request made after `admission`. An agent that does not offer MCP over ACP
    /// at `initialize` is refused when it has servers to be given. `None` or off: the agent is
    /// handed each server's command and environment in `session/new`, as before.
    pub relay_mcp_servers: Option<RelayMcpServers>,
    /// Orrery's own tools, served to the agent as MCP servers Orrery answers in its own process
    /// (#1398). Only through the relay: an agent that does not take relayed servers
    /// (`relay_mcp_servers` off for it, or no MCP over ACP) is not given them, and that alone never
    /// refuses the session. A call needs the session's live turn and is recorded through
    /// `on_permission`; Orrery's tool policy for agent tools does not decide it, because it is
    /// Orrery's, not the agent's.
    pub local_mcp_servers: Option<Vec<Rc<dyn LocalMcpServer>>>,
    /// Serves only these of Orrery's own `local_mcp_servers` over the relay (#376: `orrery-peers`),
    /// to an agent `agent` accepts that offers MCP over ACP, while the configured MCP servers still
    /// go to `session/new` with their commands as before. Used where `relay_mcp_servers` is not set:
    /// an agent it does not accept, or without MCP over ACP, goes without them
    /// (`served_local_mcp_servers` says which it got), and that alone never refuses the session. With
    /// `stdio_fallback`, an accepted agent without MCP over ACP on a local host gets a server's
    /// stdio fallback in `session/new` instead, when it names one (#1855).
    pub relay_local_only: Option<RelayLocalOnly>,
    /// How long a relayed MCP server has to finish starting (`MCP_RELAY_START_TIMEOUT_MS`).
    pub mcp_start_timeout_ms: Option<i64>,
    /// How long one relayed MCP request may take (`MCP_RELAY_REQUEST_TIMEOUT_MS`).
    pub mcp_request_timeout_ms: Option<i64>,
    /// Handed every resolved secret value, before anything else happens, so the caller can redact it.
    pub on_secret_values: Option<Rc<dyn Fn(&[String])>>,
    pub host: Rc<dyn AgentHost>,
    pub agent: AgentSpec,
    pub cwd: String,
    pub additional_directories: Option<Vec<String>>,
    pub env: Option<IndexMap<String, String>>,
    pub logger: Option<Rc<dyn Logger>>,
    pub clock: Option<Rc<dyn Clock>>,
    /// Human/upstream escalation for `ask` permissions. The last argument is what a plain-language
    /// rule's judge said about the call before it was asked (#701): a verdict or a recommendation to
    /// show with the ask. It answers nothing; the person does.
    pub ask_permission: Option<AskPermission>,
    /// Puts an agent's question (an ACP form elicitation: Claude's `AskUserQuestion`, Codex's
    /// `request_user_input`, an MCP server's form) to a person (#1133, #1169). Given, the session
    /// advertises form elicitation at `initialize`; absent, it advertises none and refuses the
    /// method, as before. The form is Orrery's checked subset of the agent's schema
    /// (`elicitation_form`); `None` is no answer (nobody to ask, or the turn ended), which the agent
    /// is told as `cancel`. The permission policy, its rules and the judge never answer a question:
    /// only this callback does.
    pub ask_elicitation: Option<AskElicitation>,
    /// `ownTools: "none"`: the caller needs an agent with no tools of its own (#1881, the
    /// coordinator's host session): no commands, edits, reads, search or network of the agent's,
    /// only the tools Orrery serves it (`local_mcp_servers`). A route that cannot take them away at
    /// the agent itself refuses the open before anything starts (`tool_only_refusal`): a policy that
    /// denies every call, or an empty working directory, is not taking them away. A session that did
    /// take them away says so with `AgentSession::own_tools_none`, and the caller checks that too.
    pub own_tools_none: bool,
    /// Explicit opt-in only. Loading context never restores a pending tool callback.
    pub resume_session_id: Option<String>,
    /// Require an explicit session/load to succeed; never fall back to session/new. This checks
    /// protocol load success, not the completeness or identity of native persisted context. It
    /// neither restores a permission callback nor authorizes a prompt. A refused, failed or
    /// timed-out load has a sanitized `details.contextRecoveryReason`; startup cleanup closes the
    /// connection and attempts bounded owned-process termination.
    pub require_context_recovery: bool,
    pub on_session_continuity: Option<Rc<dyn Fn(SessionContinuity)>>,
    /// Branch an earlier session instead of opening a new one (#1140). Only a route whose sessions
    /// can be forked takes it; every other one refuses the open with `NOT_SUPPORTED` before anything
    /// starts.
    pub fork: Option<ForkSession>,
    /// Orrery roles the session's agent may hand work to as its own subagents (#1141), each with the
    /// rules of the agent that fills it. Only a route that runs subagents takes them; every other
    /// one refuses the open with `NOT_SUPPORTED` before anything starts.
    pub subagents: Option<Vec<OpenSessionSubagent>>,
    /// Permission sidecars to layer under the agent's configured rules (ADR 0009), in precedence
    /// order: the workspace `orrery.permissions.json` first, a user-scoped one after it. `None` (an
    /// in-memory or test wiring with no config directory) evaluates the configured rules and the
    /// defaults alone, which is what this did before #271.
    pub permission_files: Option<Vec<String>>,
    /// Orrery's own files (config, sidecar, store, credentials) which this session refuses to the
    /// agent whatever its policy says: a permission ask that touches one is denied, and so is an
    /// `fs/*` request for one (C4-01). Bound with `permission_files` by the CLI's
    /// `make_session_factory`; `None`, nothing is protected beyond the policy.
    pub protected_paths: Option<ProtectedPaths>,
    /// The judge for this agent's plain-language rules (#702, #701). `None`, judged rules are not
    /// consulted and the typed rules decide alone; nothing wires one yet, so the lane is off until a
    /// setting turns it on. Only the agent's own permission asks reach it: Orrery's file callbacks
    /// are decided by the typed rules.
    pub judge_permission: Option<JudgePermission>,
    /// The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`): asked
    /// after the policy and the judge, only to make a decision stricter. On this route they see the
    /// agent's permission asks, Orrery's file gate and the MCP relay; a call the agent runs without
    /// asking Orrery is not shown to them (docs/agent-hook-coverage.md).
    pub tool_hooks: Option<Rc<dyn ToolHooks>>,
    /// The experimental classes (#701 per-kind switches), each its own judge with its own disclosure
    /// grant, and each used only alongside `judge_permission`:
    /// - `edit`: advisory only (#701 review). Orrery's own `fs/writeTextFile` writes the typed rules
    ///   ask about, to an existing file it resolved: the verdict is recorded and a person answers.
    /// - `mcp`: relayed MCP tool calls the typed rules ask about, by a rule naming that exact tool; a
    ///   covered verdict allows that one call once, while the call stays eligible.
    /// - `command`: advisory only; the verdict is recorded with the ask, and a person answers.
    /// - `network`: network access an agent asks for (#1184, #1150), judged from host and protocol
    ///   and allowed once. Not read on this route: ACP asks carry no host Orrery can read as its own
    ///   fact.
    /// - `outside_path`, `plan`, `elicitation`, `prompt`: the advice kinds (#1151, #1152); a route
    ///   that reads one shows or records a recommendation and nothing else.
    pub judge_kinds: Option<JudgeKinds>,
    pub on_permission: Option<Rc<dyn Fn(PermissionInfo)>>,
    /// The durable record of Orrery's own file executor (#703): called with each `fs/*` operation's
    /// authorization, and awaited before its I/O can start (a failure refuses the operation). It must
    /// resolve only once the record is durable, and refuse where it cannot be. It returns the one
    /// function that records that operation's outcome, so the outcome stays bound to the step, turn
    /// and operation it was authorized for. `None`, nothing is recorded.
    pub record_fs_operation: Option<RecordFsOperation>,
    pub handshake_timeout_ms: Option<i64>,
    /// How long closing the session waits, after each of SIGTERM and SIGKILL, for the agent process
    /// to exit. Defaults to two seconds. A test whose real child ignores SIGTERM shortens it instead
    /// of waiting the whole grace out.
    pub exit_grace_ms: Option<i64>,
    /// How long a turn may keep running after `session/cancel` before the agent is treated as wedged
    /// and its process killed. Overrides `agent.cancel_grace_ms`.
    pub cancel_grace_ms: Option<i64>,
}

impl OpenSessionOptions {
    pub fn new(host: Rc<dyn AgentHost>, agent: AgentSpec, cwd: impl Into<String>) -> Self {
        OpenSessionOptions {
            live_steer: false,
            output_schema: None,
            on_usage_limits: None,
            read_only: false,
            secrets: None,
            authorize_secret_use: None,
            secret_delivery: None,
            authorize_capability_delivery: None,
            require_embedded_context: None,
            codex_own_memory_off: false,
            session_meta: None,
            admission: None,
            relay_mcp_servers: None,
            local_mcp_servers: None,
            relay_local_only: None,
            mcp_start_timeout_ms: None,
            mcp_request_timeout_ms: None,
            on_secret_values: None,
            host,
            agent,
            cwd: cwd.into(),
            additional_directories: None,
            env: None,
            logger: None,
            clock: None,
            ask_permission: None,
            ask_elicitation: None,
            own_tools_none: false,
            resume_session_id: None,
            require_context_recovery: false,
            on_session_continuity: None,
            fork: None,
            subagents: None,
            permission_files: None,
            protected_paths: None,
            judge_permission: None,
            tool_hooks: None,
            judge_kinds: None,
            on_permission: None,
            record_fs_operation: None,
            handshake_timeout_ms: None,
            exit_grace_ms: None,
            cancel_grace_ms: None,
        }
    }
}

/// Which live turn's call an ask or a question belongs to.
#[derive(Clone)]
pub struct PermissionInvocation {
    pub session_id: String,
    pub turn_id: String,
    pub invocation_id: String,
    pub signal: AbortSignal,
    /// Set by a session that can tell the agent a person's note with their answer (the Claude Agent
    /// SDK route, #1122); the asker calls it with the note before returning the answer. ACP's
    /// permission response has no place for one, so the ACP route leaves it unset.
    pub on_answer_note: Option<Rc<dyn Fn(&str)>>,
    /// Given by a session that can hand a person's reason to the agent (#1174): called, before the
    /// ask settles, with the note the person wrote beside a live answer. Only some answers carry one.
    pub on_note: Option<Rc<dyn Fn(&str)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionContinuity {
    pub mode: SessionContinuityMode,
    pub reason: SessionContinuityReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionContinuityMode {
    Fresh,
    Loaded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionContinuityReason {
    New,
    LoadSupported,
    LoadUnsupported,
    LoadFailed,
}

/// `ORRERY_CLIENT_INFO`: what Orrery says it is, to an agent and to an MCP server.
pub const ORRERY_CLIENT_NAME: &str = "orrery";
pub const ORRERY_CLIENT_VERSION: &str = "0.1.0";

pub fn orrery_client_info() -> Implementation {
    Implementation::new(ORRERY_CLIENT_NAME, ORRERY_CLIENT_VERSION)
}

/// Why required context recovery failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextRecoveryReason {
    MissingSessionId,
    LoadUnsupported,
    LoadFailed,
    LoadTimeout,
}

impl ContextRecoveryReason {
    pub fn as_str(self) -> &'static str {
        match self {
            ContextRecoveryReason::MissingSessionId => "missing-session-id",
            ContextRecoveryReason::LoadUnsupported => "load-unsupported",
            ContextRecoveryReason::LoadFailed => "load-failed",
            ContextRecoveryReason::LoadTimeout => "load-timeout",
        }
    }
}

/// Provider errors can contain private context; report only the failed recovery boundary.
pub fn context_recovery_failure(reason: ContextRecoveryReason) -> OrreryError {
    let (code, message) = match reason {
        ContextRecoveryReason::MissingSessionId => (
            ErrorCode::ConfigInvalid,
            "Required agent context recovery needs a nonempty resumeSessionId.",
        ),
        ContextRecoveryReason::LoadUnsupported => (
            ErrorCode::NotSupported,
            "The agent does not advertise session loading required for context recovery.",
        ),
        ContextRecoveryReason::LoadFailed => (
            ErrorCode::AgentProtocol,
            "Required agent context could not be loaded; no fresh session was opened.",
        ),
        ContextRecoveryReason::LoadTimeout => (
            ErrorCode::AgentTransport,
            "Required agent context loading timed out; no fresh session was opened.",
        ),
    };
    OrreryError::new(code, message).with_details(json!({ "contextRecoveryReason": reason.as_str() }))
}

/// One authorization of Orrery's own file executor (#703). It names the file only by a bounded,
/// root-relative display reference: the path the agent asked for and the physical file it resolved
/// to stay in this process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsAuthorizationRecord {
    pub operation_id: String,
    /// The live turn the operation belongs to.
    pub turn_id: String,
    pub access: FsAccess,
    /// The path as asked for, relative to the session root it is in, and bounded.
    pub display: String,
    /// Whether it reached a different file once links were followed (local hosts).
    pub linked: bool,
    /// How the I/O is carried out.
    pub io: FsIoMode,
    /// `allow` by the policy, `judged` by a plain-language rule (reads, #701), or `ask:allow_once` by
    /// a person's one-time answer.
    pub decision: String,
    pub rule: Option<PermissionRuleRecord>,
}

/// How Orrery carries out an `fs/*` operation (#703): `Bound` to the checked file or directory
/// (local), `Compatibility` for a new file the strict path cannot bind: one whose directories must be
/// made first, and on macOS and Windows without the native addon any new file (best effort, outside
/// the identity-bound guarantee, #1034), `Unbound` on a remote host without the `python3` helper:
/// resolved and contained on the host over SFTP, but not bound to a file's identity, or compared as
/// written on a host with no SFTP subsystem (#1032). A remote host whose helper runs is `Bound`, as a
/// local one, except a new file whose directories must be made first (`Unbound`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsIoMode {
    Bound,
    Compatibility,
    Unbound,
}

impl FsIoMode {
    pub fn as_str(self) -> &'static str {
        match self {
            FsIoMode::Bound => "bound",
            FsIoMode::Compatibility => "compatibility",
            FsIoMode::Unbound => "unbound",
        }
    }
}

/// What happened to an authorized operation. `EffectUnknown` is a write that failed once it may have
/// changed something: not `Failed`, and not safe to retry as if it had not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FsOperationOutcome {
    Completed,
    Failed,
    NotDispatched,
    EffectUnknown,
}

impl FsOperationOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            FsOperationOutcome::Completed => "completed",
            FsOperationOutcome::Failed => "failed",
            FsOperationOutcome::NotDispatched => "not-dispatched",
            FsOperationOutcome::EffectUnknown => "effect-unknown",
        }
    }
}

/// Records the outcome of the one operation it was returned for.
pub type FsOutcomeRecorder = Rc<dyn Fn(FsOperationOutcome) -> LocalBoxFuture<'static, Result<()>>>;

pub type RecordFsOperation = Rc<dyn Fn(FsAuthorizationRecord) -> LocalBoxFuture<'static, Result<FsOutcomeRecorder>>>;

/// Longest display reference recorded for a file operation; longer ones keep their end.
const FS_DISPLAY_MAX: usize = 200;

/// `path` relative to the session root it is in, bounded: what a run's record shows of it.
pub fn fs_display(path: &str, roots: &[String]) -> String {
    let mut shown = path.to_owned();
    for root in roots {
        let relative = node_path::relative(root, path);
        if relative.is_empty() || (!relative.starts_with("..") && !node_path::is_absolute(&relative)) {
            shown = if relative.is_empty() { ".".to_owned() } else { relative };
            break;
        }
    }
    let length = string::len(&shown);
    if length <= FS_DISPLAY_MAX {
        shown
    } else {
        format!(
            "…{}",
            string::slice(&shown, (length - (FS_DISPLAY_MAX - 1)) as isize, None)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_file_is_shown_relative_to_its_root_and_bounded() {
        let roots = ["/work".to_owned(), "/other".to_owned()];
        assert_eq!(fs_display("/work/src/a.rs", &roots), "src/a.rs");
        assert_eq!(fs_display("/work", &roots), ".");
        assert_eq!(fs_display("/other/b", &roots), "b");
        assert_eq!(fs_display("/etc/passwd", &roots), "/etc/passwd");
        let long = fs_display(&format!("/work/{}end", "é".repeat(300)), &roots);
        assert_eq!(string::len(&long), 200);
        assert!(long.starts_with('…') && long.ends_with("end"));
    }

    #[test]
    fn a_failed_recovery_says_only_which_step_failed() {
        let error = context_recovery_failure(ContextRecoveryReason::LoadTimeout);
        assert!(error.is(ErrorCode::AgentTransport));
        assert_eq!(error.detail("contextRecoveryReason"), Some(&json!("load-timeout")));
    }
}
