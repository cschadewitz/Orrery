//! Hooks (#1939, experimental flag `hooks`; docs/hooks.md "Layering and coverage"): the seam through
//! which an owner's `tool.pre` and `permission.request` hooks reach the routes that decide tool calls
//! in Orrery's own process. This crate runs no hook: a session is handed a `ToolHooks` (the engine's
//! `HookToolGate`, or a test's) and asks it here. Everything that makes the answer safe is enforced
//! on this side as well, whatever the gate does:
//!
//! - **After the policy and the judge, never instead of them.** `gate_tool_pre` is called with the
//!   decision Orrery already reached, and only when it is `allow` or `ask`: a deny runs no hook and
//!   discloses nothing to one.
//! - **Only stricter.** The answer is combined with Orrery's decision by strictness: `allow` can
//!   become `ask` or `deny`, `ask` only `deny`. There is no `allow` a gate can give.
//! - **Fixed fail-closed.** At `tool.pre` a gate that fails, panics, or does not answer within its
//!   deadline (`ToolHooks::deadline_ms`) counts as `deny`. At `permission.request` the same failures
//!   leave the ask as it was: it still reaches the person, and is never answered by a hook.
//! - **Ids only.** What a route records of a hook is its reference, id and `ask` or `deny`
//!   (`agent.permission.rule.hooks`), never a reason or note a hook wrote.

use std::rc::Rc;
use std::time::Duration;

use orrery_base::{AbortController, AbortReason, AbortSignal, LocalBoxFuture, OrreryError, Result};
use orrery_contracts::acp::PermissionOption;
use orrery_contracts::agents::{
    PermissionRequestDecision, PermissionRequestOption, PermissionRequestQuery, ToolHookCall, ToolHookDecision,
    ToolHookEntry, ToolHookStricter, ToolHooks, ToolPreDecision, ToolPreQuery,
};
use orrery_model::permission::{PermissionBasis, PermissionExplanation};
use orrery_model::permission_types::PermissionDecision;

use crate::permissions::strictness;
use crate::policy_call::PolicyCall;

/// What `gate_tool_pre` made of a decision.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolPreGated {
    /// Orrery's explanation, its decision raised to the hooks' when theirs is stricter.
    pub explained: PermissionExplanation,
    /// The hooks that raised it, when any did and the gate named them.
    pub hooks: Vec<ToolHookEntry>,
    /// The gate failed (an error, a panic, a timeout): counted as `deny`.
    pub failed: bool,
    /// The decision before the hooks.
    pub before: PermissionDecision,
}

impl ToolPreGated {
    /// `explained` as no hook changed it.
    pub fn unchanged(explained: PermissionExplanation) -> Self {
        ToolPreGated {
            before: explained.decision,
            explained,
            hooks: Vec::new(),
            failed: false,
        }
    }
}

/// The stricter of two decisions.
pub fn stricter_decision(a: PermissionDecision, b: PermissionDecision) -> PermissionDecision {
    if strictness(b) > strictness(a) { b } else { a }
}

/// The call as a hook is shown it.
pub fn tool_hook_call(call: &PolicyCall, basis: PermissionBasis, tool_call_id: Option<&str>) -> ToolHookCall {
    let named = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let shown = if call.title.is_empty() { &call.kind } else { &call.title };
    ToolHookCall {
        tool_call_id: tool_call_id.filter(|id| !id.is_empty()).map(str::to_owned),
        tool: named(&call.tool_name).unwrap_or_else(|| shown.clone()),
        kind: call.kind.clone(),
        title: call.title.clone(),
        paths: call.locations.clone(),
        basis,
    }
}

/// Marks the abort a passed deadline sends.
fn deadline() -> OrreryError {
    OrreryError::plain("")
}

/// `run` within `ms`, abandoned with `outer`; an error on either. What it started goes on by
/// itself, told to stop through its signal, as an abandoned promise does.
async fn within<T: 'static>(
    ms: i64,
    outer: Option<&AbortSignal>,
    run: impl FnOnce(AbortSignal) -> LocalBoxFuture<'static, Result<T>>,
) -> Result<T> {
    if outer.is_some_and(AbortSignal::aborted) {
        return Err(deadline());
    }
    let controller = AbortController::new();
    let _follow = outer.map(|outer| {
        let controller = controller.clone();
        outer.on_abort(move |reason: &AbortReason| controller.abort(reason.clone()))
    });
    let signal = controller.signal();
    let work = orrery_base::spawn(run(signal.clone()));
    let limit = Duration::from_millis(u64::try_from(ms).unwrap_or(0).max(1));
    tokio::select! {
        biased;
        _ = signal.wait() => Err(deadline()),
        done = work => done.unwrap_or_else(|_| Err(deadline())),
        () = tokio::time::sleep(limit) => {
            controller.abort(deadline());
            Err(deadline())
        }
    }
}

/// Ask `hooks` about a call Orrery decided `explained`, and make the decision stricter by their
/// answer. A deny is returned as it is, and no hook is asked. Never weaker than `explained`.
pub async fn gate_tool_pre(
    hooks: Option<&Rc<dyn ToolHooks>>,
    explained: PermissionExplanation,
    call: &PolicyCall,
    tool_call_id: Option<&str>,
    signal: Option<&AbortSignal>,
) -> ToolPreGated {
    let before = explained.decision;
    let shown = match before {
        PermissionDecision::Allow => ToolPreDecision::Allow,
        PermissionDecision::Ask => ToolPreDecision::Ask,
        PermissionDecision::Deny => return ToolPreGated::unchanged(explained),
    };
    let Some(hooks) = hooks else {
        return ToolPreGated::unchanged(explained);
    };
    let query = ToolPreQuery {
        call: tool_hook_call(call, explained.basis, tool_call_id),
        decision: shown,
    };
    let asked = within(hooks.deadline_ms(), signal, |signal| {
        let hooks = hooks.clone();
        Box::pin(async move { hooks.tool_pre(query, signal).await })
    });
    // What the gate failed with is dropped: it may hold anything a hook wrote.
    let Ok(answer) = asked.await else {
        return ToolPreGated {
            explained: PermissionExplanation {
                decision: PermissionDecision::Deny,
                ..explained
            },
            hooks: Vec::new(),
            failed: true,
            before,
        };
    };
    let next = match answer.decision {
        ToolHookDecision::Continue => before,
        ToolHookDecision::Ask => stricter_decision(before, PermissionDecision::Ask),
        ToolHookDecision::Deny => stricter_decision(before, PermissionDecision::Deny),
    };
    if next == before {
        return ToolPreGated::unchanged(explained);
    }
    // Only the hooks whose answer is stricter than Orrery's own decision made it stricter.
    let raised = answer
        .hooks
        .into_iter()
        .flatten()
        .filter(|entry| strictness(entry_decision(entry)) > strictness(before))
        .take(8)
        .collect();
    ToolPreGated {
        explained: PermissionExplanation {
            decision: next,
            ..explained
        },
        hooks: raised,
        failed: false,
        before,
    }
}

fn entry_decision(entry: &ToolHookEntry) -> PermissionDecision {
    match entry.decision {
        ToolHookStricter::Ask => PermissionDecision::Ask,
        ToolHookStricter::Deny => PermissionDecision::Deny,
    }
}

/// What `gate_permission_request` made of an ask.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PermissionRequestGated {
    /// `false`: the ask goes on to a person as it was (`continue`).
    pub denied: bool,
    pub hooks: Vec<ToolHookEntry>,
}

/// Ask `hooks`' `permission.request` about an ask before it reaches a person. Only `deny` changes
/// anything; every failure leaves the ask as it was, and nothing here ever answers it.
pub async fn gate_permission_request(
    hooks: Option<&Rc<dyn ToolHooks>>,
    call: &PolicyCall,
    tool_call_id: Option<&str>,
    basis: PermissionBasis,
    options: &[PermissionOption],
    signal: Option<&AbortSignal>,
) -> PermissionRequestGated {
    let Some(hooks) = hooks.filter(|hooks| hooks.permission_request().is_some()) else {
        return PermissionRequestGated::default();
    };
    let query = PermissionRequestQuery {
        call: tool_hook_call(call, basis, tool_call_id),
        options: options
            .iter()
            .map(|option| PermissionRequestOption {
                id: option.option_id.clone(),
                label: option.name.clone(),
            })
            .collect(),
    };
    let asked = within(hooks.deadline_ms(), signal, |signal| {
        let hooks = hooks.clone();
        Box::pin(async move {
            let ask = hooks.permission_request().ok_or_else(deadline)?;
            ask.permission_request(query, signal).await
        })
    });
    match asked.await {
        Ok(answer) if answer.decision == PermissionRequestDecision::Deny => {
            // An entry that says anything but `deny` makes the whole list one that cannot be recorded.
            let named = answer.hooks.unwrap_or_default();
            let recordable = named.iter().all(|entry| entry.decision == ToolHookStricter::Deny);
            PermissionRequestGated {
                denied: true,
                hooks: named.into_iter().filter(|_| recordable).take(8).collect(),
            }
        }
        _ => PermissionRequestGated::default(),
    }
}

/// Every class of tool call an agent session can make (docs/agent-hook-coverage.md, "User `tool.pre`
/// hooks"), by who runs it and where it is decided. `coverage: required` is a claim about all of
/// them: a session is admitted only when each is either shown to the hooks or proven not to occur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallClass {
    /// The agent's own tools, run by the agent (shell, edits, reads, fetches, its subagents' calls).
    AgentBuiltin,
    /// MCP tools on servers the agent is configured with and calls itself.
    AgentMcp,
    /// MCP tools on servers Orrery runs and relays the calls to (#1125).
    OrreryMcpRelay,
    /// File reads and writes the agent asks Orrery to perform (ACP `fs/*`).
    OrreryFileGate,
    /// Orrery's own tools: project memory tools (#1398), the Claude route's step and read tools
    /// (#1142), the Codex app-server's Orrery tools. Each decides what it does when it runs; no hook
    /// is asked.
    OrreryTools,
    /// Tools that change only the agent's own state (`TodoWrite`, a typed result's
    /// `StructuredOutput`, plan updates). Allowed without the policy or a hook.
    StateOnly,
    /// The agent's question to a person (`AskUserQuestion`): a person answers it, never the policy
    /// or a hook.
    UserQuestion,
    /// Tools the model provider runs on its own side (hosted web search).
    ProviderHosted,
}

pub const TOOL_CALL_CLASSES: [ToolCallClass; 8] = [
    ToolCallClass::AgentBuiltin,
    ToolCallClass::AgentMcp,
    ToolCallClass::OrreryMcpRelay,
    ToolCallClass::OrreryFileGate,
    ToolCallClass::OrreryTools,
    ToolCallClass::StateOnly,
    ToolCallClass::UserQuestion,
    ToolCallClass::ProviderHosted,
];

impl ToolCallClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgentBuiltin => "agent-builtin",
            Self::AgentMcp => "agent-mcp",
            Self::OrreryMcpRelay => "orrery-mcp-relay",
            Self::OrreryFileGate => "orrery-file-gate",
            Self::OrreryTools => "orrery-tools",
            Self::StateOnly => "state-only",
            Self::UserQuestion => "user-question",
            Self::ProviderHosted => "provider-hosted",
        }
    }
}

/// How a session's route treats one class of call, as far as its configuration proves.
/// Anything not proven `Routed` or `Absent` is `NotRouted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallClassRouting {
    /// Every call of it that Orrery's policy does not deny is shown to `tool.pre` hooks.
    Routed,
    /// Some calls of it run, or may run, without any hook being shown them.
    NotRouted,
    /// The configuration proves no call of it runs (none is offered, or Orrery denies every one
    /// before anything runs).
    Absent,
}

/// The routing of each class in [`TOOL_CALL_CLASSES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolHookCoverage([ToolCallClassRouting; 8]);

impl ToolHookCoverage {
    fn all(routing: ToolCallClassRouting) -> Self {
        ToolHookCoverage([routing; 8])
    }

    fn with(mut self, class: ToolCallClass, routing: ToolCallClassRouting) -> Self {
        self.0[class as usize] = routing;
        self
    }

    pub fn of(&self, class: ToolCallClass) -> ToolCallClassRouting {
        self.0[class as usize]
    }
}

/// The parts of a session's configuration that decide which classes reach the hooks.
#[derive(Debug, Clone, Copy, Default)]
pub struct ToolHookRouteConfig<'a> {
    /// The agent's driver (`acp` when unset).
    pub driver: Option<&'a str>,
    /// The step is delegated to another Orrery daemon (`type: orrery-daemon`): no call reaches these hooks.
    pub delegated: bool,
    /// Orrery's project memory tools may be offered to the session.
    pub memory_tools: bool,
    /// The session is opened read-only (the Codex app-server is then given no Orrery tools).
    pub read_only: bool,
}

/// Which classes of tool call a session configured as `config` shows its `tool.pre` hooks
/// (docs/agent-hook-coverage.md). Read from the session's configuration, class by class; a class the
/// route may run without asking Orrery is `NotRouted`, however the route is named.
pub fn tool_hook_coverage(config: &ToolHookRouteConfig<'_>) -> ToolHookCoverage {
    use ToolCallClass::{AgentBuiltin, AgentMcp, OrreryFileGate, OrreryMcpRelay, OrreryTools, ProviderHosted};
    use ToolCallClassRouting::{Absent, NotRouted, Routed};
    let none = ToolHookCoverage::all(NotRouted);
    if config.delegated {
        return none;
    }
    let memory = if config.memory_tools { NotRouted } else { Absent };
    match config.driver.unwrap_or("acp") {
        // Three classes are left `NotRouted`. The step tools are offered wherever there is a host
        // (#1142), and allowed without a hook. `TodoWrite` (and a typed result's `StructuredOutput`)
        // are allowed before any hook. `AskUserQuestion` goes to a person, never to a hook.
        "claude-agent-sdk" => none
            // Every call Claude makes reaches the `PreToolUse` callback, subagents' and MCP calls included.
            .with(AgentBuiltin, Routed)
            // `strictMcpConfig`: Claude is given only Orrery's relayed servers and its own tools.
            .with(AgentMcp, Absent)
            // A relayed server's tool is a `mcp__…` call to Claude, seen in `PreToolUse` like any other.
            .with(OrreryMcpRelay, Routed)
            // Claude reads and writes files itself; there is no `fs/*` request on this route.
            .with(OrreryFileGate, Absent)
            // Orrery denies Claude's hosted search tools before any hook, so none of them runs.
            .with(ProviderHosted, Absent),
        // Codex runs what its sandbox policy allows without asking; only its asks reach the hooks.
        "codex-app-server" => none
            .with(OrreryMcpRelay, Absent)
            .with(OrreryFileGate, Absent)
            .with(OrreryTools, if config.read_only { memory } else { NotRouted }),
        // The agent runs what its own hook or settings let through without asking Orrery; Orrery's
        // file gate and MCP relay are decided in Orrery's process and always reach the hooks.
        "acp" => none
            .with(OrreryMcpRelay, Routed)
            .with(OrreryFileGate, Routed)
            .with(OrreryTools, memory),
        _ => none,
    }
}

/// The classes `coverage` does not show its hooks: what refuses a `coverage: required` hook.
pub fn uncovered_tool_call_classes(coverage: &ToolHookCoverage) -> Vec<ToolCallClass> {
    TOOL_CALL_CLASSES
        .into_iter()
        .filter(|class| coverage.of(*class) == ToolCallClassRouting::NotRouted)
        .collect()
}
