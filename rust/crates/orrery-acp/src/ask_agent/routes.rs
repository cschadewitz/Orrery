//! The three ways Orrery starts an agent to answer one question ([`super::asker`]): the Claude Agent SDK,
//! Codex's app-server and ACP, each on the agent's own sign-in.
//!
//! Every session is a new one in an empty directory, with a policy that denies every tool call:
//!
//! - **Claude Agent SDK**: no tools at all (`tool_only` with no servers, `orrery_claude::tool_only`), the
//!   caller's instructions as the whole system prompt, and no transcript kept.
//! - **Codex app-server**: an ephemeral thread with the caller's instructions, in the read-only sandbox.
//!   Codex's own tools remain, so a turn can still read files before Orrery hears of it.
//! - **ACP**: the agent as it ships. Its tools, its system prompt and its saved history are its own.
//!
//! Only `command`, `args`, literal `env` and the driver of the agent's config are used: none of its
//! permissions, MCP servers, hooks or Claude Code settings reach these sessions.
//!
//! From packages/agents/src/ask-agent/routes.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    AbortSignal, ErrorCode, JsonObject, LocalBoxFuture, Logger, OrreryError, Result, Signal, Subscription, json,
    process_env,
};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_claude::launch::{
    ClaudeSdkPreflightOptions, claude_sdk_preflight, daemon_env, is_claude_credential_variable,
};
use orrery_claude::session::{ClaudeSdkOneQuestion, ClaudeSdkSessionOptions, open_claude_sdk_session};
use orrery_claude::tool_only::ClaudeSdkToolOnly;
use orrery_codex::codex_app_server_account::{CodexAccountKind, CodexAccountStatus};
use orrery_codex::codex_app_server_config::{CodexApprovalPolicy, CodexSandboxMode, CodexThreadPolicy};
use orrery_codex::codex_app_server_session::open_codex_app_server_session;
use orrery_codex::codex_app_server_session::options::{
    CodexOneQuestion, CodexRecoveryLimits, CodexSessionOverrides, OpenCodexAppServerSessionOptions,
};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AskPermission, HostLayer, OpenSessionOptions, PermissionInfo,
    PromptOptions, SpawnAgentOptions,
};
use orrery_hosts::LocalHost;
use orrery_js::json::stringify;
use orrery_js::regexp;
use orrery_model::{AgentSpec, LOCAL_HOST_ID, LocalHost as LocalSpec};
use serde_json::Value;

use super::agent::{AgentAskAccount, AgentAskRoute, ask_route};
use crate::claude_mode::ClaudeModePin;
use crate::open_acp_session;

/// What an answer cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentAskUsage {
    /// Every input token the model read, cached ones included.
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// What one session is opened with.
pub struct AskRouteOptions {
    pub agent: AgentSpec,
    /// The Node process that holds the Claude Agent SDK.
    pub claude_adapter: Option<ClaudeAdapterProgram>,
    /// What the model is told, fixed for every question.
    pub system: String,
    /// The JSON Schema the answer is asked to match.
    pub schema: JsonObject,
    pub cwd: String,
    pub signal: AbortSignal,
    pub logger: Rc<dyn Logger>,
    /// Called when the agent does anything but answer.
    pub on_tool_use: Rc<dyn Fn()>,
}

/// What a session has said of itself so far, where its route reports it.
#[derive(Default)]
pub struct AskReport {
    pub account: Cell<AgentAskAccount>,
    /// The model behind the answer.
    pub model: RefCell<Option<String>>,
    pub usage: Cell<Option<AgentAskUsage>>,
}

/// A running session that waits for its question.
pub struct AskSession {
    pub session: Rc<dyn AgentSession>,
    pub report: Rc<AskReport>,
    pub version: Option<String>,
    /// Goes before the question's own text, on a route with no other place for the instructions.
    preamble: String,
    /// Asked for with the question, on a route that takes it there.
    output_schema: Option<JsonObject>,
    /// Keeps `report` up to date, on a route that reports in the session's updates.
    _reporting: Option<Subscription>,
}

impl AskSession {
    pub fn new(session: Rc<dyn AgentSession>, report: Rc<AskReport>) -> Self {
        AskSession {
            session,
            report,
            version: None,
            preamble: String::new(),
            output_schema: None,
            _reporting: None,
        }
    }

    /// The question as this route sends it.
    pub fn question(&self, text: &str) -> (String, PromptOptions) {
        let options = PromptOptions {
            output_schema: self.output_schema.clone(),
            ..PromptOptions::default()
        };
        (format!("{}{text}", self.preamble), options)
    }
}

pub type OpenAsk = Rc<dyn Fn(AskRouteOptions) -> LocalBoxFuture<'static, Result<AskSession>>>;

/// For tests: the host processes start on, the Codex opener's own stand-ins, and what opens a session in
/// place of the three routes.
#[derive(Clone, Default)]
pub struct AskRouteSeams {
    pub host: Option<Rc<dyn Fn() -> Rc<dyn AgentHost>>>,
    pub codex: CodexSessionOverrides,
    pub open: Option<OpenAsk>,
}

/// Variables of Orrery's own environment these agents do not inherit: any API key, and what chooses
/// Claude's account or provider. A question then runs on the agent's own sign-in unless the agent's
/// `env` sets a key itself.
fn withheld_from_ask(name: &str) -> bool {
    is_claude_credential_variable(name) || regexp!("(?:^|_)API_KEY$", "i").test(name)
}

fn schema_text(schema: &JsonObject) -> String {
    format!(
        "Answer with one JSON value that matches this JSON Schema, and nothing before or after it:\n{}",
        stringify(schema)
    )
}

/// A host whose agents do not inherit the withheld variables, and whose agent `stop` ends.
struct AskHost {
    host: Rc<dyn AgentHost>,
    signal: AbortSignal,
    started: RefCell<Option<Rc<dyn AgentProcessHandle>>>,
}

impl AskHost {
    fn stop(&self) {
        if let Some(process) = &*self.started.borrow() {
            // One that cannot be signalled is left to the open, which ends what it started.
            let _ = process.kill(Signal::TERM);
        }
    }
}

#[async_trait(?Send)]
impl HostLayer for AskHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(
        &self,
        agent: &AgentSpec,
        mut options: SpawnAgentOptions,
    ) -> Result<Rc<dyn AgentProcessHandle>> {
        let own = process_env().into_iter().map(|(name, _)| name);
        let withheld = options.withheld_env.get_or_insert_default();
        withheld.extend(own.filter(|name| withheld_from_ask(name)));
        let process = self.host.spawn_agent(agent, options).await?;
        *self.started.borrow_mut() = Some(process.clone());
        if self.signal.aborted() {
            self.stop();
        }
        Ok(process)
    }
}

/// Opens a session on a local host whose agents do not inherit the withheld variables. The Codex and ACP
/// openers take no signal, so a cancelled start stops the process they started instead.
async fn on_ask_host(
    signal: &AbortSignal,
    seams: &AskRouteSeams,
    open: impl AsyncFnOnce(Rc<dyn AgentHost>) -> Result<Rc<dyn AgentSession>>,
) -> Result<Rc<dyn AgentSession>> {
    let host = Rc::new(AskHost {
        host: match &seams.host {
            Some(host) => host(),
            None => Rc::new(LocalHost::new(LocalSpec::new(LOCAL_HOST_ID.to_owned()))),
        },
        signal: signal.clone(),
        started: RefCell::default(),
    });
    let stopping = host.clone();
    let _stopped_with_the_start = signal.on_abort(move |_| stopping.stop());
    open(host).await
}

/// Opens a session with the agent, by the route its driver chooses.
pub(super) async fn open_ask_session(o: AskRouteOptions, seams: &AskRouteSeams) -> Result<AskSession> {
    if let Some(open) = &seams.open {
        return open(o).await;
    }
    match ask_route(&o.agent) {
        AgentAskRoute::ClaudeAgentSdk => open_claude(o).await,
        AgentAskRoute::CodexAppServer => open_codex(o, seams).await,
        AgentAskRoute::Acp => open_acp(o, seams).await,
    }
}

/// Notes a decision on any call.
fn noted(o: &AskRouteOptions) -> Rc<dyn Fn(PermissionInfo)> {
    let on_tool_use = o.on_tool_use.clone();
    Rc::new(move |_| on_tool_use())
}

/// Answers nobody: the policy has already denied the call.
fn unanswered(o: &AskRouteOptions) -> AskPermission {
    let on_tool_use = o.on_tool_use.clone();
    Rc::new(move |_, _, _| {
        on_tool_use();
        Box::pin(async { Ok(None) })
    })
}

async fn open_claude(o: AskRouteOptions) -> Result<AskSession> {
    let Some(adapter) = o.claude_adapter.clone() else {
        let message = format!(
            "agent {} has driver: claude-agent-sdk, and Orrery was given no Node process to run it with",
            o.agent.id
        );
        return Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "agentId": o.agent.id })));
    };
    // Checked for every session, so a sign-out or another account is noticed at the next one.
    let preflight = claude_sdk_preflight(ClaudeSdkPreflightOptions {
        base_env: daemon_env()
            .into_iter()
            .filter(|(name, _)| !withheld_from_ask(name))
            .collect(),
        signal: Some(o.signal.clone()),
        ..ClaudeSdkPreflightOptions::new(&o.agent, o.cwd.clone())
    })
    .await?;
    let version = preflight.probe.version.clone();
    let report = Rc::new(AskReport::default());
    report.account.set(match preflight.probe.auth_method.as_str() {
        "claude.ai" | "oauth_token" => AgentAskAccount::Plan,
        "api_key" | "api_key_helper" => AgentAskAccount::ApiKey,
        _ => AgentAskAccount::Unknown,
    });

    let answering = report.clone();
    let mut options = ClaudeSdkSessionOptions::new(adapter, o.agent.clone(), LOCAL_HOST_ID, o.cwd.clone(), preflight);
    options.tool_only = Some(ClaudeSdkToolOnly { servers: Vec::new() });
    options.one_question = Some(ClaudeSdkOneQuestion {
        // The schema goes in as words: Claude Code's typed result is a tool of its own.
        system_prompt: format!("{}\n\n{}", o.system, schema_text(&o.schema)),
        on_model: Some(Rc::new(move |model| {
            *answering.model.borrow_mut() = Some(model.to_owned());
        })),
    });
    options.on_permission = Some(noted(&o));
    options.ask_permission = Some(unanswered(&o));
    options.signal = o.signal.clone();
    options.logger = o.logger.clone();
    let session = open_claude_sdk_session(options).await?;

    let counting = report.clone();
    let reporting = session.on_update(Box::new(move |event| {
        if let Some(usage) = claude_usage(&event.raw) {
            counting.usage.set(Some(usage));
        }
    }));
    Ok(AskSession {
        version: Some(version),
        _reporting: Some(reporting),
        ..AskSession::new(session, report)
    })
}

fn count(tokens: &Value, kind: &str) -> i64 {
    tokens[kind].as_i64().unwrap_or(0)
}

fn claude_usage(update: &SessionUpdate) -> Option<AgentAskUsage> {
    let SessionUpdate::UsageUpdate(update) = update else {
        return None;
    };
    let tokens = update.meta.as_ref()?.get("orrery")?.get("tokens")?;
    Some(AgentAskUsage {
        input_tokens: count(tokens, "input") + count(tokens, "cacheRead") + count(tokens, "cacheCreation"),
        output_tokens: count(tokens, "output"),
    })
}

fn codex_account(status: &CodexAccountStatus) -> AgentAskAccount {
    match status.kind {
        CodexAccountKind::Chatgpt => AgentAskAccount::Plan,
        CodexAccountKind::ApiKey => AgentAskAccount::ApiKey,
        CodexAccountKind::None | CodexAccountKind::AmazonBedrock | CodexAccountKind::Gcp => AgentAskAccount::Unknown,
    }
}

async fn open_codex(o: AskRouteOptions, seams: &AskRouteSeams) -> Result<AskSession> {
    let report = Rc::new(AskReport::default());
    let version = Rc::new(RefCell::new(None));
    let session = on_ask_host(&o.signal, seams, async |host| {
        let thread = CodexThreadPolicy {
            approval_policy: CodexApprovalPolicy::OnRequest,
            sandbox: CodexSandboxMode::ReadOnly,
        };
        let (signed_in, counting, started) = (report.clone(), report.clone(), version.clone());
        let mut options = OpenCodexAppServerSessionOptions::new(host, o.agent.clone(), o.cwd.clone(), thread);
        options.overrides = seams.codex.clone();
        options.one_question = Some(CodexOneQuestion {
            instructions: o.system.clone(),
        });
        options.on_permission = Some(noted(&o));
        options.ask_permission = Some(unanswered(&o));
        options.on_account = Some(Rc::new(move |status| signed_in.account.set(codex_account(status))));
        options.on_codex_version = Some(Rc::new(move |version| {
            *started.borrow_mut() = Some(version.to_owned());
        }));
        options.on_token_usage = Some(Rc::new(move |usage| {
            let total = &usage["total"];
            counting.usage.set(Some(AgentAskUsage {
                input_tokens: count(total, "inputTokens"),
                output_tokens: count(total, "outputTokens"),
            }));
        }));
        // One question never outlives its app-server.
        options.recovery = CodexRecoveryLimits {
            crash_limit: 0,
            ..CodexRecoveryLimits::default()
        };
        options.logger = Some(o.logger.clone());
        open_codex_app_server_session(options).await
    })
    .await?;
    Ok(AskSession {
        version: version.take(),
        output_schema: Some(o.schema),
        ..AskSession::new(session, report)
    })
}

async fn open_acp(o: AskRouteOptions, seams: &AskRouteSeams) -> Result<AskSession> {
    let version = Rc::new(RefCell::new(None));
    // In Manual mode, a call Claude Code's own rules do not settle is asked here and denied below. In the
    // adapter's own mode Claude Code decides those too. Its rules can still allow a call, so `own_tools` stays
    // "present".
    let mode = ClaudeModePin::new();
    let session = on_ask_host(&o.signal, seams, async |host| {
        let started = version.clone();
        let mut options = OpenSessionOptions::new(host, o.agent.clone(), o.cwd.clone());
        options.on_permission = Some(noted(&o));
        options.ask_permission = Some(unanswered(&o));
        options.session_meta = Some(mode.session_meta(Some(Rc::new(move |context| {
            *started.borrow_mut() = context.agent_info.map(|info| format!("{} {}", info.name, info.version));
            Box::pin(async { Ok(None) })
        }))));
        options.logger = Some(o.logger.clone());
        mode.guard(open_acp_session(options).await?).await
    })
    .await?;
    Ok(AskSession {
        version: version.take(),
        preamble: format!("{}\n\n{}\n\n", o.system, schema_text(&o.schema)),
        // ACP does not say whose account an agent runs on.
        ..AskSession::new(session, Rc::new(AskReport::default()))
    })
}
