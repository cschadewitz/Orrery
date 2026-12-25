//! Orrery runs a session's MCP servers itself and serves them to the agent (#704): over the ACP
//! connection, or through [`McpRelay::serve`] for a transport of another kind. The agent is told
//! each server's name and nothing else. A server starts, with its secrets, only for a request made
//! after the session is admitted, and every request is decided again at the moment it is handed to
//! the server.
//!
//! Servers Orrery answers in its own process (#1398) go through the same checks.
//!
//! From packages/agents/src/mcp-relay.ts.

mod upstream;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    AbortController, AbortReason, AbortSignal, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result,
    describe_error, finish,
};
use orrery_contracts::acp::{Implementation, McpServer, RequestError};
use orrery_contracts::agents::{AgentHost, LocalMcpCallContext, LocalMcpServer, LocalMcpToolResult};
use orrery_guards::memory_tool_names::{ORRERY_MEMORY_SERVER, is_orrery_memory_tool};
use orrery_js::string;
use serde_json::{Map, Value, json};

use crate::mcp_over_acp::{
    MCP_META_CLIENT_CAPABILITIES, MCP_META_CLIENT_INFO, MCP_META_PROTOCOL_VERSION, McpMessageParams,
    McpOverAcpProvider, McpProtocolError, McpRequestHandler, McpServerRegistration,
};
use upstream::{Server, Upstream};

/// One MCP server of the agent's configuration, its secrets filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayedMcpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: IndexMap<String, String>,
}

/// The `ORRERY_MEMORY_TOOLS` a session's local servers offer, by tool name: what the owner opted in
/// to for this session. Only these are allowed by default at the agent's own permission asks and
/// its pre-tool hook, as at the relay; a configured server of the same name is never local.
pub fn offered_orrery_memory_tools(servers: &[Rc<dyn LocalMcpServer>]) -> Vec<String> {
    servers
        .iter()
        .filter(|server| server.name() == ORRERY_MEMORY_SERVER)
        .flat_map(|server| server.tools())
        .filter(|tool| is_orrery_memory_tool(ORRERY_MEMORY_SERVER, &tool.name))
        .map(|tool| tool.name.clone())
        .collect()
}

/// One allowed call of a local server's tool, on the relay and on the routes that answer Orrery's tools
/// in process (#1815). It ends with `signal`, except that a write already landing is waited for, so its
/// answer is what happened. It never fails: Orrery's own tool is advice, and its failure is a tool
/// error for the agent to work around, not the turn's end.
pub async fn call_local_mcp_tool(
    server: &Rc<dyn LocalMcpServer>,
    tool: &str,
    args: Value,
    signal: &AbortSignal,
    turn_id: Option<String>,
    tool_call_id: Option<String>,
    logger: &dyn Logger,
) -> LocalMcpToolResult {
    let did_not_answer =
        |reason: McpRelayFailureReason| LocalMcpToolResult::error(format!("{tool} did not answer: {}", reason.text()));
    if let Some(reason) = signal.reason() {
        return did_not_answer(why_aborted(&reason));
    }
    let committed = Rc::new(Cell::new(false));
    let context = LocalMcpCallContext {
        turn_id,
        committing: Some({
            let (committed, signal) = (committed.clone(), signal.clone());
            Rc::new(move || {
                if let Some(reason) = signal.reason() {
                    return Err(OrreryError::foreign(RelayFailure(why_aborted(&reason))));
                }
                committed.set(true);
                Ok(())
            })
        }),
        tool_call_id,
    };
    let answering = {
        let (server, tool, signal) = (server.clone(), tool.to_owned(), signal.clone());
        Promise::spawn(async move { server.call(&tool, args, signal, context).await })
    };
    match until_aborted_unless(answering, signal, &committed).await {
        Ok(Ok(answer)) => answer,
        Err(reason) => did_not_answer(reason),
        Ok(Err(error)) => match error.downcast_ref::<RelayFailure>() {
            Some(RelayFailure(reason)) => did_not_answer(*reason),
            None => {
                logger.warn(
                    "local MCP tool failed",
                    json!({ "server": server.name(), "tool": tool, "error": describe_error(&error) }),
                );
                did_not_answer(McpRelayFailureReason::Failed)
            }
        },
    }
}

/// Decides one request at dispatch time, after admission. The signal aborts when the request is
/// cancelled or its deadline passes: an ask it is waiting on is retired then, and the relay stops
/// waiting on it at once either way. It fails to refuse, and returns the check to run in the same
/// step the request is written to the server, plus the signal that ends the request with the turn
/// or session it belongs to.
pub type AuthorizeRelayCall = Rc<
    dyn Fn(
        McpRelayCall,
        AbortSignal,
        Option<McpRelayContext>,
    ) -> LocalBoxFuture<'static, Result<Rc<dyn McpRelayDispatch>>>,
>;

/// Puts a form a server asks for during a tool call to a person (#1135). The signal aborts with the
/// tool call the form belongs to.
pub type RelayElicit = Rc<
    dyn Fn(
        McpRelayElicitation,
        AbortSignal,
        Option<McpRelayContext>,
    ) -> LocalBoxFuture<'static, Result<McpRelayElicitationResult>>,
>;

#[derive(Clone)]
pub struct McpRelayOptions {
    pub host: Rc<dyn AgentHost>,
    pub cwd: String,
    /// The process environment the session's agent was given, for the servers too.
    pub env: Option<IndexMap<String, String>>,
    /// Variables of Orrery's own environment the session withholds from the agent, and so from its
    /// servers.
    pub withheld_env: Vec<String>,
    /// Replaces the session's secret values in text that leaves Orrery.
    pub redact: Rc<dyn Fn(&str) -> String>,
    pub servers: Vec<RelayedMcpServer>,
    /// Orrery's own servers, answered in this process (#1398).
    pub local: Vec<Rc<dyn LocalMcpServer>>,
    /// Fulfils true once the session may be served; false refuses every request.
    pub admitted: Promise<bool>,
    pub logger: Rc<dyn Logger>,
    pub client_info: Implementation,
    pub authorize: AuthorizeRelayCall,
    /// `None`: a form a server asks for is refused.
    pub elicit: Option<RelayElicit>,
    /// How long a server has to answer `initialize` before it is stopped.
    pub start_timeout_ms: Option<u64>,
    /// How long one relayed request may take.
    pub request_timeout_ms: Option<u64>,
    pub exit_grace_ms: Option<u64>,
}

/// What a transport other than ACP knows about a request and passes on to `authorize`
/// ([`McpRelay::serve`]): on the Claude Agent SDK route (#1125), the tool use Claude says the call
/// belongs to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpRelayContext {
    pub tool_use_id: Option<String>,
}

/// A form a relayed server asks for (`elicitation/create`), as the server sent it.
#[derive(Clone, Debug, PartialEq)]
pub struct McpRelayElicitation {
    pub server: String,
    pub message: String,
    pub requested_schema: Option<Value>,
}

/// The answer a relayed server gets: only these three shapes ever reach it.
#[derive(Clone, Debug, PartialEq)]
pub enum McpRelayElicitationResult {
    Accept { content: JsonObject },
    Decline,
    Cancel,
}

impl McpRelayElicitationResult {
    pub fn to_json(&self) -> Value {
        match self {
            McpRelayElicitationResult::Accept { content } => json!({ "action": "accept", "content": content }),
            McpRelayElicitationResult::Decline => json!({ "action": "decline" }),
            McpRelayElicitationResult::Cancel => json!({ "action": "cancel" }),
        }
    }
}

/// One relayed request as a transport hands it over: the method, its params, and its cancellation.
pub type McpRelayOperation = crate::mcp_over_acp::McpRequest;

/// One request the agent sent a relayed server, as `authorize` sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct McpRelayCall {
    pub server: String,
    pub request: McpRelayRequest,
    /// The server is one of Orrery's own local servers (#1398), not a configured one.
    pub local: bool,
}

/// The requests Orrery relays. All but `ToolsCall` only describe the server and act on nothing:
/// they are allowed in a live session (`MCP_RELAY_LISTING_METHODS`).
#[derive(Clone, Debug, PartialEq)]
pub enum McpRelayRequest {
    ServerDiscover,
    ToolsList,
    Ping,
    ToolsCall { tool: String, arguments: Option<Value> },
}

impl McpRelayRequest {
    pub fn method(&self) -> &'static str {
        match self {
            McpRelayRequest::ServerDiscover => "server/discover",
            McpRelayRequest::ToolsList => "tools/list",
            McpRelayRequest::Ping => "ping",
            McpRelayRequest::ToolsCall { .. } => "tools/call",
        }
    }

    fn read(method: &str, params: Option<&JsonObject>) -> Option<Self> {
        match method {
            "server/discover" => Some(McpRelayRequest::ServerDiscover),
            "tools/list" => Some(McpRelayRequest::ToolsList),
            "ping" => Some(McpRelayRequest::Ping),
            "tools/call" => {
                let tool = params?.get("name")?.as_str()?;
                (!tool.is_empty()).then(|| McpRelayRequest::ToolsCall {
                    tool: tool.to_owned(),
                    arguments: params.and_then(|params| params.get("arguments")).cloned(),
                })
            }
            _ => None,
        }
    }
}

#[async_trait(?Send)]
pub trait McpRelayDispatch {
    /// Fails if the request may no longer go out; run in the same step that sends it.
    fn dispatch(&self) -> Result<()>;

    /// Decides again, on the policy as it is now, whether the request may go out: fails if it may
    /// not. The relay calls it when the request reaches the head of the line to the server (and for
    /// `server/discover`, once the server has started), then `dispatch`.
    async fn recheck(&self) -> Result<()>;

    /// Aborts when the turn or session the request belongs to ends.
    fn signal(&self) -> &AbortSignal;

    /// The session's turn a `tools/call` belongs to, for a local tool's per-turn bounds.
    fn turn_id(&self) -> Option<&str> {
        None
    }
}

/// The default for `start_timeout_ms`.
pub const MCP_RELAY_START_TIMEOUT_MS: u64 = 30_000;
/// The default for `request_timeout_ms`.
pub const MCP_RELAY_REQUEST_TIMEOUT_MS: u64 = 10 * 60_000;

/// The MCP protocol version Orrery opens a real server with. Servers answer with theirs.
pub const RELAY_UPSTREAM_PROTOCOL_VERSION: &str = "2025-06-18";
/// What Orrery tells the agent it speaks, over ACP.
pub const RELAY_PROTOCOL_VERSION: &str = "2026-07-28";
const NOT_ADMITTED: i64 = -32002;
const REFUSED: i64 = -32001;
const UPSTREAM_FAILED: i64 = -32603;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
/// The longest message from a server's error that reaches the agent.
pub const MCP_RELAY_ERROR_MESSAGE_LIMIT: usize = 500;

/// Why a relayed request failed on Orrery's side: a fixed set, so no free text reaches the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpRelayFailureReason {
    SessionClosed,
    StartTimeout,
    StartFailed,
    ServerExited,
    WriteFailed,
    Deadline,
    Cancelled,
    InvalidResponse,
    Failed,
}

impl McpRelayFailureReason {
    pub fn as_str(self) -> &'static str {
        match self {
            McpRelayFailureReason::SessionClosed => "session-closed",
            McpRelayFailureReason::StartTimeout => "start-timeout",
            McpRelayFailureReason::StartFailed => "start-failed",
            McpRelayFailureReason::ServerExited => "server-exited",
            McpRelayFailureReason::WriteFailed => "write-failed",
            McpRelayFailureReason::Deadline => "deadline",
            McpRelayFailureReason::Cancelled => "cancelled",
            McpRelayFailureReason::InvalidResponse => "invalid-response",
            McpRelayFailureReason::Failed => "failed",
        }
    }

    fn text(self) -> &'static str {
        match self {
            McpRelayFailureReason::SessionClosed => "the session closed",
            McpRelayFailureReason::StartTimeout => "the server did not finish starting in time",
            McpRelayFailureReason::StartFailed => "the server could not be started",
            McpRelayFailureReason::ServerExited => "the server exited",
            McpRelayFailureReason::WriteFailed => "the request could not be written to the server",
            McpRelayFailureReason::Deadline => "the request's deadline passed",
            McpRelayFailureReason::Cancelled => "the request was cancelled",
            McpRelayFailureReason::InvalidResponse => "the server's answer was not valid",
            McpRelayFailureReason::Failed => "the request failed",
        }
    }
}

/// A failure on Orrery's side, as the reason a signal is aborted with.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("{}", .0.text())]
struct RelayFailure(McpRelayFailureReason);

/// How a request to a server ended without a result.
#[derive(Clone, Debug)]
enum Fault {
    Failed(McpRelayFailureReason),
    /// The request's authority no longer held when it reached the transport.
    Refused(String),
    /// The error the server answered, bounded and redacted when it was read.
    Answered(McpProtocolError),
}

/// A session's MCP servers. Clones are the same relay.
#[derive(Clone)]
pub struct McpRelay {
    inner: Rc<Inner>,
}

type Starting = Promise<std::result::Result<Upstream, McpRelayFailureReason>>;

struct Inner {
    options: McpRelayOptions,
    provider: McpOverAcpProvider,
    /// Each server's latest start, numbered so that one that ended forgets only itself.
    started: RefCell<IndexMap<String, (u64, Starting)>>,
    starts: Cell<u64>,
    registrations: RefCell<Vec<McpServerRegistration>>,
    closing: Cell<bool>,
    /// Aborted by `close`: stops servers that are running and servers still starting.
    stopping: AbortController,
    /// Every server that was spawned and not stopped, whether or not it finished starting.
    running: RefCell<Vec<Rc<Server>>>,
}

impl McpRelay {
    pub fn new(options: McpRelayOptions) -> Self {
        McpRelay {
            inner: Rc::new(Inner {
                options,
                provider: McpOverAcpProvider::new(),
                started: RefCell::default(),
                starts: Cell::new(0),
                registrations: RefCell::default(),
                closing: Cell::new(false),
                stopping: AbortController::new(),
                running: RefCell::default(),
            }),
        }
    }

    /// Answers the agent's `mcp/message` requests.
    pub async fn handle_request(
        &self,
        message: McpMessageParams,
        cancelled: AbortSignal,
    ) -> std::result::Result<Value, RequestError> {
        self.inner.provider.handle_request(message, cancelled).await
    }

    /// Registers every server for `handle_request`; pass the declarations in `session/new`.
    pub fn declare(&self) -> Vec<McpServer> {
        let options = &self.inner.options;
        let mut declarations = Vec::new();
        let mut register = |name: &str, handler: McpRequestHandler| {
            let registration = self.inner.provider.register_server(name, handler);
            declarations.push(McpServer::Acp(registration.declaration()));
            self.inner.registrations.borrow_mut().push(registration);
        };
        for server in &options.servers {
            let (relay, server) = (self.clone(), Rc::new(server.clone()));
            register(
                &server.clone().name,
                Rc::new(move |operation| {
                    let (inner, server) = (relay.inner.clone(), server.clone());
                    Box::pin(async move { inner.relayed(&server, operation, None).await })
                }),
            );
        }
        for server in &options.local {
            // A configured server keeps its name: Orrery's own is left out rather than shadow it.
            if options
                .servers
                .iter()
                .any(|configured| configured.name == server.name())
            {
                continue;
            }
            let (relay, server) = (self.clone(), server.clone());
            register(
                server.clone().name(),
                Rc::new(move |operation| {
                    let (inner, server) = (relay.inner.clone(), server.clone());
                    Box::pin(async move { inner.answered_here(&server, operation).await })
                }),
            );
        }
        declarations
    }

    /// The same handling for a transport that is not ACP (#1125): one request to the configured
    /// server named `server`, with every check a request over ACP gets. Resolves to the result;
    /// refuses or fails with an error whose code and message are what the agent may be told. The
    /// request runs to its end whether or not anybody waits: abort its signal to end it.
    pub async fn serve(
        &self,
        server: &str,
        operation: McpRelayOperation,
        context: Option<McpRelayContext>,
    ) -> std::result::Result<JsonObject, McpProtocolError> {
        let Some(server) = self.inner.options.servers.iter().find(|s| s.name == server).cloned() else {
            return Err(McpProtocolError::new(
                METHOD_NOT_FOUND,
                format!("no MCP server \"{server}\" in this session"),
                None,
            ));
        };
        let inner = self.inner.clone();
        finish(async move { inner.relayed(&server, operation, context).await }).await
    }

    /// Stops every server Orrery started. Every request ends as this is called; what is returned waits for the
    /// servers.
    pub fn close(&self) -> impl Future<Output = ()> + 'static {
        let inner = self.inner.clone();
        inner.closing.set(true);
        inner
            .stopping
            .abort(OrreryError::foreign(RelayFailure(McpRelayFailureReason::SessionClosed)));
        finish(async move {
            let registrations = inner.registrations.borrow_mut().split_off(0);
            futures_util::future::join_all(registrations.iter().map(McpServerRegistration::dispose)).await;
            // Each takes itself off the list.
            let running = inner.running.borrow().clone();
            futures_util::future::join_all(running.iter().map(Server::stop)).await;
        })
    }
}

struct Admitted {
    call: McpRelayCall,
    gate: Rc<dyn McpRelayDispatch>,
}

impl Inner {
    /// The server, started if it is not running.
    fn upstream(self: &Rc<Self>, server: &RelayedMcpServer) -> Starting {
        if let Some((_, starting)) = self.started.borrow().get(&server.name) {
            return starting.clone();
        }
        let start = self.starts.replace(self.starts.get() + 1);
        // Called once when the server failed to start or can no longer be used: it is started again
        // on the next request, unless it was replaced already.
        let forget = {
            let (relay, name) = (Rc::downgrade(self), server.name.clone());
            Rc::new(move || {
                let Some(relay) = relay.upgrade() else { return };
                let mut started = relay.started.borrow_mut();
                if started.get(&name).is_some_and(|(latest, _)| *latest == start) {
                    started.shift_remove(&name);
                }
            })
        };
        let (relay, own) = (self.clone(), server.clone());
        let starting = Promise::spawn(async move {
            let upstream = upstream::start(&relay, &own, forget.clone()).await;
            if upstream.is_err() {
                forget();
            }
            upstream
        });
        self.started
            .borrow_mut()
            .insert(server.name.clone(), (start, starting.clone()));
        starting
    }

    fn timeout_ms(&self) -> u64 {
        self.options.request_timeout_ms.unwrap_or(MCP_RELAY_REQUEST_TIMEOUT_MS)
    }

    /// Admission, then `authorize`: what every request passes before anything acts on it. The
    /// request's deadline runs from its arrival, and with cancellation it bounds every wait the
    /// request makes: admission, deciding it (and retiring any ask), and whatever follows.
    async fn admit(
        &self,
        name: &str,
        operation: &McpRelayOperation,
        deadline: &AbortSignal,
        local: Option<&Rc<dyn LocalMcpServer>>,
        context: Option<McpRelayContext>,
    ) -> std::result::Result<Admitted, McpProtocolError> {
        let logger = &self.options.logger;
        let early = AbortSignal::any([&operation.signal, &self.stopping.signal(), deadline]);
        let admitted = early
            .race(self.options.admitted.clone())
            .await
            .map_err(|r| aborted(&r))?;
        if !admitted {
            logger.warn(
                "MCP request refused: the session was not admitted",
                json!({ "server": name, "method": operation.method }),
            );
            return Err(McpProtocolError::new(
                NOT_ADMITTED,
                "the session was not admitted",
                None,
            ));
        }
        if self.closing.get() {
            return Err(failure(McpRelayFailureReason::SessionClosed));
        }
        let Some(request) = McpRelayRequest::read(&operation.method, operation.params.as_ref()) else {
            logger.warn(
                "MCP request refused: Orrery does not relay this method",
                json!({ "server": name, "method": operation.method }),
            );
            return Err(McpProtocolError::new(
                METHOD_NOT_FOUND,
                format!("{} is not relayed by Orrery", operation.method),
                None,
            ));
        };
        // A local server answers only for the tools it offers: nothing is decided for any other.
        if let (Some(local), McpRelayRequest::ToolsCall { tool, .. }) = (local, &request)
            && !local.tools().iter().any(|offered| offered.name == *tool)
        {
            return Err(McpProtocolError::new(
                INVALID_PARAMS,
                format!("no tool \"{}\" on {}", bounded(tool, 100), local.name()),
                None,
            ));
        }
        // A request that has already ended is not decided at all: no ask is started for it.
        if let Some(reason) = early.reason() {
            return Err(aborted(&reason));
        }
        let call = McpRelayCall {
            server: name.to_owned(),
            request,
            local: local.is_some(),
        };
        // The deciding goes on when the request ends first: it retires its own ask.
        let deciding = Promise::spawn((self.options.authorize)(call.clone(), early.clone(), context));
        match early.race(deciding).await.map_err(|r| aborted(&r))? {
            Ok(gate) => Ok(Admitted { call, gate }),
            Err(error) => {
                logger.warn(
                    "MCP request refused",
                    json!({ "server": name, "method": operation.method, "reason": error.message() }),
                );
                Err(self.refused(error.message()))
            }
        }
    }

    fn refused(&self, why: &str) -> McpProtocolError {
        let why = bounded(&(self.options.redact)(why), MCP_RELAY_ERROR_MESSAGE_LIMIT);
        McpProtocolError::new(REFUSED, format!("not allowed: {why}"), None)
    }

    /// Decided again on the policy as it is now, then sent: for a request Orrery answers itself.
    async fn hand_off(
        &self,
        gate: &Rc<dyn McpRelayDispatch>,
        signal: &AbortSignal,
    ) -> std::result::Result<(), McpProtocolError> {
        let recheck = {
            let gate = gate.clone();
            Promise::spawn(async move { gate.recheck().await })
        };
        let decided = signal.race(recheck).await.map_err(|r| aborted(&r))?;
        decided.map_err(|error| self.refused(error.message()))?;
        if let Some(reason) = signal.reason() {
            return Err(aborted(&reason));
        }
        gate.dispatch().map_err(|error| self.refused(error.message()))
    }

    /// One request to a server of Orrery's own.
    async fn answered_here(
        self: &Rc<Self>,
        server: &Rc<dyn LocalMcpServer>,
        operation: McpRelayOperation,
    ) -> std::result::Result<JsonObject, McpProtocolError> {
        let deadline = AbortSignal::timeout(Duration::from_millis(
            server.timeout_ms().unwrap_or_else(|| self.timeout_ms()),
        ));
        let Admitted { call, gate } = self
            .admit(server.name(), &operation, &deadline, Some(server), None)
            .await?;
        let signal = self.request_signal(&operation, &gate, &deadline)?;
        self.hand_off(&gate, &signal).await?;
        let (tool, arguments) = match call.request {
            McpRelayRequest::ServerDiscover => {
                return Ok(discovered(
                    Some(json!({ "tools": {} })),
                    json!(server.server_info()),
                    server.instructions(),
                ));
            }
            McpRelayRequest::ToolsList => return Ok(object([("tools", json!(server.tools()))])),
            McpRelayRequest::Ping => return Ok(Map::new()),
            McpRelayRequest::ToolsCall { tool, arguments } => (tool, arguments),
        };
        let turn_id = gate.turn_id().map(str::to_owned);
        let logger = &*self.options.logger;
        let args = arguments.unwrap_or(Value::Null);
        let answer = call_local_mcp_tool(server, &tool, args, &signal, turn_id, None, logger).await;
        Ok(tool_result(&answer))
    }

    /// What ends a request once it is decided. Nothing is done for one that has already ended.
    fn request_signal(
        &self,
        operation: &McpRelayOperation,
        gate: &Rc<dyn McpRelayDispatch>,
        deadline: &AbortSignal,
    ) -> std::result::Result<AbortSignal, McpProtocolError> {
        let signal = AbortSignal::any([&operation.signal, gate.signal(), &self.stopping.signal(), deadline]);
        if self.closing.get() {
            return Err(failure(McpRelayFailureReason::SessionClosed));
        }
        match signal.reason() {
            Some(reason) => Err(aborted(&reason)),
            None => Ok(signal),
        }
    }

    /// One request to a configured server.
    async fn relayed(
        self: &Rc<Self>,
        server: &RelayedMcpServer,
        operation: McpRelayOperation,
        context: Option<McpRelayContext>,
    ) -> std::result::Result<JsonObject, McpProtocolError> {
        // The request's deadline runs from its arrival, and with cancellation it bounds every wait
        // the request makes: admission, deciding it (and retiring any ask), starting its server and
        // the server's answer.
        let deadline = AbortSignal::timeout(Duration::from_millis(self.timeout_ms()));
        let Admitted { call, gate } = self
            .admit(&server.name, &operation, &deadline, None, context.clone())
            .await?;
        let signal = self.request_signal(&operation, &gate, &deadline)?;
        // A request that ends while its server starts settles then, not when the start does.
        let upstream = match signal.race(self.upstream(server)).await.map_err(|r| aborted(&r))? {
            Ok(upstream) => upstream,
            Err(reason) => {
                self.options.logger.warn(
                    "relayed MCP server did not start",
                    json!({ "server": server.name, "reason": reason.as_str() }),
                );
                return Err(McpProtocolError::new(
                    UPSTREAM_FAILED,
                    format!("the MCP server \"{}\" did not start", server.name),
                    Some(json!({ "reason": reason.as_str() })),
                ));
            }
        };
        if call.request == McpRelayRequest::ServerDiscover {
            // Answered here, from the start: decided now, as a request handed to the server would be.
            self.hand_off(&gate, &signal).await?;
            let said = |key: &str| upstream.initialized.get(key).filter(|value| !value.is_null()).cloned();
            return Ok(discovered(
                said("capabilities"),
                said("serverInfo").unwrap_or_else(|| json!({ "name": server.name, "version": "0" })),
                upstream.initialized.get("instructions").and_then(Value::as_str),
            ));
        }
        let answer = upstream.server.request(
            &operation.method,
            operation.params.map(without_request_meta),
            signal,
            Some(gate),
            context,
        );
        answer.await.map_err(|fault| match fault {
            Fault::Answered(error) => error,
            Fault::Refused(why) => self.refused(&why),
            Fault::Failed(reason) => failure(reason),
        })
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> JsonObject {
    fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

/// The answer to `server/discover`.
fn discovered(capabilities: Option<Value>, server_info: Value, instructions: Option<&str>) -> JsonObject {
    let mut answer = object([
        ("supportedVersions", json!([RELAY_PROTOCOL_VERSION])),
        ("capabilities", capabilities.unwrap_or_else(|| json!({}))),
        ("serverInfo", server_info),
    ]);
    if let Some(instructions) = instructions {
        answer.insert("instructions".to_owned(), Value::from(instructions));
    }
    answer
}

fn tool_result(answer: &LocalMcpToolResult) -> JsonObject {
    let mut result = object([("content", json!(answer.content))]);
    if answer.is_error == Some(true) {
        result.insert("isError".to_owned(), Value::Bool(true));
    }
    result
}

fn why_aborted(reason: &AbortReason) -> McpRelayFailureReason {
    match reason {
        AbortReason::Timeout => McpRelayFailureReason::Deadline,
        AbortReason::Error(error) => match error.downcast_ref::<RelayFailure>() {
            Some(RelayFailure(reason)) => *reason,
            None if error.attached::<orrery_base::abort::AbortName>()
                == Some(&orrery_base::abort::AbortName::TimeoutError) =>
            {
                McpRelayFailureReason::Deadline
            }
            None => McpRelayFailureReason::Cancelled,
        },
        AbortReason::Default | AbortReason::Text(_) => McpRelayFailureReason::Cancelled,
    }
}

fn failure(reason: McpRelayFailureReason) -> McpProtocolError {
    McpProtocolError::new(
        UPSTREAM_FAILED,
        reason.text(),
        Some(json!({ "reason": reason.as_str() })),
    )
}

fn aborted(reason: &AbortReason) -> McpProtocolError {
    failure(why_aborted(reason))
}

/// White space folded, other control characters shown as `?`, at most `max` characters.
fn bounded(text: &str, max: usize) -> String {
    let mut clean = String::with_capacity(text.len());
    let mut spaced = false;
    for char in text.chars() {
        let space = string::is_space(char);
        if space {
            if !spaced {
                clean.push(' ');
            }
        } else if matches!(char, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}') {
            clean.push('?');
        } else {
            clean.push(char);
        }
        spaced = space;
    }
    let clean = string::trim(&clean);
    if string::len(clean) > max {
        format!("{}…", string::slice(clean, 0, Some(max as isize)))
    } else {
        clean.to_owned()
    }
}

/// `work`, unless `signal` aborts first while `bound` is false; once it is true (a local tool's
/// write is landing), `work` is waited for whatever the signal does, so its answer is the truth.
async fn until_aborted_unless<T: Clone>(
    work: Promise<T>,
    signal: &AbortSignal,
    bound: &Cell<bool>,
) -> std::result::Result<T, McpRelayFailureReason> {
    tokio::select! {
        biased;
        value = work.clone() => return Ok(value),
        reason = signal.wait() => {
            if !bound.get() {
                return Err(why_aborted(&reason));
            }
        }
    }
    Ok(work.await)
}

/// Per-request metadata MCP 2026-07-28 adds; a stdio server of an older version has no use for it.
fn without_request_meta(mut params: JsonObject) -> JsonObject {
    let Some(Value::Object(meta)) = params.get_mut("_meta") else {
        return params;
    };
    for key in [
        MCP_META_PROTOCOL_VERSION,
        MCP_META_CLIENT_INFO,
        MCP_META_CLIENT_CAPABILITIES,
    ] {
        meta.shift_remove(key);
    }
    if meta.is_empty() {
        params.shift_remove("_meta");
    }
    params
}
