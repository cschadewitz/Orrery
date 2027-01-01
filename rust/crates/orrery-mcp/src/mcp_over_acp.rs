//! Serves MCP servers to an ACP agent over `mcp/message`: `McpOverAcpProvider` of the ACP SDK
//! (2.16.0, `dist/mcp/core.js`), as far as Orrery uses it. One provider serves one connection.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{AbortController, AbortSignal, JsonObject, LocalBoxFuture, OrreryError, Promise, finish};
use orrery_contracts::acp::{McpServerAcp, RequestError};
use orrery_sys::crypto::random_uuid;
use serde_json::{Map, Value, json};

/// The only MCP revision this binding supports.
pub const MCP_PROTOCOL_VERSION: &str = "2026-07-28";
/// Inner MCP `_meta` key carrying the request's MCP protocol version.
pub const MCP_META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// Inner MCP `_meta` key carrying the caller's MCP client capabilities.
pub const MCP_META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// Inner MCP `_meta` key carrying the caller's MCP client info.
pub const MCP_META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";

/// Outer ACP error code: the server answers as many requests as it can. A later attempt can succeed.
const OVERLOADED: i64 = -32004;
/// Outer ACP error code: no registration is available for the requested server id.
const RESOURCE_NOT_FOUND: i64 = -32002;

const MAX_ACTIVE_REQUESTS: usize = 64;

/// An MCP error an MCP server answers with. It travels in the `error` of a successful ACP answer,
/// not as an ACP error, though it has the same three fields.
pub type McpProtocolError = RequestError;

/// The outer `mcp/message` params, checked as far as dispatching to a server needs.
#[derive(Clone, Debug, PartialEq)]
pub struct McpMessageParams {
    pub server_id: String,
    pub request_id: String,
    pub method: String,
    pub params: Option<Value>,
}

impl McpMessageParams {
    pub fn read(params: &Value) -> Result<Self, RequestError> {
        let text = |name: &str| params.get(name).and_then(Value::as_str).map(str::to_owned);
        match (text("serverId"), text("requestId"), text("method")) {
            (Some(server_id), Some(request_id), Some(method)) => Ok(McpMessageParams {
                server_id,
                request_id,
                method,
                params: params.get("params").filter(|params| !params.is_null()).cloned(),
            }),
            _ => Err(RequestError::invalid_params(Some(
                json!({ "reason": "not an MCP message" }),
            ))),
        }
    }
}

/// One MCP request as a handler gets it: the method, its params, and its cancellation.
#[derive(Clone, Debug)]
pub struct McpRequest {
    pub method: String,
    pub params: Option<JsonObject>,
    pub signal: AbortSignal,
}

/// Answers one MCP request with its result.
pub type McpRequestHandler = Rc<dyn Fn(McpRequest) -> LocalBoxFuture<'static, Result<JsonObject, McpProtocolError>>>;

struct Registered {
    handler: McpRequestHandler,
    /// The requests that run, by the id the agent gave them.
    active: RefCell<IndexMap<String, Promise<()>>>,
    controller: AbortController,
}

#[derive(Default)]
struct Servers {
    registered: RefCell<IndexMap<String, Rc<Registered>>>,
    used_ids: RefCell<IndexSet<String>>,
}

#[derive(Clone, Default)]
pub struct McpOverAcpProvider {
    servers: Rc<Servers>,
}

/// A registered MCP server. Dropping it leaves the server registered.
pub struct McpServerRegistration {
    pub name: String,
    /// Opaque, and unique for the lifetime of the ACP connection.
    pub server_id: String,
    servers: Rc<Servers>,
}

impl McpOverAcpProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an MCP server. It is ready to serve requests as soon as this returns, so publish
    /// its declaration only afterwards.
    pub fn register_server(&self, name: &str, handler: McpRequestHandler) -> McpServerRegistration {
        let server_id = format!("{name}:{}", random_uuid());
        self.servers.used_ids.borrow_mut().insert(server_id.clone());
        self.servers.registered.borrow_mut().insert(
            server_id.clone(),
            Rc::new(Registered {
                handler,
                active: RefCell::default(),
                controller: AbortController::new(),
            }),
        );
        McpServerRegistration {
            name: name.to_owned(),
            server_id,
            servers: self.servers.clone(),
        }
    }

    /// Handles one `mcp/message` request. Resolves with the answer's carrier: `{ result }`, or
    /// `{ error }` for an MCP error. Fails with the binding's own error.
    pub async fn handle_request(
        &self,
        message: McpMessageParams,
        cancelled: AbortSignal,
    ) -> Result<Value, RequestError> {
        let server_id = || json!({ "serverId": message.server_id });
        let server = self.servers.registered.borrow().get(&message.server_id).cloned();
        let Some(server) = server else {
            return Err(RequestError::new(
                RESOURCE_NOT_FOUND,
                "MCP server registration unavailable",
                Some(server_id()),
            ));
        };
        if server.active.borrow().contains_key(&message.request_id) {
            return Err(RequestError {
                message: "Invalid params: duplicate active MCP request ID".to_owned(),
                ..RequestError::invalid_params(Some(
                    json!({ "serverId": message.server_id, "requestId": message.request_id }),
                ))
            });
        }
        if server.active.borrow().len() >= MAX_ACTIVE_REQUESTS {
            return Err(RequestError::new(
                OVERLOADED,
                "MCP-over-ACP active request limit exceeded",
                Some(server_id()),
            ));
        }
        let (settled, settle) = Promise::with_resolver();
        server.active.borrow_mut().insert(message.request_id.clone(), settled);
        finish(async move {
            let signal = AbortSignal::any([&cancelled, &server.controller.signal()]);
            let request_id = message.request_id.clone();
            let outcome = run_handler(&server, message, signal).await;
            server.active.borrow_mut().shift_remove(&request_id);
            settle.resolve(());
            outcome
        })
        .await
    }
}

async fn run_handler(
    server: &Registered,
    message: McpMessageParams,
    signal: AbortSignal,
) -> Result<Value, RequestError> {
    let params = match message.params {
        Some(Value::Object(params)) => Some(params),
        _ => None,
    };
    let meta = params
        .as_ref()
        .and_then(|params| params.get("_meta"))
        .and_then(Value::as_object);
    let meta = |key: &str| meta.and_then(|meta| meta.get(key));
    let version = match meta(MCP_META_PROTOCOL_VERSION) {
        Some(Value::String(version)) => version,
        _ => return Ok(missing(MCP_META_PROTOCOL_VERSION)),
    };
    if version != MCP_PROTOCOL_VERSION {
        return Ok(json!({
            "error": {
                "code": -32022,
                "message": "Unsupported protocol version",
                "data": { "supported": [MCP_PROTOCOL_VERSION], "requested": version },
            },
        }));
    }
    if !meta(MCP_META_CLIENT_CAPABILITIES).is_some_and(Value::is_object) {
        return Ok(missing(MCP_META_CLIENT_CAPABILITIES));
    }
    if signal.aborted() {
        // Work reported as cancelled before execution never starts.
        return Err(RequestError::request_cancelled());
    }
    let request = McpRequest {
        method: message.method,
        params,
        signal,
    };
    let mut carrier = Map::new();
    match (server.handler)(request).await {
        Ok(result) => carrier.insert("result".to_owned(), Value::Object(result)),
        Err(error) => carrier.insert("error".to_owned(), error.to_json()),
    };
    Ok(Value::Object(carrier))
}

fn missing(key: &str) -> Value {
    json!({ "error": { "code": -32602, "message": format!("Invalid params: missing {key} in params._meta") } })
}

impl McpServerRegistration {
    /// The ACP declaration to include in a session's `mcpServers`.
    pub fn declaration(&self) -> McpServerAcp {
        McpServerAcp::new(&self.name, &self.server_id)
    }

    /// Removes the registration. Later requests fail, active ones are cancelled, and this resolves
    /// once their handlers have settled.
    pub async fn dispose(&self) {
        let removed = self.servers.registered.borrow_mut().shift_remove(&self.server_id);
        let Some(server) = removed else { return };
        server.controller.abort(OrreryError::plain(format!(
            "MCP server {} registration was disposed",
            self.server_id
        )));
        let active: Vec<Promise<()>> = server.active.borrow().values().cloned().collect();
        for settled in active {
            settled.await;
        }
    }
}
