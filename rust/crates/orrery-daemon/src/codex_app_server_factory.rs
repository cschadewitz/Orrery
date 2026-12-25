//! The session factory's mapping for an agent with `driver: codex-app-server` (#1154): the options
//! Orrery's runs give every session, as `open_codex_app_server_session` takes them, and a refusal,
//! never a silent drop, for each one the driver does not carry yet.
//!
//! The factory routes every local session for the driver here (#1154); it is experimental and not
//! qualified (#1165).
//!
//! From packages/cli/src/codex-app-server-factory.ts.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, OrreryError, Result, SystemClock};
use orrery_codex::codex_app_server_account::{CodexRateLimits, codex_agent_usage_limits, codex_limit_bucket};
use orrery_codex::codex_app_server_config::{CodexApprovalPolicy, CodexSandboxMode, CodexThreadPolicy};
use orrery_codex::codex_app_server_session::options::{
    CodexOfferedOrreryTools, CodexSessionContinuity, OpenCodexAppServerSessionOptions,
};
use orrery_contracts::agents::{
    AgentSecretDelivery, AgentUsageLimits, JudgeKinds, OpenSessionOptions, RelayMcpServers, SessionContinuity,
    SessionContinuityMode, SessionContinuityReason,
};
use orrery_guards::peer_tools::ORRERY_PEERS_SERVER;
use orrery_guards::secrets::EnvSecretDelivery;
use orrery_js::json::json;
use orrery_mcp::in_process_memory_server;
use orrery_model::features::feature_enabled;

const PEER_COLLABORATION_FLAG: &str = "peer-collaboration";

/// The thread policy every factory session runs with: Codex asks before acting outside a
/// workspace-write sandbox.
pub const CODEX_FACTORY_THREAD: CodexThreadPolicy = CodexThreadPolicy {
    approval_policy: CodexApprovalPolicy::OnRequest,
    sandbox: CodexSandboxMode::WorkspaceWrite,
};

/// `open_codex_app_server_session`'s options for a session the factory opens, with Orrery's own
/// files bound (`permission_files`, `protected_paths`), or a refusal naming the first option the
/// driver cannot carry.
pub fn codex_app_server_session_options(
    options: &OpenSessionOptions,
    orrery_version: &str,
) -> Result<OpenCodexAppServerSessionOptions> {
    let refuse = |what: &str, issue: Option<&str>| {
        let agent = &options.agent.id;
        let issue = issue.map(|issue| format!(" ({issue})")).unwrap_or_default();
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {agent} has driver: codex-app-server, which does not carry {what} yet{issue}. Orrery refuses \
                 the session rather than run it without; remove driver to run Codex through its ACP adapter."
            ),
        )
        .with_details(json!({ "agentId": agent, "option": what })))
    };
    // Directories Orrery's checks would treat as the agent's that Codex's sandbox would not.
    if options
        .additional_directories
        .as_ref()
        .is_some_and(|dirs| !dirs.is_empty())
    {
        return refuse("additional directories", None);
    }
    // The agent's own MCP servers are carried (#1163): Codex runs them for the thread, each call
    // asked about through Orrery's policy. Orrery's relay is the ACP route's, and refused below.
    let own_delivery = |delivery: &Rc<dyn AgentSecretDelivery>| delivery.kind() != EnvSecretDelivery.kind();
    if options.secret_delivery.as_ref().is_some_and(own_delivery) {
        return refuse("a secret delivery other than environment variables", None);
    }
    // The ACP and hook routes' own: nothing on this route would honour them.
    if options.session_meta.is_some() {
        return refuse("ACP session metadata", None);
    }
    if options.admission.is_some() {
        return refuse("a runtime admission", None);
    }
    if !matches!(options.relay_mcp_servers, None | Some(RelayMcpServers::Always(false))) {
        return refuse("relayed MCP servers", None);
    }
    if options.require_embedded_context.is_some() {
        return refuse("embedded context", None);
    }
    // `record_fs_operation` is the durable record of Orrery's own file executor, which every run
    // supplies. Orrery's read for Codex (#1173) would use it, but that read runs on Orrery's host,
    // outside Codex's sandbox, so it is not admitted for a step: nothing on this route invokes the
    // callback, and it is not carried. Codex's own reads and writes run inside its sandbox.
    if options.authorize_capability_delivery.is_some() {
        return refuse("capability delivery", None);
    }
    // The driver's judge advises on commands, on network access (#1184), on an MCP server's form and
    // on a delegated task (#1187). Edit advice is for writes Orrery performs itself, which this route
    // has none of; MCP calls are #1185 (parked); outside paths and plans have no ask on this route a
    // person is shown.
    let judges = options.judge_kinds.clone().unwrap_or_default();
    if judges.edit.is_some() || judges.mcp.is_some() {
        return refuse("a judge for edits or MCP calls", Some("#1185"));
    }
    if judges.outside_path.is_some() || judges.plan.is_some() {
        return refuse("a judge for outside paths or plans", Some("#1187"));
    }

    let mut agent = options.agent.clone();
    let mut thread = CODEX_FACTORY_THREAD;
    if options.read_only {
        // A code review step's session starts no MCP server (#1176): neither Codex's read-only
        // sandbox nor an ask covers what a server or its tools do, so the agent's servers, and the
        // secrets only they use, are left out of it. An ordinary session keeps them.
        agent.mcp_servers = Vec::new();
        // Nor can it write (#1176): Codex's sandbox is read-only.
        thread.sandbox = CodexSandboxMode::ReadOnly;
    }
    let mut mapped = OpenCodexAppServerSessionOptions::new(options.host.clone(), agent, options.cwd.clone(), thread);
    mapped.orrery_version = Some(orrery_version.to_owned());
    mapped.env = options.env.clone();
    mapped.logger = options.logger.clone();
    mapped.clock = options.clock.clone();
    mapped.secrets = options.secrets.clone();
    mapped.authorize_secret_use = options.authorize_secret_use.clone();
    mapped.ask_permission = options.ask_permission.clone();
    // Codex's questions and MCP servers' forms go to a person, as on the ACP route (#1170).
    mapped.ask_elicitation = options.ask_elicitation.clone();
    mapped.permission_files = options.permission_files.clone().unwrap_or_default();
    // The asks are checked against all of them; no writable root of the thread may overlap one the
    // agent may not write.
    if let Some(protected) = &options.protected_paths {
        mapped.protected_paths = [&protected.read_only[..], &protected.no_access].concat();
        mapped.policy_protected_paths = Some(protected.clone());
    }
    mapped.judge_permission = options.judge_permission.clone();
    mapped.judge_kinds = JudgeKinds {
        command: judges.command,
        // Advice on the network access a command ask carries, by host (#1184).
        network: judges.network,
        // Advice on an MCP server's form and on a delegated task (#1187).
        elicitation: judges.elicitation,
        prompt: judges.prompt,
        ..JudgeKinds::default()
    };
    mapped.on_permission = options.on_permission.clone();
    // The owner's `tool.pre` and `permission.request` hooks (#1939), when the engine was given any.
    mapped.tool_hooks = options.tool_hooks.clone();
    // Orrery's own step tools (#1173) in an ordinary session: the step's plan and its deliverables.
    // Not Orrery's read, which is admitted explicitly only (#1638 review). A code review's session
    // gets none (#1176).
    if !options.read_only {
        // The peer tools (#376; experimental `peer-collaboration`) join them in the `orrery`
        // namespace when the step's participant was offered them, and so do the project memory tools
        // (#1815) the owner opted in to, when the engine offers the run any.
        let offered = options.local_mcp_servers.as_deref().unwrap_or_default();
        let peers = offered.iter().find(|server| server.name() == ORRERY_PEERS_SERVER);
        let configured = options.agent.mcp_servers.iter().map(|server| server.name.as_str());
        mapped.orrery_tools = Some(CodexOfferedOrreryTools {
            read: false,
            peers: peers.filter(|_| feature_enabled(PEER_COLLABORATION_FLAG)).cloned(),
            memory: in_process_memory_server(offered, configured),
        });
    }
    // Run-level redaction: every secret value the app-server is given, before it says anything.
    if let Some(redact) = options.on_secret_values.clone() {
        mapped.on_secret_values = Some(Rc::new(move |values| {
            redact(values);
            Ok(())
        }));
    }
    mapped.resume_thread_id = options.resume_session_id.clone().filter(|id| !id.is_empty());
    mapped.require_context_recovery = options.require_context_recovery;
    if let Some(report) = options.on_session_continuity.clone() {
        mapped.on_session_continuity = Some(Rc::new(move |continuity| report(session_continuity(continuity))));
    }
    mapped.overrides.exit_grace_ms = options.exit_grace_ms.map(delay);
    mapped.cancel_grace_ms = options.cancel_grace_ms.map(delay);
    if let Some(report) = options.on_usage_limits.clone() {
        mapped.on_rate_limits = Some(usage_limits_reporter(report, options.clock.clone()));
    }
    Ok(mapped)
}

/// As `setTimeout` takes a negative time: at once.
fn delay(ms: i64) -> u64 {
    ms.try_into().unwrap_or(0)
}

fn session_continuity(continuity: CodexSessionContinuity) -> SessionContinuity {
    let (mode, reason) = match continuity {
        CodexSessionContinuity::New => (SessionContinuityMode::Fresh, SessionContinuityReason::New),
        CodexSessionContinuity::Loaded => (SessionContinuityMode::Loaded, SessionContinuityReason::LoadSupported),
        CodexSessionContinuity::LoadFailed => (SessionContinuityMode::Fresh, SessionContinuityReason::LoadFailed),
    };
    SessionContinuity { mode, reason }
}

/// The session's usage-limit reports, one bucket at a time, as the agent's usage limits (#1179):
/// every bucket known so far, and `None` once Codex's reports no longer hold.
fn usage_limits_reporter(
    report: Rc<dyn Fn(Option<AgentUsageLimits>)>,
    clock: Option<Rc<dyn Clock>>,
) -> Rc<dyn Fn(Option<&CodexRateLimits>)> {
    let clock = clock.unwrap_or_else(|| Rc::new(SystemClock));
    let buckets = RefCell::new(IndexMap::<String, CodexRateLimits>::new());
    Rc::new(move |limits| {
        let Some(limits) = limits else {
            buckets.borrow_mut().clear();
            return report(None);
        };
        let bucket = codex_limit_bucket(limits.limit_id.as_deref()).to_owned();
        buckets.borrow_mut().insert(bucket, limits.clone());
        let known = codex_agent_usage_limits(buckets.borrow().values(), &clock.iso_now());
        report(Some(known));
    })
}

#[cfg(test)]
mod tests;
