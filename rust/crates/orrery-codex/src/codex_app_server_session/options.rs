//! What a Codex app-server session is opened with.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{AbortSignal, Clock, ErrorCode, JsonObject, LocalBoxFuture, Logger, OrreryError, Result};
use orrery_contracts::agents::{
    AgentHost, AgentSpec, AskElicitation, AskPermission, AuthorizeSecretUse, JudgeKinds, JudgePermission,
    LocalMcpServer, PermissionInfo, ProtectedPaths, RecordFsOperation, SecretsConfig, SessionUpdateEvent, ToolHooks,
};
use orrery_guards::codex_app_server_exec_gate::CodexAppServerExecutor;
use orrery_guards::codex_image::{ImageIdentity, SealedInstall};
use orrery_guards::native_tool_hook_session::CodexAppServerHook;
use serde_json::Value;

use crate::codex_app_server_account::{CodexAccountStatus, CodexRateLimits};
use crate::codex_app_server_config::{CodexThreadPolicy, CodexVerifiedConfig};
use crate::codex_app_server_mcp::CodexMcpServerStatus;
use crate::codex_app_server_remote::{CodexSshHeartbeat, CodexSshPins, CodexSshView};

pub struct OpenCodexAppServerSessionOptions {
    pub host: Rc<dyn AgentHost>,
    pub agent: AgentSpec,
    pub cwd: String,
    /// The thread's approval policy and sandbox (`never` and full access are not offered), set as
    /// session flags and thread parameters and verified against Codex's effective config.
    pub thread: CodexThreadPolicy,
    /// A new thread opened to answer one question (`ask-agent/`): these instructions in place of
    /// Codex's own, nothing of the thread kept on disk, and Codex's web search switched off.
    /// Refused with `resume_thread_id` or `fork`. Codex keeps its shell and patch tools, held by
    /// `thread.sandbox`.
    pub one_question: Option<CodexOneQuestion>,
    /// Called with the version of each verified Codex app-server Orrery started.
    pub on_codex_version: Option<Rc<dyn Fn(&str)>>,
    /// Paths no writable root of the thread may overlap: Orrery's config directory and sidecars.
    /// The session is refused when the sandbox Codex reports could write one.
    pub protected_paths: Vec<String>,
    /// Who answers an ask Orrery's policy puts to a person (#1159), as on the ACP route: the chosen
    /// option (`accept` or `decline`), or `None` to decline. Omitted, such an ask is declined.
    pub ask_permission: Option<AskPermission>,
    /// Puts Codex's questions and an MCP server's own form to a person (#1170), as `ask_elicitation`
    /// does on the ACP route (#1133): Orrery's checked form, `None` for no answer. Given, Codex is
    /// offered its question tool outside Plan mode; absent, every question is answered with nothing
    /// and every form declined. Orrery's policy, its rules and the judge never answer one: the
    /// judge's advice (#1187) is shown on the form.
    pub ask_elicitation: Option<AskElicitation>,
    /// Permission sidecars layered under the agent's configured rules, as on the ACP route.
    pub permission_files: Vec<String>,
    /// Orrery's own files, which no ask Codex makes may reach whatever the policy says (C4-01).
    pub policy_protected_paths: Option<ProtectedPaths>,
    /// The judge for plain-language rules: command advice, as on the ACP route (#701).
    pub judge_permission: Option<JudgePermission>,
    /// The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`):
    /// asked on each ask Codex sends, after the policy and the judge, only ever to make it stricter.
    pub tool_hooks: Option<Rc<dyn ToolHooks>>,
    /// The experimental classes this route reads, each used only alongside `judge_permission`:
    /// - `command`: advice on a command ask; a person answers.
    /// - `network`: advice on the network access a command ask carries (#1184), by host and
    ///   protocol, when the command is already allowed by a typed rule. A person answers; the
    ///   verdict never answers Codex, and Orrery never accepts the host amendment Codex proposes.
    /// - `elicitation`: advice on an MCP server's own form (#1187), shown on the form; the person
    ///   fills it in or not.
    /// - `prompt`: advice on a delegated run's task (#1187), recorded when the step's first turn
    ///   starts; the turn goes ahead whatever it says.
    pub judge_kinds: JudgeKinds,
    /// The run's prompts do not come from this daemon's own people but by delegation (#1187): a run
    /// another daemon created here. With the `prompt` judge, the step's task is shown to the judge
    /// for advice.
    pub delegated_prompts: bool,
    /// Each ask's decision, with what decided it (#702), as on the ACP route.
    pub on_permission: Option<Rc<dyn Fn(PermissionInfo)>>,
    /// Orrery's own tools (#1173): `read_file`, `update_plan` and `report_deliverable` in the
    /// namespace `orrery`, declared on `thread/start` as app-server dynamic tools (so the handshake
    /// asks for Codex's experimental API) and run by Orrery itself when Codex calls them
    /// (`codex_app_server_orrery_tools`). Codex keeps a thread's dynamic tools, so a resumed thread
    /// has the ones the session that started it declared: without this option every call is refused,
    /// and a resumed thread gets no new ones.
    pub orrery_tools: Option<CodexOfferedOrreryTools>,
    /// The engine's durable record of Orrery's own file executor (#703): required for Orrery's read,
    /// whose authorization is recorded before the I/O and its outcome after.
    pub record_fs_operation: Option<RecordFsOperation>,
    /// Called with what Orrery verified of Codex's config, on open and after each restart.
    pub on_verified_config: Option<Rc<dyn Fn(&CodexVerifiedConfig)>>,
    /// Called with each startup report Codex sends for one of the agent's MCP servers (#1163), a
    /// failed start included. Codex's reason is redacted of the session's secrets.
    pub on_mcp_server_status: Option<Rc<dyn Fn(CodexMcpServerStatus)>>,
    /// Called with the account Codex runs on, at open and whenever Codex reports it changed (#1164).
    pub on_account: Option<Rc<dyn Fn(&CodexAccountStatus)>>,
    /// Called with Codex's usage limits whenever it reports them, merged with what was known
    /// (#1164); `None` when what was reported no longer holds (the account is being read again, or a
    /// new app-server took over). No limits are reported while the account is unconfirmed or refused.
    pub on_rate_limits: Option<Rc<dyn Fn(Option<&CodexRateLimits>)>>,
    pub env: Option<IndexMap<String, String>>,
    pub secrets: Option<SecretsConfig>,
    pub authorize_secret_use: Option<AuthorizeSecretUse>,
    pub logger: Option<Rc<dyn Logger>>,
    pub clock: Option<Rc<dyn Clock>>,
    /// Orrery's version, for Codex's `clientInfo`.
    pub orrery_version: Option<String>,
    /// Per-request limit for the handshake and thread requests. Default 30 s.
    pub request_timeout_ms: Option<u64>,
    /// Overrides `agent.cancel_grace_ms`.
    pub cancel_grace_ms: Option<u64>,
    /// Called with the token usage Codex last reported (its `ThreadTokenUsage`, checked), whenever
    /// it changes.
    pub on_token_usage: Option<Rc<dyn Fn(&Value)>>,
    /// A listener for the session's updates from the start, so it also gets the history a resumed
    /// thread replays before the session is returned.
    pub on_update: Option<Rc<dyn Fn(&SessionUpdateEvent)>>,
    /// Resume this Codex thread (`thread/resume`) instead of starting one, replaying its history as
    /// session updates. Explicit opt-in only: nothing restores an ask that was pending.
    pub resume_thread_id: Option<String>,
    /// Fail the open when the thread cannot be resumed, instead of starting a new one.
    pub require_context_recovery: bool,
    /// Branch an earlier thread instead of starting one (#1175, `thread/fork`): the new thread keeps
    /// the source's turns up to and including `fork.at` and goes on independently of it. Not with
    /// `resume_thread_id`. A fork never works in the source's workspace, and one Codex cannot open is
    /// refused, never turned into a fresh thread.
    pub fork: Option<CodexFork>,
    /// Whether the session resumed the thread or started a new one, and why.
    pub on_session_continuity: Option<Rc<dyn Fn(CodexSessionContinuity)>>,
    /// The crash-loop budget for restarting an app-server that exited.
    pub recovery: CodexRecoveryLimits,
    /// Handed every secret value each app-server was given, a restarted one included, before Orrery
    /// sends it anything, so the caller can redact them from what the run records.
    pub on_secret_values: Option<OnSecretValues>,
    /// Orrery's pre-tool hook (#1161), from `NativeToolHookSession::codex_app_server` after `prepare`:
    /// installed through the session flags, required by the config check as the only hook, and
    /// admitted (fail-closed line and probe) against each app-server Orrery starts before a thread
    /// starts or resumes on it. The context file's environment must reach Codex through `env`.
    pub native_tool_hook: Option<CodexAppServerHook>,
    /// Orrery's exec gate as the thread's only executor (#1171): attached with `environment/add` to
    /// each app-server Orrery starts, and ready, before a thread starts or resumes on it; every
    /// thread names it alone in `environments`. Codex's experimental API is asked for. The caller
    /// owns the gate and its executor, and closes them after the session.
    pub executor: Option<CodexAppServerExecutor>,
    /// Whether each local start must be sealed (#1286).
    pub launch_seal: CodexLaunchSeal,
    pub overrides: CodexSessionOverrides,
}

impl OpenCodexAppServerSessionOptions {
    pub fn new(
        host: Rc<dyn AgentHost>,
        agent: AgentSpec,
        cwd: impl Into<String>,
        thread: CodexThreadPolicy,
    ) -> OpenCodexAppServerSessionOptions {
        OpenCodexAppServerSessionOptions {
            host,
            agent,
            cwd: cwd.into(),
            thread,
            one_question: None,
            on_codex_version: None,
            protected_paths: Vec::new(),
            ask_permission: None,
            ask_elicitation: None,
            permission_files: Vec::new(),
            policy_protected_paths: None,
            judge_permission: None,
            tool_hooks: None,
            judge_kinds: JudgeKinds::default(),
            delegated_prompts: false,
            on_permission: None,
            orrery_tools: None,
            record_fs_operation: None,
            on_verified_config: None,
            on_mcp_server_status: None,
            on_account: None,
            on_rate_limits: None,
            env: None,
            secrets: None,
            authorize_secret_use: None,
            logger: None,
            clock: None,
            orrery_version: None,
            request_timeout_ms: None,
            cancel_grace_ms: None,
            on_token_usage: None,
            on_update: None,
            resume_thread_id: None,
            require_context_recovery: false,
            fork: None,
            on_session_continuity: None,
            recovery: CodexRecoveryLimits::default(),
            on_secret_values: None,
            native_tool_hook: None,
            executor: None,
            launch_seal: CodexLaunchSeal::Report,
            overrides: CodexSessionOverrides::default(),
        }
    }
}

/// Takes the secret values an app-server was given; a failure refuses the start.
pub type OnSecretValues = Rc<dyn Fn(&[String]) -> Result<()>>;

/// See [`OpenCodexAppServerSessionOptions::one_question`].
#[derive(Clone, Debug)]
pub struct CodexOneQuestion {
    pub instructions: String,
}

/// See [`OpenCodexAppServerSessionOptions::orrery_tools`].
#[derive(Clone, Default)]
pub struct CodexOfferedOrreryTools {
    /// Admits Orrery's file read, which runs on Orrery's host outside Codex's sandbox, and is off
    /// unless given (#1638 review); it needs `record_fs_operation`, or the session is refused before
    /// anything starts. Without it the read is not declared, and a call to it is refused before
    /// anything is looked at.
    pub read: bool,
    /// The peer tools (#376; experimental `peer-collaboration`): the engine's `orrery-peers` server,
    /// its tools declared in the `orrery` namespace on a new thread. `served_local_mcp_servers` says
    /// whether this session declared them.
    pub peers: Option<Rc<dyn LocalMcpServer>>,
    /// Orrery's project memory tools (#1815; `in_process_memory_server`), declared like the peer tools.
    /// On a resumed or forked thread nothing is declared, but a call to one the thread kept is answered
    /// when this session is offered it: what it may read is settled by this session's run, never the
    /// thread's.
    pub memory: Option<Rc<dyn LocalMcpServer>>,
}

/// Whether each local start must be sealed (#1286): the Codex entrypoint and its pinned package
/// files root's alone on every hop of their lookup, so no process of the user's own can change
/// what Orrery checked before it starts. The install is checked before any digest is read and
/// again after, and the entrypoint's digest must come from the inode its protected lookup reaches.
/// Checked again at every start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodexLaunchSeal {
    /// Refuses a start that is not sealed, before anything starts or any secret is read for it.
    Require,
    /// Starts it and logs that the start holds only under the trusted-install assumption.
    #[default]
    Report,
}

/// How a file, or a process's image, is attested: its identity, or why it cannot be.
pub type CodexImageCheck<A> = Rc<dyn Fn(A) -> LocalBoxFuture<'static, std::result::Result<ImageIdentity, String>>>;

/// What [`CodexSessionOverrides::package_check`] is asked about.
#[derive(Clone, Debug)]
pub struct CodexPackageCheckAsk {
    pub command: String,
    pub version: String,
    pub signal: AbortSignal,
    /// The PATH Codex runs with, where it would look for bubblewrap.
    pub path: Option<String>,
}

/// Why not, or `None`.
pub type CodexPackageCheck = Rc<dyn Fn(CodexPackageCheckAsk) -> LocalBoxFuture<'static, Result<Option<String>>>>;

/// The sealed install, or (the inner `Err`) why it is not sealed.
pub type CodexInstallSealCheck =
    Rc<dyn Fn(String, AbortSignal) -> LocalBoxFuture<'static, Result<std::result::Result<SealedInstall, String>>>>;

/// For tests: stand-ins for what a session does with the machine it runs on. All unset outside them.
#[derive(Clone, Default)]
pub struct CodexSessionOverrides {
    /// Called once a person's answer to a question or form has been handed to the transport, just
    /// before it is checked a last time and written (#1170).
    pub before_answer_write: Option<Rc<dyn Fn(&str)>>,
    /// How the restart backoff waits.
    pub sleep: Option<Rc<dyn Fn(u64) -> LocalBoxFuture<'static, ()>>>,
    /// How long each stop signal waits for the process to exit (default 2 s).
    pub exit_grace_ms: Option<u64>,
    /// How long Codex has to report the gate's environment ready.
    pub executor_ready_ms: Option<u64>,
    /// How the Codex executable is checked before Orrery starts it (#1162).
    pub image_file: Option<CodexImageCheck<String>>,
    /// How the image of the app-server Orrery started is attested (#1162).
    pub image_digest: Option<CodexImageCheck<Option<u32>>>,
    /// This machine's `<platform>-<arch>`, the key of the verified images.
    pub image_target: Option<String>,
    /// How the package around a verified entrypoint, and the bubblewrap Codex would find on its
    /// PATH, are checked before Orrery starts it (#1286).
    pub package_check: Option<CodexPackageCheck>,
    /// The one deadline for that whole check (#1286).
    pub package_check_timeout_ms: Option<u64>,
    /// How a local start is checked to be sealed (#1286).
    pub install_seal_check: Option<CodexInstallSealCheck>,
    /// The pins an SSH host's report is checked against (#1166).
    pub remote_pins: Option<CodexSshPins>,
    /// The host-side stop's heartbeat on an SSH host (#1166).
    pub remote_heartbeat: Option<CodexSshHeartbeat>,
    /// This machine's kernel, mount namespace and mounts, compared with an SSH host's (#1166).
    pub remote_local_view: Option<Rc<dyn Fn() -> Option<CodexSshView>>>,
}

/// What a fork branches (#1175): an earlier thread, at one of its turns.
#[derive(Clone)]
pub struct CodexFork {
    /// The `acp_session_id` (Codex thread id) of the session to branch.
    pub session_id: String,
    /// The turn the fork keeps history up to, inclusive: a `fork_point` the source reported.
    /// Required: it is the fixed boundary of what the fork inherits and of what `authorize`
    /// approves.
    pub at: String,
    /// The workspace the source session worked in. The fork must work somewhere else.
    pub source_cwd: String,
    /// Every root the source could write beside its cwd: its `workspace_roots`. No fork is opened
    /// without them, and none whose own workspace meets one of them.
    pub source_roots: Vec<String>,
    /// The caller's check, against current authority, that the session being opened may read
    /// everything in the source's history up to `boundary.at` (what the source was given, its
    /// secrets included). Called before the app-server starts, again right before Codex is asked
    /// to copy the history, and again before any of it is published. A failure refuses the fork.
    pub authorize: AuthorizeCodexFork,
}

/// See [`CodexFork::authorize`].
pub type AuthorizeCodexFork = Rc<dyn Fn(CodexForkBoundary) -> LocalBoxFuture<'static, Result<()>>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexForkBoundary {
    pub session_id: String,
    pub at: String,
}

/// As `SessionContinuity` on the ACP route: the thread was resumed, or a new one started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexSessionContinuity {
    /// `fresh`, `new`: a new thread was asked for.
    New,
    /// `loaded`, `load-supported`: the thread was resumed, or branched.
    Loaded,
    /// `fresh`, `load-failed`: the thread could not be resumed, so a new one started.
    LoadFailed,
}

/// How often a session restarts an app-server that exited before it gives up: at most
/// `crash_limit` exits or failed restarts within `window_ms`, the n-th restart waiting
/// `backoff_ms[n - 1]` (the last entry after that).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexRecoveryLimits {
    pub crash_limit: usize,
    pub window_ms: i64,
    pub backoff_ms: Vec<u64>,
}

/// `CODEX_RECOVERY_LIMITS`.
impl Default for CodexRecoveryLimits {
    fn default() -> Self {
        CodexRecoveryLimits {
            crash_limit: 3,
            window_ms: 5 * 60_000,
            backoff_ms: vec![0, 1_000, 2_000, 4_000],
        }
    }
}

impl OpenCodexAppServerSessionOptions {
    /// A refusal of this agent's session: `agent <id>: <why>`, with the agent's id and `details`.
    pub(super) fn refused(&self, code: ErrorCode, why: &str, details: Value) -> OrreryError {
        let mut all = JsonObject::new();
        all.insert("agentId".to_owned(), self.agent.id.as_str().into());
        if let Value::Object(details) = details {
            all.extend(details);
        }
        OrreryError::new(code, format!("agent {}: {why}", self.agent.id)).with_details(all)
    }
}
