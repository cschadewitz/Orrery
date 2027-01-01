//! Orrery's permission policy on a Claude Agent SDK session (#1122): every tool call Claude makes
//! is decided by the same rules, people and answerer as on the ACP route, and nothing Claude is
//! told lets it remember a grant.
//!
//! Two places in the SDK see a call, and both use them:
//!
//! - **The `PreToolUse` hook** (`hook`), for every call, ahead of Claude's own rules. It never
//!   answers `allow`, which would skip Claude's permission check. A call Orrery's policy denies is
//!   denied there, before it runs. A call the policy would ask about is sent to Claude's ask
//!   (`permissionDecision: "ask"`), so that a call Claude would let through by itself (a read in its
//!   working directory) still reaches Orrery. A call the policy allows is left to Claude.
//! - **`canUseTool`** (`ask`), for every ask Claude makes. The call is decided again, now, by the
//!   policy as it is now (`resolve_permission`): a typed rule, or the run's answerer (a person, or
//!   the upstream client). An allow is `{ behavior: "allow" }` for this call only, never with
//!   `updatedPermissions`, so the next identical call asks again. Orrery's own "always" answers go
//!   to Orrery's sidecar as on every route. A deny carries why to the model, and a person's decline
//!   carries their note with it (`declined_with`, #1122).
//!
//! Recursive searches (`Glob`, `Grep`) stay denied: their starting path says nothing about what the
//! search visits below it (#1274 review). An ask that arrives outside a live turn, or after the turn
//! was cancelled, is denied and the tool does not run.
//!
//! Every call is described to the policy by `claude_tool_policy_call`, which titles it the way
//! Claude's ACP adapter does and keeps any call it cannot describe exactly strict (#1119).
//!
//! The hook is Orrery's native tool hook for this route (#1123), run in process: the decision the ACP
//! route's hook program makes (`check_pre_tool_call`'s order: Orrery's own files, then the policy,
//! then a call running outside the workspace asks), with every failure an explicit deny, and, when
//! the agent keeps tool-call telemetry, the same v1 line per decided call.
//!
//! From packages/agents/src/claude-sdk/permission-bridge.ts.

mod advice;
mod ask;
pub mod denials;
mod dialog;
mod hook;
mod hosts;
mod mcp;
mod reads;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{AbortSignal, Logger, OrreryError, Result, json};
use orrery_contracts::agents::{
    AskElicitation, AskPermission, JudgeKinds, JudgePermission, PermissionInfo, PermissionInvocation,
    PermissionRuleRecord, ProtectedPaths, ToolHooks, TurnDeliverable,
};
use orrery_guards::claude_pre_tool_hook::{ClaudePreToolFrame, claude_tool_policy_call};
use orrery_guards::judged_lane::{Redact, ReloadPolicy};
use orrery_guards::owned_fs_gate::stricter_explanation;
use orrery_guards::permissions::{
    AskPermission as AskPerson, PermissionEvalContext, PolicyLoad, explain_permission, load_effective_permission_policy,
};
use orrery_guards::policy_call::PolicyCall;
use orrery_guards::tool_hooks::ToolPreGated;
use orrery_model::HookTelemetryLine;
use orrery_model::permission::ConfiguredPermissionPolicy;
use orrery_model::permission::{JudgedDecision, PermissionExplanation, PermissionPolicy};
use orrery_model::{PermissionDecision, PermissionRule};
use orrery_sys::crypto::random_uuid;
use serde_json::{Map, Value};

pub use self::advice::web_fetch_target;
pub use self::denials::{CLAUDE_PLAN_REVIEW_LIMIT, CLAUDE_SDK_DECLINE_NOTE_LIMIT, declined_with};
pub use self::hosts::{
    CLAUDE_SANDBOX_HOST_ALLOW, CLAUDE_SANDBOX_HOST_PROTOCOL, CLAUDE_SANDBOX_NETWORK_ASK, ClaudeSdkHostGrantRevoked,
    HostGrantRevokedReason, sandbox_ask_host,
};
pub use self::reads::OrreryReadAuthorization;
use crate::js::text_of;
use crate::refusal_fallback::ClaudeSdkFallbackOfferSetting;
use crate::windows_paths::windows_session_shares;

/// How many tool uses' workspace records a session keeps; past it the oldest is forgotten.
const WORKSPACE_SCOPE_LIMIT: usize = 1024;

/// Searches that stay denied: what they visit is not what their path names.
pub const CLAUDE_SDK_SEARCH_TOOLS: [&str; 2] = ["Glob", "Grep"];
/// Tools that touch nothing outside Claude's own session state.
const STATE_ONLY_TOOLS: [&str; 1] = ["TodoWrite"];
/// The tool Claude Code gives Claude on a session with an output schema (#1137): calling it is how
/// Claude hands in its typed answer, which touches nothing and which Orrery checks itself.
pub const CLAUDE_STRUCTURED_OUTPUT_TOOL: &str = "StructuredOutput";
/// What the run log and an ask call a caller Orrery could not place among the session's roles
/// (#1141).
pub const CLAUDE_SDK_UNATTRIBUTED: &str = "unattributed";
/// The default for `decision_timeout_ms`: the SDK waits far longer for a callback.
pub const CLAUDE_SDK_DECISION_TIMEOUT_MS: u64 = 10_000;

/// The turn an ask belongs to, while it is live (not ended, not cancelled).
#[derive(Clone)]
pub struct ClaudeSdkLiveTurn {
    pub id: String,
    pub signal: AbortSignal,
    /// The workflow step's task and deliverables, when a step started the turn (#1151, #1152: plan
    /// and incoming-prompt advice).
    pub step: Option<Rc<ClaudeSdkTurnStep>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeSdkTurnStep {
    pub task: String,
    pub deliverables: Vec<TurnDeliverable>,
    /// The task holds a value the run keeps protected (#363), so none of it is shown to the judge.
    pub sensitive: bool,
    /// 0 for the step's first turn.
    pub follow_up: u32,
}

/// Which of Claude Code's offers to retry a refused turn on another model may be put to a person
/// (#1135).
#[derive(Clone)]
pub struct ClaudeSdkModelFallback {
    /// Whether the offer's models (original, fallback) are the session's own model and one it offers.
    pub eligible: Rc<dyn Fn(&str, &str) -> bool>,
    /// Records the retry a person picked, so the session can check the retry Claude Code then reports
    /// against it.
    pub approved: Rc<dyn Fn(&str, &str)>,
    /// The agent's retry-offer setting; absent, it is off.
    pub setting: Option<Rc<dyn ClaudeSdkFallbackOfferSetting>>,
}

/// The rules a role subagent's calls are held to (#1141): those of the agent that fills the role.
#[derive(Clone, Debug)]
pub struct ClaudeSdkSubagentPolicy {
    pub role: String,
    /// The Orrery agent that fills the role, whose configured rules and sidecar rules apply.
    pub agent_id: String,
    pub permissions: ConfiguredPermissionPolicy,
}

/// Orrery roles defined as Claude subagents (#1141): a tool call a role's subagent makes is decided
/// by that role's agent's rules as well as the session agent's, the stricter of the two winning, and
/// its ask names the role. A call from a subagent of another known type is decided by the session
/// agent's rules alone. A call whose caller Orrery cannot place (a subagent id of no known task, an id
/// and a type that disagree, or no id while a role subagent is running) is held to the session agent's
/// and every role's rules, the strictest winning: uncertain attribution never gets the broader policy.
#[derive(Clone)]
pub struct ClaudeSdkSubagents {
    pub roles: IndexMap<String, Rc<ClaudeSdkSubagentPolicy>>,
    /// Maps a subagent's id (Claude Code's task id) to the subagent type it was started as (a role's
    /// name for a role).
    pub task_type: Rc<dyn Fn(&str) -> Option<String>>,
    pub role_running: Rc<dyn Fn() -> bool>,
}

/// What a session's bridge is made with. Make one with [`ClaudeSdkPermissionBridgeOptions::new`] and
/// set what the session has; everything else is off.
pub struct ClaudeSdkPermissionBridgeOptions {
    /// The agent and its configured rules; none configured is the defaults alone.
    pub agent_id: String,
    pub permissions: ConfiguredPermissionPolicy,
    /// Orrery's session id, which a person's ask is filed under.
    pub session_id: String,
    pub cwd: String,
    pub protected_paths: Option<ProtectedPaths>,
    /// Permission sidecars layered under the agent's configured rules, read again on every call.
    pub permission_files: Vec<String>,
    /// The run's answerer for a call the policy asks about; absent, such a call is denied.
    pub ask_permission: Option<AskPermission>,
    /// Puts Claude's question (`AskUserQuestion`, #1135) to a person, as the ACP route does an
    /// agent's form (#1133); `None` is no answer. Absent, Claude's questions are refused unasked. The
    /// policy, its rules and the judge never answer a question.
    pub ask_elicitation: Option<AskElicitation>,
    /// Absent, every offer to retry a refused turn ends without a retry.
    pub model_fallback: Option<ClaudeSdkModelFallback>,
    /// Each decision, for the run log; `subagent` names the role subagent that made the call (#1141).
    pub on_permission: Option<Rc<dyn Fn(PermissionInfo)>>,
    /// The live turn now, or `None` between turns and once a turn is cancelled.
    pub live_turn: Rc<dyn Fn() -> Option<ClaudeSdkLiveTurn>>,
    /// The tool call that started the subagent making this call, when one did.
    pub parent_of: Rc<dyn Fn(&str) -> Option<String>>,
    /// An answerer that failed: the turn is failed with it, as on the ACP route.
    pub on_ask_failed: Option<Rc<dyn Fn(&str, &OrreryError)>>,
    /// How long reading and evaluating the policy may take before the call is denied: well inside the
    /// SDK's own callback timeout, so Orrery's denial is the answer Claude gets. A person's answer is
    /// not bounded by it.
    pub decision_timeout_ms: u64,
    /// Reads the effective policy; the agent's rules over `permission_files` when left out (tests
    /// replace it).
    pub load_policy: Option<ReloadPolicy>,
    /// Aborts when the session ends: no MCP request is served after it (#1125).
    pub session_signal: AbortSignal,
    /// Other directories the session may work in; a call running in none of these and not the cwd
    /// asks.
    pub additional_directories: Vec<String>,
    /// Claude runs on another machine (#1130), where Orrery cannot check a directory: no call is taken
    /// to run inside the workspace, so each one the policy allows is a person's to allow.
    pub remote_workspace: bool,
    /// The session was opened with an output schema (#1137): Claude's `StructuredOutput` call, its
    /// typed answer, is left to Claude Code like `TodoWrite`. Without one, it is decided as any other
    /// tool.
    pub typed_result: bool,
    /// One line per call the hook decided, when the agent keeps tool-call telemetry (#1123, #1000).
    pub on_tool_call_telemetry: Option<Rc<dyn Fn(HookTelemetryLine)>>,
    /// Orrery's own tools Claude is given (#1142, `orrery_tools`), by Claude's name for them. Each
    /// decides what it does itself when it runs (the read by `authorize_read`), so Claude's use of one
    /// is not a call the policy is asked about: in a live turn it goes ahead.
    pub orrery_tools: HashSet<String>,
    /// A tool-only session's tools (#1904, `tool_only`), by Claude's name for them: every other tool
    /// is denied, in the hook and at Claude's ask, before anything else decides it.
    pub tool_only: Option<HashSet<String>>,
    /// The judge for this agent's plain-language rules (#701), as on the ACP route: the `read` class:
    /// it may allow one read Orrery performs itself (`authorize_read`, #1148), once, of the very file
    /// Orrery bound and then reads, on Orrery's own machine only (not `remote_workspace`). It also
    /// stands for "a judge was prepared for this session"; every class below is used only alongside
    /// it, as on the ACP route. Omitted, no judge is asked anything.
    pub judge_permission: Option<JudgePermission>,
    /// The owner's `tool.pre` and `permission.request` hooks (#1939, experimental flag `hooks`): asked
    /// in the `PreToolUse` callback after Orrery's policy, only when it did not deny, and only ever to
    /// make the decision stricter; their answer stands when Claude then asks through `canUseTool`.
    pub tool_hooks: Option<Rc<dyn ToolHooks>>,
    /// The experimental classes (#701 per-kind switches) on this route (#1146, #1147), each its own
    /// judge with its own disclosure grant, each off unless the owner turned it on:
    /// - `edit`: advice on Claude's ask to write an existing file in the workspace; a person answers.
    /// - `command`: advice on Claude's ask to run a command; a person answers.
    /// - `network`: advice on Claude's ask to `WebFetch` an http(s) URL (#1146, #1147), by a judged
    ///   rule about network hosts; the judge is shown the host and protocol, nothing else. A person
    ///   answers: a host alone bounds neither what is sent nor where a redirect leads.
    /// - `outside_path`: advice on Claude's ask to reach a path outside the workspace (#1151).
    /// - `plan`: advice on the plan Claude asks a person to approve, beside the step's task and its
    ///   required deliverables (#1151).
    /// - `elicitation`: advice on an MCP server's form, shown on the form (#1152).
    /// - `prompt`: advice on a prompt from elsewhere (`incoming_prompts`), recorded in the run (#1152).
    /// - `mcp`: advice on a call to a tool on one of Orrery's own in-process servers (#1149), by a
    ///   judged rule naming that server and tool; only when Claude reports the server's source as `sdk`
    ///   under one of `mcp_server_names`, never by a name alone. A person answers.
    pub judge_kinds: JudgeKinds,
    /// Where this session's prompts come from, when not from this daemon's own steps (#1152): a
    /// delegated run's prompts arrive from another daemon (`"delegation"`). With the `prompt` judge,
    /// each one is judged for advice, recorded in the run, and never held up or stopped.
    pub incoming_prompts: Option<&'static str>,
    /// The names of the in-process MCP servers Orrery registered with Claude for this session (#1125).
    pub mcp_server_names: Vec<String>,
    /// Replaces the session's secret values in a text; a change means the text held one. Required for
    /// any judge: a call holding a secret is never sent to one (`disclosable`).
    pub redact: Option<Redact>,
    /// Sandbox host asks (#1150): when set, a `SandboxNetworkAccess` ask is put to the `network` judge
    /// class (`judge_kinds.network`), and a covered host is allowed for the rest of this Claude Code
    /// process (a session grant; see `hosts`). The session sets it only with the sandbox on, that judge
    /// class on and Claude Code on Orrery's own machine, and then turns the sandbox's strict allowlist
    /// off so that Claude Code asks.
    pub sandbox_host_grants: bool,
    /// A host grant no longer holds (#1150): the session stops Claude Code. Called once.
    pub on_host_grant_revoked: Option<Rc<dyn Fn(ClaudeSdkHostGrantRevoked)>>,
    pub subagents: Option<ClaudeSdkSubagents>,
    pub logger: Rc<dyn Logger>,
}

impl ClaudeSdkPermissionBridgeOptions {
    pub fn new(
        agent_id: impl Into<String>,
        session_id: impl Into<String>,
        cwd: impl Into<String>,
        live_turn: Rc<dyn Fn() -> Option<ClaudeSdkLiveTurn>>,
        logger: Rc<dyn Logger>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            permissions: ConfiguredPermissionPolicy::default(),
            session_id: session_id.into(),
            cwd: cwd.into(),
            protected_paths: None,
            permission_files: Vec::new(),
            ask_permission: None,
            ask_elicitation: None,
            model_fallback: None,
            on_permission: None,
            live_turn,
            parent_of: Rc::new(|_| None),
            on_ask_failed: None,
            decision_timeout_ms: CLAUDE_SDK_DECISION_TIMEOUT_MS,
            load_policy: None,
            session_signal: AbortSignal::never(),
            additional_directories: Vec::new(),
            remote_workspace: false,
            typed_result: false,
            on_tool_call_telemetry: None,
            orrery_tools: HashSet::new(),
            tool_only: None,
            judge_permission: None,
            tool_hooks: None,
            judge_kinds: JudgeKinds::default(),
            incoming_prompts: None,
            mcp_server_names: Vec::new(),
            redact: None,
            sandbox_host_grants: false,
            on_host_grant_revoked: None,
            subagents: None,
            logger,
        }
    }
}

/// The roles one call is held to (#1141), and the name its records carry.
#[derive(Clone)]
struct Held {
    name: String,
    roles: Vec<Rc<ClaudeSdkSubagentPolicy>>,
}

/// Where the hook found a tool use running, for `canUseTool`, bound to the turn, the tool and the
/// exact input. Only a use the hook saw inside the workspace, in this turn, for this tool, with this
/// input, may be allowed by a rule, and only by the first ask that draws on it; any other (outside,
/// cwd not reported, unknown, forgotten, from another turn, another tool, other input, a second ask)
/// is decided by a person only.
struct WorkspaceScope {
    turn_id: String,
    tool: String,
    input: String,
    inside: bool,
}

/// What is kept of the latest tool uses, by id: past the limit the oldest is forgotten, which only
/// ever makes its call a person's to decide, or holds it to every role's rules.
struct ByToolUse<T>(RefCell<IndexMap<String, T>>);

impl<T> Default for ByToolUse<T> {
    fn default() -> Self {
        Self(RefCell::default())
    }
}

impl<T> ByToolUse<T> {
    fn put(&self, id: &str, value: T) {
        let mut uses = self.0.borrow_mut();
        uses.shift_remove(id);
        while uses.len() >= WORKSPACE_SCOPE_LIMIT {
            uses.shift_remove_index(0);
        }
        uses.insert(id.to_owned(), value);
    }

    fn take(&self, id: &str) -> Option<T> {
        self.0.borrow_mut().shift_remove(id)
    }

    fn keep(&self, holds: impl Fn(&T) -> bool) {
        self.0.borrow_mut().retain(|_, value| holds(value));
    }
}

/// One session's bridge: what its `PreToolUse` hook, its asks, its Orrery-run MCP servers and
/// Orrery's own tools are decided by.
pub struct ClaudeSdkPermissionBridge {
    o: ClaudeSdkPermissionBridgeOptions,
    scope: PermissionEvalContext,
    /// Claude's tool uses of Orrery-run MCP tools that Orrery allowed, by tool use id; each is used
    /// once.
    mcp_grants: RefCell<HashMap<String, mcp::McpGrant>>,
    workspace_scope: ByToolUse<WorkspaceScope>,
    /// What the owner's `tool.pre` hooks said about each call in `PreToolUse` (#1939), by tool use id,
    /// with its turn: Claude's ask through `canUseTool` is then never decided more loosely, and the
    /// hooks are not asked twice about one call.
    hooked: ByToolUse<(String, ToolPreGated)>,
    /// The roles each tool use is held to, as the hook or Claude's ask placed it (#1141). With roles
    /// defined, a use is only ever held to the session agent's rules alone when one of them positively
    /// placed its caller (`None`): a use with no entry here is held to every role's rules.
    role_by_tool_use: ByToolUse<Option<Held>>,
    hosts: hosts::HostGrants,
    /// The sidecars already said to be unreadable.
    warned: RefCell<HashSet<String>>,
    /// A file named in a way Orrery's checks would read as another file (#1803), on Windows only.
    shares: Option<HashSet<String>>,
}

/// The policy read could not be read whole: a layer that may hold a restriction was left out.
type Unreadable = Cell<bool>;

/// One ask made in a live turn: the signal that ends it, and whether it can still be answered.
#[derive(Clone)]
struct Asking {
    turn_id: String,
    /// The turn's signal and the ask's own.
    signal: AbortSignal,
    live: Rc<dyn Fn() -> bool>,
}

impl ClaudeSdkPermissionBridge {
    pub fn new(o: ClaudeSdkPermissionBridgeOptions) -> Rc<Self> {
        let scope = PermissionEvalContext {
            workspace_cwd: Some(o.cwd.clone()),
            protected_paths: o.protected_paths.clone(),
        };
        let shares = cfg!(windows).then(|| {
            let dirs = std::iter::once(&o.cwd).chain(&o.additional_directories);
            windows_session_shares(dirs.map(String::as_str))
        });
        Rc::new(Self {
            o,
            scope,
            mcp_grants: RefCell::default(),
            workspace_scope: ByToolUse::default(),
            hooked: ByToolUse::default(),
            role_by_tool_use: ByToolUse::default(),
            hosts: hosts::HostGrants::default(),
            warned: RefCell::default(),
            shares,
        })
    }

    /// The effective policy as it is now, bounded as every decision's read of it is.
    pub async fn current_policy(&self) -> Result<PermissionPolicy> {
        self.policy(None, None).await
    }

    /// The session agent's policy, or a role's. A policy that cannot be read in time decides nothing:
    /// the caller denies (#1306 review).
    async fn policy(
        &self,
        seen: Option<&Unreadable>,
        role: Option<&ClaudeSdkSubagentPolicy>,
    ) -> Result<PermissionPolicy> {
        let on_unreadable = |file: &str, _: &OrreryError| {
            if let Some(seen) = seen {
                seen.set(true);
            }
            if self.warned.borrow_mut().insert(file.to_owned()) {
                self.o.logger.warn(
                    "permission sidecar unreadable; asking instead of allowing anything it could have refused",
                    json!({ "file": file }),
                );
            }
        };
        let load = async {
            match (&self.o.load_policy, role) {
                (Some(load), None) => load().await,
                _ => {
                    let (agent_id, permissions) = match role {
                        Some(role) => (&role.agent_id, &role.permissions),
                        None => (&self.o.agent_id, &self.o.permissions),
                    };
                    let load = PolicyLoad {
                        on_unreadable: Some(&on_unreadable),
                        ..PolicyLoad::default()
                    };
                    load_effective_permission_policy(agent_id, permissions, &self.o.permission_files, load).await
                }
            }
        };
        tokio::time::timeout(Duration::from_millis(self.o.decision_timeout_ms), load)
            .await
            .unwrap_or_else(|_| Err(OrreryError::plain("the permission policy was not read in time")))
    }

    /// `current_policy`, for what reads it again later.
    fn reload(self: &Rc<Self>) -> ReloadPolicy {
        let bridge = self.clone();
        Rc::new(move || {
            let bridge = bridge.clone();
            Box::pin(async move { bridge.current_policy().await })
        })
    }

    /// Binds a tool use to the roles its caller was placed in.
    fn bind(&self, tool_use_id: Option<&str>, held: Option<&Held>) {
        if let Some(id) = tool_use_id
            && self.o.subagents.is_some()
        {
            self.role_by_tool_use.put(id, held.cloned());
        }
    }

    /// The roles a use was bound to; with roles defined and nothing bound, every role.
    fn bound_roles(&self, tool_use_id: Option<&str>) -> Option<Held> {
        let subagents = self.o.subagents.as_ref()?;
        let bound = self.role_by_tool_use.0.borrow();
        match tool_use_id.and_then(|id| bound.get(id)) {
            Some(held) => held.clone(),
            None => Some(unplaced(subagents)),
        }
    }

    /// The roles a call is held to (#1141): one for a role subagent's call, none for the session
    /// agent's own or a known other subagent's, and every role when Orrery cannot place the caller.
    fn role_of(&self, agent_id: Option<&Value>, agent_type: Option<&Value>) -> Option<Held> {
        let subagents = self.o.subagents.as_ref()?;
        let agent_type = text_of(agent_type).filter(|text| !text.is_empty());
        let Some(agent_id) = text_of(agent_id).filter(|text| !text.is_empty()) else {
            // No caller named: the session agent's own call, unless a role subagent is running and this
            // could be one of its calls that Claude Code did not attribute.
            return (agent_type.is_some() || (subagents.role_running)()).then(|| unplaced(subagents));
        };
        let started = (subagents.task_type)(agent_id);
        match started {
            Some(started) if agent_type.is_none_or(|named| named == started) => {
                subagents.roles.get(&started).map(|role| Held {
                    name: role.role.clone(),
                    roles: vec![role.clone()],
                })
            }
            _ => Some(unplaced(subagents)),
        }
    }

    /// What the policy says about `call`: the session agent's rules, and for a role subagent's call
    /// also the role's, the stricter of the two winning (#1141): a role never widens the session.
    async fn explain(
        &self,
        call: &PolicyCall,
        held: Option<&Held>,
        seen: Option<&Unreadable>,
    ) -> Result<PermissionExplanation> {
        let mut strictest = self.explained(&self.policy(seen, None).await?, call);
        for role in held.iter().flat_map(|held| &held.roles) {
            let theirs = self.explained(&self.policy(seen, Some(role)).await?, call);
            strictest = stricter_explanation(strictest, theirs);
        }
        Ok(strictest)
    }

    fn explained(&self, policy: &PermissionPolicy, call: &PolicyCall) -> PermissionExplanation {
        explain_permission(policy, call, Some(&self.scope))
    }

    /// One decision on a tool call, for the run log. A call with roles active and no caller bound to it
    /// is logged as unattributed (#1141 review).
    fn record(
        &self,
        call: &PolicyCall,
        tool_use_id: Option<&str>,
        decision: impl Into<String>,
        rule: Option<PermissionRuleRecord>,
    ) {
        if let Some(heard) = &self.o.on_permission {
            heard(PermissionInfo {
                tool_call_id: tool_use_id.filter(|id| !id.is_empty()).map(str::to_owned),
                title: call.title.clone(),
                decision: decision.into(),
                rule,
                subagent: self.bound_roles(tool_use_id).map(|held| held.name),
            });
        }
    }

    /// One decision on something that is not a tool call of Claude's own.
    fn note(
        &self,
        tool_use_id: Option<&str>,
        title: &str,
        decision: impl Into<String>,
        rule: Option<PermissionRuleRecord>,
    ) {
        if let Some(heard) = &self.o.on_permission {
            heard(PermissionInfo {
                tool_call_id: tool_use_id.filter(|id| !id.is_empty()).map(str::to_owned),
                title: title.to_owned(),
                decision: decision.into(),
                rule,
                subagent: None,
            });
        }
    }

    /// A call as the policy reads it.
    fn describe(&self, tool_name: &str, tool_input: Option<&Value>) -> Result<PolicyCall> {
        let frame = ClaudePreToolFrame {
            tool_name: tool_name.to_owned(),
            tool_input: as_input(tool_input),
            cwd: self.o.cwd.clone(),
            tool_use_id: None,
            session_id: None,
        };
        claude_tool_policy_call(&frame).map_err(|error| OrreryError::plain(error.to_string()))
    }

    pub fn live_turn(&self) -> Option<ClaudeSdkLiveTurn> {
        (self.o.live_turn)()
    }

    fn turn_is(&self, turn_id: &str) -> bool {
        self.live_turn().is_some_and(|turn| turn.id == turn_id)
    }

    /// An ask made in `turn`, which ends with the turn, or with `signal`.
    fn asking(self: &Rc<Self>, turn: &ClaudeSdkLiveTurn, signal: &AbortSignal) -> Asking {
        let signal = AbortSignal::any([&turn.signal, signal]);
        let live = {
            let (bridge, turn_id, signal) = (self.clone(), turn.id.clone(), signal.clone());
            move || bridge.turn_is(&turn_id) && !signal.aborted()
        };
        Asking {
            turn_id: turn.id.clone(),
            signal,
            live: Rc::new(live),
        }
    }

    fn invocation(&self, asking: &Asking) -> PermissionInvocation {
        PermissionInvocation {
            session_id: self.o.session_id.clone(),
            turn_id: asking.turn_id.clone(),
            invocation_id: random_uuid(),
            signal: asking.signal.clone(),
            on_answer_note: None,
            on_note: None,
        }
    }

    /// The run's answerer, for one ask: shown what the judge said of it, its note kept in `note`.
    fn person(
        self: &Rc<Self>,
        asking: &Asking,
        advice: Option<JudgedDecision>,
        note: &AnswerNote,
    ) -> Option<AskPerson> {
        let ask = self.o.ask_permission.clone()?;
        let note = note.clone();
        let invocation = PermissionInvocation {
            on_answer_note: Some(Rc::new(move |text| {
                note.replace(Some(text.to_owned()));
            })),
            ..self.invocation(asking)
        };
        let (bridge, asking) = (self.clone(), asking.clone());
        Some(Rc::new(move |request, judged| {
            let answer = ask(request, Some(invocation.clone()), judged.or_else(|| advice.clone()));
            let (bridge, asking) = (bridge.clone(), asking.clone());
            Box::pin(async move {
                let answer = answer.await;
                if let Err(error) = &answer {
                    bridge.ask_failed(&asking, error);
                }
                answer
            })
        }))
    }

    /// An answerer that failed. A retired ask has nothing left to fail; a live one fails its turn.
    fn ask_failed(&self, asking: &Asking, error: &OrreryError) {
        if let Some(failed) = &self.o.on_ask_failed
            && (asking.live)()
        {
            failed(&asking.turn_id, error);
        }
    }

    /// Whether Claude Code runs on Orrery's own machine, where the workspace is the one Orrery checks.
    fn local_host(&self) -> bool {
        !self.o.remote_workspace
    }

    fn unplain_path(&self, call: &PolicyCall) -> bool {
        self.shares.as_ref().is_some_and(|shares| {
            call.locations
                .iter()
                .any(|path| !crate::windows_paths::windows_path_checkable(path, shares))
        })
    }

    fn is_tool_only_breach(&self, tool_name: &str) -> bool {
        self.o
            .tool_only
            .as_ref()
            .is_some_and(|tools| !tools.contains(tool_name))
    }
}

/// A person's note with their answer (#1122): told to the model only with their decline.
type AnswerNote = Rc<RefCell<Option<String>>>;

/// The caller Orrery could not place: held to every role.
fn unplaced(subagents: &ClaudeSdkSubagents) -> Held {
    Held {
        name: CLAUDE_SDK_UNATTRIBUTED.to_owned(),
        roles: subagents.roles.values().cloned().collect(),
    }
}

/// The input as a plain object; anything else has no fields.
fn as_input(input: Option<&Value>) -> Map<String, Value> {
    crate::js::object_of(input).cloned().unwrap_or_default()
}

/// `JSON.stringify(input ?? null)`: what a decision about a call is bound to.
fn exact_input(input: Option<&Value>) -> String {
    orrery_js::json::stringify(input.unwrap_or(&Value::Null))
}

/// The policy with every grant taken away: what would allow asks instead; denies still deny.
fn without_allows(policy: &PermissionPolicy) -> PermissionPolicy {
    let restricts = |rule: &&PermissionRule| rule.decision != PermissionDecision::Allow;
    PermissionPolicy {
        default: match policy.default {
            PermissionDecision::Allow => PermissionDecision::Ask,
            decision => decision,
        },
        rules: policy.rules.iter().filter(restricts).cloned().collect(),
        ..policy.clone()
    }
}

/// Claude's split of `mcp__<server>__<tool>` for a server name without `__` (`mcp_servers`).
fn mcp_tool_name(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}
