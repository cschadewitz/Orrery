//! Starting an agent and opening its session, and ending both again when that fails.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{
    AbortController, ErrorCode, OrreryError, Promise, Result, describe_error, json, silent_logger, system_clock,
};
use orrery_claude::launch::{claude_sdk_not_acp, claude_sdk_requested};
use orrery_codex::codex_app_server::{CodexAppServerBoundary, codex_app_server_refused};
use orrery_contracts::acp::{
    Implementation, InitializeRequest, InitializeResponse, LoadSessionRequest, McpServer, McpServerStdio, NameValue,
    NewSessionRequest, NewSessionResponse, PROTOCOL_VERSION, methods,
};
use orrery_contracts::agents::{
    AgentSecretDelivery, AgentSession, ContextRecoveryReason, ExtRequest, LocalMcpServer, LocalMcpStdioFallback,
    McpServerConfig, OpenSessionOptions, RelayMcpServers, STDIO_FALLBACK_CONFIRM_MS, SecretSpawnOptions,
    SessionContinuity, SessionContinuityMode, SessionContinuityReason, SessionMetaContext, SessionSecretPlan,
    SpawnAgentOptions, context_recovery_failure, normalize_session_config, orrery_client_info,
    with_startup_termination,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_guards::codex_exec_gate_session::{GatelessStart, codex_exec_gate_refused};
use orrery_guards::native_tool_hook_session::{
    CODEX_ADAPTER_NAMES, HooklessOpen, native_tool_hook_refused, native_tool_hook_requested,
};
use orrery_guards::permissions::PermissionEvalContext;
use orrery_guards::process_cleanup::process_cleanup;
use orrery_guards::secrets::{
    EnvSecretDelivery, check_secret_use, fill_mcp_secrets, plan_session_secrets, redact_error, redacting_logger,
};
use orrery_js::json as js_json;
use orrery_mcp::peer_tools_mcp::offered_orrery_peer_tools;
use orrery_mcp::{McpRelay, McpRelayOptions, RelayedMcpServer, offered_orrery_memory_tools};
use orrery_model::SessionConfigOption;
use orrery_model::secrets::literal_env;
use serde_json::Value;

use super::asks::SessionClient;
use super::session::{AcpSession, read};
use super::state::{Policies, Running, Shared, Values, is_local, judged_lanes};
use crate::sdk::connection::Connection;
use crate::tool_only::tool_only_refused;

const HANDSHAKE_TIMEOUT_MS: i64 = 30_000;

/// ACP's request that names a session, which Codex's adapter takes before any prompt (its `title` capability).
const SESSION_SET_TITLE: &str = "session/set_title";

/// The name Orrery gives a session of Codex's ACP adapter before its first prompt (#2507). The adapter
/// generates a title for an unnamed session: it sends the first prompt to a model of its own choosing, in
/// a second Codex thread that gets none of the session's settings. That thread reads Codex's own memories
/// although Orrery switched them off (#1399), has tools, and from codex-acp 2.18.0 on runs with hooks off,
/// Orrery's included (#705). A named session gets no such thread.
fn codex_session_title(agent_id: &str) -> String {
    format!("Orrery: {agent_id}")
}

/// Why this agent may not be opened over ACP this way, before anything starts.
fn refused(options: &OpenSessionOptions) -> Option<OrreryError> {
    let agent = &options.agent;
    // An ACP agent keeps its own tools (#1881): a caller that needs none is refused before any spawn.
    if options.own_tools_none {
        return Some(tool_only_refused(agent));
    }
    // Orrery's Codex gate route (#1026) admits nothing yet, so no launch takes it, with session metadata
    // or without: metadata is not an admission.
    if let Some(refused) = codex_exec_gate_refused(agent, GatelessStart::Launch) {
        return Some(refused);
    }
    // A `driver: claude-agent-sdk` agent (#1118) is never spoken to over ACP: its `command` is the
    // person's own `claude`, which is not an ACP agent.
    if claude_sdk_requested(agent) {
        return Some(claude_sdk_not_acp(&agent.id));
    }
    // ACP has no read-only session (#1176): a code review step never runs on it.
    if options.read_only {
        let message = format!(
            "agent {}: an ACP session cannot be opened read-only; only the codex-app-server driver runs a code \
             review step",
            agent.id
        );
        let error = OrreryError::new(ErrorCode::NotSupported, message);
        return Some(error.with_details(json!({ "agentId": agent.id })));
    }
    // The Codex app-server driver (#1154) is not ACP: this launch would start the Codex CLI as an ACP
    // agent, so it starts none, whatever the session metadata.
    if let Some(refused) = codex_app_server_refused(agent, CodexAppServerBoundary::Launch, None) {
        return Some(refused);
    }
    // An agent that asked for Orrery's tool hook is opened only by the session factory that installs it
    // (`session_meta`); any other caller (a probe, a tool) would run it unguarded.
    if options.session_meta.is_none()
        && let Some(refused) = native_tool_hook_refused(agent, HooklessOpen::OutsideFactory)
    {
        return Some(refused);
    }
    let resumes = options.resume_session_id.as_deref();
    if options.require_context_recovery && resumes.is_none_or(|id| orrery_js::string::trim(id).is_empty()) {
        return Some(context_recovery_failure(ContextRecoveryReason::MissingSessionId));
    }
    None
}

pub(super) async fn open(options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
    if let Some(refused) = refused(&options) {
        return Err(refused);
    }
    // Secret references (#336) are checked before anything starts; the host reads them as part of starting
    // the agent. From then on every error this session gives, the handshake's and each later call's, has
    // the values redacted, stderr tails included, so a caller can return or write it as it is.
    let (host, agent) = (&options.host, &options.agent);
    let plan = plan_session_secrets(&**host, agent, options.secrets.as_ref())?;
    let authorize = options.authorize_secret_use.as_ref();
    check_secret_use(&plan, host.id(), host.spec(), &agent.id, authorize).await?;
    let values = Values::default();
    let opened = open_planned(options, plan, values.clone()).await;
    opened.map_err(|error| redact_error(error, &values.all()))
}

/// The servers a session gives its agent, and how.
struct Servers {
    configured: Vec<McpServerConfig>,
    /// Orrery's own servers the session may serve.
    local: Vec<Rc<dyn LocalMcpServer>>,
    /// Only Orrery's own named servers over the relay, the configured ones in `session/new` (#376).
    local_only: bool,
}

impl Servers {
    fn of(options: &OpenSessionOptions, configured: Vec<McpServerConfig>) -> Self {
        let relays = !matches!(options.relay_mcp_servers, None | Some(RelayMcpServers::Always(false)));
        let only = options.relay_local_only.as_ref().filter(|_| !relays);
        let given = options.local_mcp_servers.iter().flatten();
        let local = given
            .filter(|server| only.is_none_or(|only| only.servers.iter().any(|name| name == server.name())))
            // A configured server keeps its name: Orrery's own server of that name is never served beside it
            // (the relay leaves it out too), so nothing is allowed or reported under a name it did not serve.
            .filter(|server| !configured.iter().any(|other| other.name == server.name()))
            .cloned()
            .collect();
        Servers {
            configured,
            local,
            local_only: only.is_some(),
        }
    }

    fn relay(&self, session: &Rc<Shared>, plan: &SessionSecretPlan) -> Option<McpRelay> {
        let options = &session.options;
        let relays = match &options.relay_mcp_servers {
            None | Some(RelayMcpServers::Always(false)) => self.local_only && !self.local.is_empty(),
            Some(RelayMcpServers::Always(true) | RelayMcpServers::When(_)) => {
                !self.configured.is_empty() || !self.local.is_empty()
            }
        };
        if !relays {
            return None;
        }
        let configured = self.configured.iter().filter(|_| !self.local_only);
        Some(McpRelay::new(McpRelayOptions {
            host: options.host.clone(),
            cwd: options.cwd.clone(),
            env: options.env.clone(),
            servers: configured
                .map(|server| RelayedMcpServer {
                    name: server.name.clone(),
                    command: server.command.clone(),
                    args: server.args.clone(),
                    env: literal_env(&server.env),
                })
                .collect(),
            local: self.local.clone(),
            withheld_env: plan.withheld_env.clone(),
            redact: session.values.redact(),
            admitted: session.admitted.clone(),
            authorize: session.authorize_mcp(),
            elicit: None,
            logger: session.logger.clone(),
            client_info: orrery_client_info(),
            start_timeout_ms: millis(options.mcp_start_timeout_ms),
            request_timeout_ms: millis(options.mcp_request_timeout_ms),
            exit_grace_ms: millis(options.exit_grace_ms),
        }))
    }

    /// The configured servers as `session/new` names them, with every reference resolved.
    fn as_configured(&self) -> impl Iterator<Item = McpServer> {
        self.configured.iter().map(|server| {
            McpServer::Stdio(McpServerStdio {
                name: server.name.clone(),
                command: server.command.clone(),
                args: server.args.clone(),
                env: named(&literal_env(&server.env)),
            })
        })
    }

    fn local_names(&self) -> Vec<String> {
        self.local.iter().map(|server| server.name().to_owned()).collect()
    }
}

fn named(env: &indexmap::IndexMap<String, String>) -> Vec<NameValue> {
    env.iter().map(|(name, value)| NameValue::new(name, value)).collect()
}

/// A setting in milliseconds, as a timer takes it.
fn millis(setting: Option<i64>) -> Option<u64> {
    setting.map(|ms| u64::try_from(ms).unwrap_or(0))
}

async fn open_planned(
    options: OpenSessionOptions,
    plan: SessionSecretPlan,
    values: Values,
) -> Result<Rc<dyn AgentSession>> {
    let logger = options.logger.clone().unwrap_or_else(silent_logger);
    let mut about = orrery_base::JsonObject::new();
    about.insert("agent".to_owned(), options.agent.id.clone().into());
    about.insert("host".to_owned(), options.host.id().into());
    let held = values.clone();
    let logger = redacting_logger(logger.child(about), Rc::new(move || held.all()));
    let clock = options.clock.clone().unwrap_or_else(system_clock);
    let policies = Rc::new(Policies {
        agent_id: options.agent.id.clone(),
        permissions: options.agent.permissions.clone(),
        files: options.permission_files.clone().unwrap_or_default(),
        logger: logger.clone(),
        warned: RefCell::default(),
    });
    let (judged, judged_read) = judged_lanes(&options, &policies, &values);
    let own_servers = options.local_mcp_servers.as_deref().unwrap_or_default();
    let session = Rc::new(Shared {
        id: new_id_at(IdPrefix::AgentSession, u64::try_from(clock.now()).unwrap_or(0)),
        roots: std::iter::once(&options.cwd)
            .chain(options.additional_directories.iter().flatten())
            .cloned()
            .collect(),
        local_host: is_local(&options),
        scope: PermissionEvalContext {
            workspace_cwd: Some(options.cwd.clone()),
            protected_paths: options.protected_paths.clone(),
        },
        admitted: match options.admission.clone() {
            Some(admission) => Promise::spawn(async move { admission.await.is_ok() }),
            None => Promise::resolved(true),
        },
        memory_tools: HashSet::from_iter(offered_orrery_memory_tools(own_servers)),
        peer_tools: HashSet::from_iter(offered_orrery_peer_tools(own_servers)),
        policies,
        logger,
        clock,
        values,
        acp_session_id: RefCell::default(),
        given_session_id: RefCell::default(),
        config_options: RefCell::default(),
        listeners: RefCell::default(),
        active: RefCell::default(),
        live: AbortController::new(),
        served_local: RefCell::default(),
        judged,
        judged_read,
        running: OnceCell::new(),
        options,
    });
    let servers = start(&session, &plan).await?;
    let failed = match handshake(&session, &servers).await {
        Ok(opened) => return Ok(Rc::new(opened)),
        Err(error) => error,
    };
    Err(give_up(&session, failed).await)
}

/// Starts the agent and connects to it.
async fn start(session: &Rc<Shared>, plan: &SessionSecretPlan) -> Result<Servers> {
    let options = &session.options;
    let SecretSpawnOptions { secrets, withheld_env } = match &options.secret_delivery {
        Some(delivery) => delivery.spawn_options(plan),
        None => EnvSecretDelivery.spawn_options(plan),
    };
    let spawn = SpawnAgentOptions {
        cwd: options.cwd.clone(),
        env: options.env.clone(),
        secrets,
        withheld_env,
    };
    let process = options.host.spawn_agent(&plan.agent, spawn).await?;
    let secrets = process.secret_values().unwrap_or_default();
    session.values.add(secrets.values().cloned());
    let values = session.values.all();
    if let Some(on_secret_values) = &options.on_secret_values
        && !values.is_empty()
    {
        on_secret_values(&values);
    }
    let servers = Servers::of(options, fill_mcp_secrets(plan, &secrets));
    let relay = servers.relay(session, plan);
    let client = Rc::new(SessionClient(session.clone()));
    let connection = Connection::open(process.stream()?, client, session.logger.clone());
    let exited = process.exited();
    let running = Running {
        cleanup: process_cleanup(process.clone(), millis(options.exit_grace_ms)),
        process,
        connection: connection.clone(),
        relay,
        codex_adapter: Cell::new(false),
        terminating: OnceCell::new(),
    };
    // Nothing was awaited since the connection opened, so nothing was read from it yet.
    let _ = session.running.set(running);
    // Losing the agent's transport ends everything the relay runs for it, not only the turn.
    let (closed, watching) = (connection.closed(), session.clone());
    orrery_base::spawn(async move {
        closed.await;
        watching.transport_gone("agent connection closed");
    });
    // A handle whose exit cannot be observed fails; that ends no turn.
    let watching = session.clone();
    orrery_base::spawn(async move {
        if exited.await.is_ok() {
            watching.transport_gone("agent process exited");
        }
    });
    Ok(servers)
}

/// The stdio stand-ins asked for (#1855), until each is ready and served. One that is not is released:
/// its credential is revoked.
#[derive(Default)]
struct StandIns(VecDeque<(String, Rc<dyn LocalMcpStdioFallback>)>);

impl Drop for StandIns {
    fn drop(&mut self) {
        for (_, stand_in) in self.0.drain(..) {
            stand_in.release();
        }
    }
}

impl Shared {
    /// The agent's answer, unread, if it comes in time.
    async fn within(
        &self,
        what: &str,
        request: Promise<Result<Value>>,
        timed_out: Option<OrreryError>,
    ) -> Result<Value> {
        let ms = self.options.handshake_timeout_ms.unwrap_or(HANDSHAKE_TIMEOUT_MS);
        let limit = Duration::from_millis(millis(Some(ms)).unwrap_or(0));
        let Ok(answer) = tokio::time::timeout(limit, request).await else {
            return Err(timed_out.unwrap_or_else(|| {
                OrreryError::new(ErrorCode::AgentTransport, format!("{what} timed out after {ms}ms"))
                    .with_details(json!({ "stderr": self.stderr_tail() }))
            }));
        };
        answer
    }

    fn opened_as(&self, acp_session_id: Option<Value>, taken: &NewSessionResponse) {
        let options: Vec<SessionConfigOption> =
            normalize_session_config(taken.config_options.as_deref(), taken.modes.as_ref());
        // A session named "" is as good as not named yet: every update is taken for its own. One that the agent
        // gave no name at all, or none that is a text, hears of none.
        let named = acp_session_id.as_ref().and_then(Value::as_str);
        *self.acp_session_id.borrow_mut() = (named != Some("")).then(|| named.unwrap_or_default().to_owned());
        *self.given_session_id.borrow_mut() = acp_session_id;
        *self.config_options.borrow_mut() = options;
    }
}

fn client_capabilities(options: &OpenSessionOptions) -> orrery_base::JsonObject {
    let mut capabilities = orrery_base::JsonObject::new();
    capabilities.insert("fs".to_owned(), json!({ "readTextFile": true, "writeTextFile": true }));
    capabilities.insert("terminal".to_owned(), false.into());
    // Form questions only, and only where somebody can be asked (#1133, #1169). URL elicitation would have
    // Orrery send a person to a page; it is not offered.
    if options.ask_elicitation.is_some() {
        capabilities.insert("elicitation".to_owned(), json!({ "form": {} }));
    }
    // Orrery can set boolean config options as well as selects.
    capabilities.insert("session".to_owned(), json!({ "configOptions": { "boolean": {} } }));
    capabilities
}

async fn handshake(session: &Rc<Shared>, servers: &Servers) -> Result<AcpSession> {
    let options = &session.options;
    let Some(Running {
        process,
        connection,
        relay,
        ..
    }) = session.running.get()
    else {
        return Err(OrreryError::new(ErrorCode::Internal, "the agent was not started"));
    };
    let hello = InitializeRequest {
        protocol_version: PROTOCOL_VERSION,
        client_capabilities: client_capabilities(options),
        client_info: Some(orrery_client_info()),
        meta: None,
    };
    let init = connection.request(methods::agent::INITIALIZE, js_json::to_value(&hello));
    let init: InitializeResponse = read(session.within("initialize", init, None).await?, "protocolVersion")?;
    let mut fields = json!({ "protocolVersion": init.protocol_version });
    if let Some(info) = &init.agent_info {
        fields["agentInfo"] = js_json::to_value(info);
    }
    session.logger.debug("initialized", fields);
    let capabilities = init.agent_capabilities.unwrap_or_default();
    let embedded_context = capabilities
        .prompt_capabilities
        .is_some_and(|prompt| prompt.embedded_context);
    if let Some(refusal) = &options.require_embedded_context
        && !embedded_context
    {
        return Err(refusal());
    }
    let agent_info = init.agent_info.map(|info| Implementation::new(info.name, info.version));
    let mcp_over_acp = capabilities.mcp_capabilities.is_some_and(|mcp| mcp.acp);
    let accepted = match &options.relay_mcp_servers {
        Some(RelayMcpServers::When(accepts)) => accepts(agent_info.as_ref()),
        None | Some(RelayMcpServers::Always(_)) => true,
    };
    let relayed = relay
        .as_ref()
        .filter(|_| !servers.local_only && accepted)
        // With only Orrery's own tools to give, an agent without MCP over ACP just goes without them.
        .filter(|_| mcp_over_acp || !servers.configured.is_empty());
    if relayed.is_some() && !mcp_over_acp {
        return Err(OrreryError::new(
            ErrorCode::AgentProtocol,
            "the agent cannot be given its MCP servers through Orrery: it does not offer MCP over ACP",
        )
        .with_details(json!({ "agent": options.agent.id })));
    }
    // Orrery's own servers beside the configured ones, for an agent that can take them (#376).
    let only = options.relay_local_only.as_ref().filter(|_| servers.local_only);
    let relayed_local = relay
        .as_ref()
        .filter(|_| mcp_over_acp)
        .filter(|_| only.is_some_and(|only| (only.agent)(agent_info.as_ref())));
    let mut served_local = Vec::new();
    let mut stand_ins = StandIns::default();
    let mcp_servers = match (relayed, relayed_local) {
        (Some(relay), _) => {
            served_local = servers.local_names();
            relay.declare()
        }
        (None, Some(relay)) => {
            served_local = servers.local_names();
            servers.as_configured().chain(relay.declare()).collect()
        }
        (None, None) => {
            let mut given: Vec<McpServer> = servers.as_configured().collect();
            // An accepted agent without MCP over ACP gets the stdio stand-ins of Orrery's own servers that name
            // one (#1855: `orrery mcp --toolset peers`), on a local host only (the stand-in reaches the daemon
            // on loopback), and only where the caller opted in (`stdio_fallback`). Their environment can hold a
            // session token, so every value is redacted from what Orrery records; the agent itself sees it (see
            // `RelayLocalOnly::stdio_fallback`). A stand-in is said to be served only once ready, after
            // `session/new`; one that is not is released.
            let offers = only.is_some_and(|only| only.stdio_fallback && (only.agent)(agent_info.as_ref()));
            if offers && !mcp_over_acp && session.local_host {
                for server in &servers.local {
                    let Some(stand_in) = server.stdio_fallback().await? else {
                        continue;
                    };
                    stand_ins.0.push_back((server.name().to_owned(), stand_in.clone()));
                    let secrets: Vec<String> = stand_in
                        .env()
                        .values()
                        .filter(|value| !value.is_empty())
                        .cloned()
                        .collect();
                    if !secrets.is_empty() {
                        session.values.add(secrets.iter().cloned());
                        if let Some(on_secret_values) = &options.on_secret_values {
                            on_secret_values(&secrets);
                        }
                    }
                    given.push(McpServer::Stdio(McpServerStdio {
                        name: server.name().to_owned(),
                        command: stand_in.command().to_owned(),
                        args: stand_in.args().to_vec(),
                        env: named(stand_in.env()),
                    }));
                }
            }
            given
        }
    };
    *session.served_local.borrow_mut() = served_local.clone();
    let codex = agent_info
        .as_ref()
        .is_some_and(|agent| CODEX_ADAPTER_NAMES.contains(&agent.name.as_str()));
    let meta = match &options.session_meta {
        Some(session_meta) => {
            let (asking, over) = (session.clone(), connection.clone());
            let ext: ExtRequest = Rc::new(move |method, params| {
                let session = asking.clone();
                let answer = over.request(&method, params.into());
                Box::pin(async move { session.within(&method, answer, None).await })
            });
            let context = SessionMetaContext {
                agent_info,
                ext,
                agent_pid: process.pid(),
                signal: session.live.signal(),
            };
            session_meta(context).await?
        }
        None => None,
    };
    let new_session = NewSessionRequest {
        cwd: options.cwd.clone(),
        additional_directories: options.additional_directories.clone(),
        mcp_servers,
        meta,
    };
    let resumes = options.resume_session_id.as_deref().filter(|id| !id.is_empty());
    let continuity = match resumes {
        Some(earlier) => load(session, connection, earlier, &new_session, capabilities.load_session).await?,
        None => SessionContinuityReason::New,
    };
    let mode = match continuity {
        SessionContinuityReason::LoadSupported => SessionContinuityMode::Loaded,
        SessionContinuityReason::New
        | SessionContinuityReason::LoadUnsupported
        | SessionContinuityReason::LoadFailed => SessionContinuityMode::Fresh,
    };
    if mode == SessionContinuityMode::Fresh {
        // Asked again here: a `session/load` that failed or timed out may have taken a while.
        session.authorize_delivery().await?;
        let created = connection.request(methods::agent::SESSION_NEW, js_json::to_value(&new_session));
        let created: NewSessionResponse = read(session.within("session/new", created, None).await?, "sessionId")?;
        session.opened_as(created.session_id.clone(), &created);
    }
    // Before any prompt: Codex's adapter would otherwise title the session by itself (#2507).
    if codex {
        if let Some(running) = session.running.get() {
            running.codex_adapter.set(true);
        }
        name_codex_session(session, connection).await?;
    }
    // The agent took the session: a listing made with a stand-in's credential has come by now, or comes
    // within the wait. That is readiness (something holding the credential reached Orrery), not proof the
    // stand-in made it, nor isolation. Only a ready one is served; the others' credentials are revoked.
    let confirm = only.and_then(|only| only.stdio_fallback_confirm_ms);
    let confirm = millis(Some(confirm.unwrap_or(STDIO_FALLBACK_CONFIRM_MS))).unwrap_or(0);
    while let Some((_, stand_in)) = stand_ins.0.front() {
        let ready = stand_in.clone().served(confirm).await?;
        if let Some((name, stand_in)) = stand_ins.0.pop_front() {
            if ready {
                served_local.push(name);
            } else {
                stand_in.release();
            }
        }
    }
    *session.served_local.borrow_mut() = served_local.clone();
    if let Some(on_session_continuity) = &options.on_session_continuity {
        on_session_continuity(SessionContinuity {
            mode,
            reason: continuity,
        });
    }
    let exited = process.exited();
    Ok(AcpSession {
        shared: session.clone(),
        acp_session_id: session.acp_id(),
        embedded_context,
        served_local,
        closed: connection.closed(),
        terminated: Promise::spawn(async move { exited.await.map(|_| ()) }),
    })
}

impl Shared {
    async fn authorize_delivery(&self) -> Result<()> {
        match &self.options.authorize_capability_delivery {
            Some(authorize) => authorize().await,
            None => Ok(()),
        }
    }
}

/// Restores an earlier session when the agent can, or says why a new one is opened instead.
async fn load(
    session: &Shared,
    connection: &Connection,
    earlier: &str,
    new_session: &NewSessionRequest,
    supported: bool,
) -> Result<SessionContinuityReason> {
    let required = session.options.require_context_recovery;
    if !supported {
        return if required {
            Err(context_recovery_failure(ContextRecoveryReason::LoadUnsupported))
        } else {
            Ok(SessionContinuityReason::LoadUnsupported)
        };
    }
    // Outside the load itself: a denial is the open's failure, never a failed load to fall back from. Nothing
    // waits between this and the request that delivers the servers.
    session.authorize_delivery().await?;
    let NewSessionRequest {
        cwd,
        additional_directories,
        mcp_servers,
        meta,
    } = new_session.clone();
    let request = LoadSessionRequest {
        session_id: earlier.to_owned(),
        cwd,
        additional_directories,
        mcp_servers,
        meta,
    };
    let restored = connection.request(methods::agent::SESSION_LOAD, js_json::to_value(&request));
    let timed_out = context_recovery_failure(ContextRecoveryReason::LoadTimeout).attach(LoadTimedOut);
    let restored = session.within("session/load", restored, Some(timed_out)).await;
    let restored = restored.and_then(|answer| match answer {
        // An answer too: the agent has loaded the session and has nothing to say about it.
        Value::Null => Ok(NewSessionResponse::default()),
        answer => read(answer, "configOptions"),
    });
    match restored {
        Ok(restored) => {
            session.opened_as(Some(earlier.into()), &restored);
            Ok(SessionContinuityReason::LoadSupported)
        }
        Err(error) if required && error.attached::<LoadTimedOut>().is_some() => Err(error),
        Err(_) if required => Err(context_recovery_failure(ContextRecoveryReason::LoadFailed)),
        Err(_) => Ok(SessionContinuityReason::LoadFailed),
    }
}

/// Names a session of Codex's ACP adapter. One that does not take the name is refused where the title's own
/// thread would break what Orrery promised for this session.
async fn name_codex_session(session: &Shared, connection: &Connection) -> Result<()> {
    let agent = &session.options.agent;
    let named = json!({ "sessionId": session.acp_id(), "title": codex_session_title(&agent.id) });
    let named = connection.request(SESSION_SET_TITLE, session.about_session(&named));
    let Err(error) = session.within(SESSION_SET_TITLE, named, None).await else {
        return Ok(());
    };
    // The title request's thread gets none of the session's settings, so it would break what Orrery promised
    // for this one: no Codex memories, or every call through Orrery's hook. Any other session goes on, its
    // title request made as the user's own Codex config says.
    let broken = if session.options.codex_own_memory_off {
        "Codex's own memories stay off (`ownMemory: off`)"
    } else if native_tool_hook_requested(agent) {
        "every call passes Orrery's hook (`nativeToolHook`)"
    } else {
        session.logger.warn(
            "the Codex adapter did not take a session title, so it may ask a model for one",
            json!({ "agent": agent.id, "error": describe_error(&error) }),
        );
        return Ok(());
    };
    let message = format!(
        "agent {}: this version of Codex's ACP adapter did not take a session title ({SESSION_SET_TITLE}), so it would \
         ask a model for one in a thread of its own, and Orrery cannot promise that {broken}. Install a version Orrery \
         supports (docs/agent-support.md)",
        agent.id
    );
    let details = json!({ "agentId": agent.id, "reason": "codex-session-title", "cause": describe_error(&error) });
    Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details))
}

/// Marks the failure of a load that got no answer in time.
struct LoadTimedOut;

/// Setup failed or was cancelled: ends what was started, and says what the caller is told.
async fn give_up(session: &Rc<Shared>, error: OrreryError) -> OrreryError {
    let failure = if error.is_orrery() {
        error.clone()
    } else {
        let message = format!(
            "ACP handshake with '{}' failed: {}",
            session.options.agent.id,
            error.message()
        );
        OrreryError::new(ErrorCode::AgentProtocol, message)
            .with_details(json!({ "stderr": session.stderr_tail() }))
            .with_cause(error.clone())
    };
    let ended = session.terminate(Some(error)).await;
    let Some(running) = session.running.get() else {
        return failure;
    };
    let failure = match ended {
        Ok(()) => failure,
        // Keep the handshake as the primary failure and retain it as the cause. The process may still be alive:
        // carry its exit so a caller counting live processes can wait for it.
        Err(cleanup) => {
            let mut details = failure.details().cloned().unwrap_or_default();
            details.insert("cleanup".to_owned(), js_json::to_value(&describe_error(&cleanup)));
            OrreryError::new(failure.code().clone(), failure.message())
                .with_details(Value::Object(details))
                .with_cause(failure.clone())
        }
    };
    with_startup_termination(failure, running.process.exited())
}
