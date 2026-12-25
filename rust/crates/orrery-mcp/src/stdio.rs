//! An MCP server of tools on standard input and output: what `serveStdio` and `Server` of
//! `@modelcontextprotocol/server` (2.6.0) do for a server that has tools and nothing else.
//!
//! A connection is of one of two kinds, which the client's first message decides. The older
//! revisions start with an `initialize` handshake. The stateless revision ([`MCP_PROTOCOL_VERSION`])
//! has none: each request carries its client's envelope in `_meta`. A client may first ask what the
//! server speaks (`server/discover`) and then still take either.

mod schemas;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexSet;
use orrery_base::{AbortController, AbortSignal, JsonObject, Result, spawn};
use orrery_js::json::{self, Value, json};
use orrery_js::{buffer, number, string};
use orrery_schema::{Schema, ZodError};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

use crate::mcp_over_acp::{
    MCP_META_CLIENT_CAPABILITIES, MCP_META_CLIENT_INFO, MCP_META_PROTOCOL_VERSION, MCP_PROTOCOL_VERSION,
};
use schemas::{CALL_TOOL, CANCELLED, ENVELOPE, INITIALIZE, LIST_TOOLS, LISTEN, MESSAGE, STATELESS_CALL_TOOL};

const META_LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

/// The older revisions, newest first. A client that asks for another is offered the newest.
const OLDER_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05", "2024-10-07"];

const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// The most that a client may leave unread by never ending a line.
const MAX_BUFFERED_BYTES: usize = 10 * 1024 * 1024;
const MAX_SUBSCRIPTIONS: usize = 1024;
/// The most a client is told of what was wrong with its message.
const MAX_PROBLEM_CHARS: isize = 8192;

/// Who the server says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerIdentity {
    pub name: String,
    pub version: String,
    pub instructions: String,
}

/// One `tools/call`.
pub struct ToolCall {
    /// The request's id, as text.
    pub request_id: String,
    pub name: String,
    pub arguments: JsonObject,
    /// Aborted when the client cancels the call, or goes. Nothing is answered then.
    pub signal: AbortSignal,
}

/// What a server does.
#[async_trait(?Send)]
pub trait ToolServer {
    fn identity(&self) -> &ServerIdentity;

    /// The tools, as `tools/list` answers them. A failure is the client's to read.
    async fn list(&self, signal: AbortSignal) -> Result<Vec<Value>>;

    /// A call's result, a `CallToolResult`. What went wrong is one too, with `isError`.
    async fn call(&self, call: ToolCall) -> JsonObject;
}

/// Serve until the input ends, and until what was answered by then is written. Calls that are still
/// running then are aborted.
///
/// `on_error` hears that a line was no message, or that the input or the output failed. It is not told
/// what was wrong, because that can hold what the client sent.
pub async fn serve_stdio(
    server: Rc<dyn ToolServer>,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin + 'static,
    on_error: impl Fn() + 'static,
) {
    let (lines, mut to_write) = mpsc::unbounded_channel::<String>();
    let on_error: Rc<dyn Fn()> = Rc::new(on_error);
    let mut writing = spawn(async move {
        while let Some(line) = to_write.recv().await {
            output.write_all(line.as_bytes()).await?;
            output.flush().await?;
        }
        std::io::Result::Ok(())
    });
    let connection = Connection::new(server, lines, on_error.clone());
    let mut buffered = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    let mut written = None;
    loop {
        let read = tokio::select! {
            read = input.read(&mut chunk) => read,
            ended = &mut writing => {
                written = Some(ended);
                break;
            }
        };
        match read {
            Ok(0) => break,
            Ok(length) if buffered.len() + length <= MAX_BUFFERED_BYTES => {
                let unread = buffered.len();
                buffered.extend_from_slice(&chunk[..length]);
                connection.take_lines(&mut buffered, unread);
            }
            _ => {
                on_error();
                break;
            }
        }
    }
    connection.close();
    let written = match written {
        Some(written) => written,
        None => writing.await,
    };
    if !matches!(written, Ok(Ok(()))) {
        on_error();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    Older,
    Stateless,
}

/// How far a client has got in saying which revision it speaks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Opening,
    /// It asked for discovery, and nothing else yet.
    Probe,
    Pinned(Era),
}

/// Whether the stateless revision has an answer say how long it may be kept. This server says not at all.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cached {
    ForNoTime,
    No,
}

/// What the first messages of a connection say.
enum Opening {
    Older,
    Stateless,
    OtherRevision(String),
    BadEnvelope(EnvelopeIssue),
}

struct EnvelopeIssue {
    key: String,
    problem: String,
}

/// A request, or a notification, which has no id.
struct Message {
    id: Option<Value>,
    method: String,
    params: Option<JsonObject>,
}

impl Message {
    /// `None` for an answer. This server never asks its client anything.
    fn of(mut message: Value) -> Option<Message> {
        let mut take = |name: &str| message.as_object_mut()?.shift_remove(name);
        let Some(Value::String(method)) = take("method") else {
            return None;
        };
        let params = match take("params") {
            Some(Value::Object(params)) => Some(params),
            _ => None,
        };
        Some(Message {
            id: take("id"),
            method,
            params,
        })
    }

    fn meta(&self) -> Option<&JsonObject> {
        self.params.as_ref()?.get("_meta")?.as_object()
    }

    /// Whether it says to be of the stateless revision, however badly.
    fn claims_envelope(&self) -> bool {
        self.meta()
            .is_some_and(|meta| meta.contains_key(MCP_META_PROTOCOL_VERSION))
    }

    fn claimed_version(&self) -> Option<&str> {
        self.meta()?.get(MCP_META_PROTOCOL_VERSION)?.as_str()
    }

    fn requested_version(&self) -> Option<&str> {
        self.params.as_ref()?.get("protocolVersion")?.as_str()
    }

    /// The first thing wrong with its envelope.
    fn envelope_issue(&self) -> Option<EnvelopeIssue> {
        let meta = self.meta()?;
        let required = [MCP_META_PROTOCOL_VERSION, MCP_META_CLIENT_CAPABILITIES];
        if let Some(key) = required.into_iter().find(|key| !meta.contains_key(*key)) {
            return Some(EnvelopeIssue {
                key: key.to_owned(),
                problem: "missing".to_owned(),
            });
        }
        let error = ENVELOPE.safe_parse(&Value::Object(meta.clone())).err()?;
        let issue = error.issues.first()?;
        let key = issue.dotted();
        Some(EnvelopeIssue {
            key: if key.is_empty() { "_meta".to_owned() } else { key },
            problem: issue.message.clone(),
        })
    }

    /// An `initialize` that is not of the stateless revision, which has no handshake.
    fn is_older_handshake(&self) -> bool {
        self.method == "initialize"
            && !(self
                .claimed_version()
                .is_some_and(|version| string::compare(version, MCP_PROTOCOL_VERSION).is_ge())
                && self.envelope_issue().is_none())
    }

    fn opening(&self) -> Opening {
        if self.is_older_handshake() || !self.claims_envelope() {
            return Opening::Older;
        }
        if let Some(issue) = self.envelope_issue() {
            return Opening::BadEnvelope(issue);
        }
        match self.claimed_version() {
            Some(MCP_PROTOCOL_VERSION) => Opening::Stateless,
            other => Opening::OtherRevision(other.unwrap_or("unknown").to_owned()),
        }
    }

    /// Checked as `schema` says: its params, as the schema leaves them.
    fn checked(&self, schema: &Schema) -> Result<JsonObject, ZodError> {
        let mut message = JsonObject::new();
        message.insert("method".to_owned(), self.method.clone().into());
        if let Some(params) = &self.params {
            message.insert("params".to_owned(), Value::Object(params.clone()));
        }
        let mut checked = schema.safe_parse(&Value::Object(message))?;
        Ok(match checked.get_mut("params").map(Value::take) {
            Some(Value::Object(params)) => params,
            _ => JsonObject::new(),
        })
    }
}

/// The name a request goes by while it runs: `1` and `"1"` are different ids.
fn key_of(id: &Value) -> String {
    json::stringify(id)
}

/// `String(id)`.
fn id_text(id: &Value) -> String {
    match id {
        Value::String(text) => text.clone(),
        other => other.as_f64().map_or_else(|| key_of(other), number::to_string),
    }
}

fn clipped(problem: &str) -> String {
    if string::len(problem) <= MAX_PROBLEM_CHARS as usize {
        return problem.to_owned();
    }
    let mut clipped = string::slice(problem, 0, Some(MAX_PROBLEM_CHARS));
    // Not the first half of a character whose second half is cut off.
    if string::units(&clipped)
        .last()
        .is_some_and(|unit| (0xd800..0xdc00).contains(unit))
    {
        clipped.pop();
    }
    format!("{clipped}... (truncated)")
}

struct Running {
    /// Which run it is: a client may use an id again.
    serial: u64,
    controller: AbortController,
}

struct Connection {
    server: Rc<dyn ToolServer>,
    on_error: Rc<dyn Fn()>,
    /// Where lines to the client go. `None` once it is closed.
    lines: RefCell<Option<mpsc::UnboundedSender<String>>>,
    phase: Cell<Phase>,
    running: RefCell<HashMap<String, Running>>,
    runs: Cell<u64>,
    /// The `subscriptions/listen` requests in force. The tools never change, so none hears anything.
    subscriptions: RefCell<IndexSet<String>>,
}

impl Connection {
    fn new(server: Rc<dyn ToolServer>, lines: mpsc::UnboundedSender<String>, on_error: Rc<dyn Fn()>) -> Rc<Self> {
        Rc::new(Connection {
            server,
            on_error,
            lines: RefCell::new(Some(lines)),
            phase: Cell::new(Phase::Opening),
            running: RefCell::default(),
            runs: Cell::default(),
            subscriptions: RefCell::default(),
        })
    }

    /// Take each whole line of `buffered`, of which the first `searched` bytes have no line end.
    fn take_lines(self: &Rc<Self>, buffered: &mut Vec<u8>, searched: usize) {
        let mut start = 0;
        let mut from = searched;
        while let Some(end) = buffered[from..].iter().position(|byte| *byte == b'\n') {
            let line = &buffered[start..from + end];
            self.take_line(line.strip_suffix(b"\r").unwrap_or(line));
            start = from + end + 1;
            from = start;
        }
        buffered.drain(..start);
    }

    fn take_line(self: &Rc<Self>, line: &[u8]) {
        // What is not JSON is passed over in silence: a program that prints a word does no harm.
        let Ok(message) = json::parse(&buffer::to_utf8(line)) else {
            return;
        };
        match MESSAGE.safe_parse(&message) {
            Ok(message) => self.receive(message),
            Err(_) => (self.on_error)(),
        }
    }

    fn receive(self: &Rc<Self>, message: Value) {
        let Some(message) = Message::of(message) else {
            // An answer to nothing. Before the client has said what it speaks, it is out of place too.
            if !matches!(self.phase.get(), Phase::Pinned(_)) {
                (self.on_error)();
            }
            return;
        };
        match self.phase.get() {
            Phase::Pinned(Era::Older) => self.deliver(Era::Older, message),
            Phase::Pinned(Era::Stateless) => {
                if let Some(id) = &message.id
                    && message.is_older_handshake()
                {
                    return self.refuse_revision(id, message.requested_version());
                }
                self.deliver_stateless(message);
            }
            Phase::Opening | Phase::Probe => self.open(message),
        }
    }

    fn open(self: &Rc<Self>, message: Message) {
        match message.opening() {
            Opening::Older => {
                self.phase.set(Phase::Pinned(Era::Older));
                self.deliver(Era::Older, message);
            }
            Opening::Stateless => {
                if message.id.is_some() {
                    self.phase.set(match message.method.as_str() {
                        "server/discover" => Phase::Probe,
                        _ => Phase::Pinned(Era::Stateless),
                    });
                } else if self.phase.get() == Phase::Opening {
                    self.phase.set(Phase::Pinned(Era::Stateless));
                }
                self.deliver_stateless(message);
            }
            Opening::OtherRevision(requested) => match &message.id {
                Some(id) => self.refuse_revision(id, Some(&requested)),
                None => (self.on_error)(),
            },
            Opening::BadEnvelope(EnvelopeIssue { key, problem }) => match &message.id {
                Some(id) => self.fail(
                    id,
                    INVALID_PARAMS,
                    &format!("Invalid _meta envelope for protocol revision {MCP_PROTOCOL_VERSION}: {key}: {problem}"),
                    Some(json!({ "envelope": { "key": key, "problem": problem } })),
                ),
                None => (self.on_error)(),
            },
        }
    }

    fn refuse_revision(&self, id: &Value, requested: Option<&str>) {
        let supported = json!([MCP_PROTOCOL_VERSION]);
        let (message, data) = match requested {
            Some(requested) => (
                format!("Unsupported protocol version: {requested}"),
                json!({ "supported": supported, "requested": requested }),
            ),
            None => (
                "Unsupported protocol version: the request did not name a protocol version".to_owned(),
                json!({ "supported": supported }),
            ),
        };
        (self.on_error)();
        self.fail(id, UNSUPPORTED_PROTOCOL_VERSION, &message, Some(data));
    }

    fn deliver_stateless(self: &Rc<Self>, message: Message) {
        match &message.id {
            Some(id) if message.method == "subscriptions/listen" => self.listen(id, &message),
            None if message.method == "notifications/cancelled" => {
                let listened = message.params.as_ref().and_then(|params| params.get("requestId"));
                if !listened.is_some_and(|id| self.subscriptions.borrow_mut().shift_remove(&key_of(id))) {
                    self.cancel(&message);
                }
            }
            _ => self.deliver(Era::Stateless, message),
        }
    }

    fn listen(&self, id: &Value, message: &Message) {
        let refuse = |code, problem: &str| self.fail(id, code, problem, None);
        let issue = if message.claims_envelope() {
            message.envelope_issue()
        } else {
            Some(EnvelopeIssue {
                key: "_meta".to_owned(),
                problem: format!("the per-request envelope is required on protocol revision {MCP_PROTOCOL_VERSION}"),
            })
        };
        if let Some(EnvelopeIssue { key, problem }) = issue {
            return refuse(INVALID_PARAMS, &format!("Invalid _meta envelope: {key}: {problem}"));
        }
        let version = message.claimed_version().unwrap_or("unknown");
        if version != MCP_PROTOCOL_VERSION {
            return self.fail(
                id,
                UNSUPPORTED_PROTOCOL_VERSION,
                &format!("Unsupported protocol version: {version}"),
                Some(json!({ "supported": [MCP_PROTOCOL_VERSION], "requested": version })),
            );
        }
        if self.subscriptions.borrow().len() >= MAX_SUBSCRIPTIONS {
            return refuse(INTERNAL_ERROR, "Subscription limit reached");
        }
        if message.checked(&LISTEN).is_err() {
            return refuse(
                INVALID_PARAMS,
                "Invalid params: 'notifications' is required and must be a valid SubscriptionFilter",
            );
        }
        self.subscriptions.borrow_mut().insert(key_of(id));
        // This server announces no changes, so that is what it agrees to.
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/subscriptions/acknowledged",
            "params": { "notifications": {}, "_meta": { META_SUBSCRIPTION_ID: id } },
        }));
    }

    fn deliver(self: &Rc<Self>, era: Era, message: Message) {
        let Some(id) = &message.id else {
            if message.method == "notifications/cancelled" {
                self.cancel(&message);
            }
            return;
        };
        let served = match message.method.as_str() {
            "tools/list" | "tools/call" => true,
            "initialize" | "ping" => era == Era::Older,
            "server/discover" => era == Era::Stateless,
            _ => false,
        };
        if !served {
            return self.fail(id, METHOD_NOT_FOUND, "Method not found", None);
        }
        if era == Era::Stateless
            && let Some(problem) = envelope_problem(&message)
        {
            return self.fail(id, INVALID_PARAMS, &problem, None);
        }
        match message.method.as_str() {
            "initialize" => match message.checked(&INITIALIZE) {
                Ok(params) => self.answer(era, id, self.handshake(&params), Cached::No),
                Err(error) => self.refuse_params(id, "Invalid params for initialize", &error),
            },
            "ping" => self.answer(era, id, JsonObject::new(), Cached::No),
            "server/discover" => self.answer(era, id, self.discovery(), Cached::ForNoTime),
            "tools/list" => match message.checked(&LIST_TOOLS) {
                Ok(_) => self.run(era, id, Cached::ForNoTime, |server, signal| async move {
                    let tools = server.list(signal).await?;
                    Ok(object([("tools", Value::Array(tools))]))
                }),
                Err(error) => self.refuse_params(id, "Invalid params for tools/list", &error),
            },
            _ => {
                let schema = match era {
                    Era::Older => &CALL_TOOL,
                    Era::Stateless => &STATELESS_CALL_TOOL,
                };
                let mut params = match message.checked(schema) {
                    Ok(params) => params,
                    Err(error) => return self.refuse_params(id, "Invalid tools/call request", &error),
                };
                let state = message.params.as_ref().and_then(|params| params.get("requestState"));
                if era == Era::Stateless && state.is_some_and(|state| !state.is_string()) {
                    let reason = json!({ "reason": "invalid_request_state" });
                    return self.fail(id, INVALID_PARAMS, "Invalid or expired requestState", Some(reason));
                }
                let request_id = id_text(id);
                let name = params["name"].as_str().unwrap_or_default().to_owned();
                let arguments = match params.shift_remove("arguments") {
                    Some(Value::Object(arguments)) => arguments,
                    _ => JsonObject::new(),
                };
                self.run(era, id, Cached::No, |server, signal| async move {
                    let call = ToolCall {
                        request_id,
                        name,
                        arguments,
                        signal,
                    };
                    Ok(server.call(call).await)
                });
            }
        }
    }

    fn handshake(&self, params: &JsonObject) -> JsonObject {
        let requested = params["protocolVersion"].as_str().unwrap_or_default();
        let version = OLDER_VERSIONS.iter().find(|version| **version == requested);
        object([
            ("protocolVersion", json!(version.unwrap_or(&OLDER_VERSIONS[0]))),
            ("capabilities", json!({ "tools": {} })),
            ("serverInfo", self.server_info()),
            ("instructions", json!(self.server.identity().instructions)),
        ])
    }

    fn discovery(&self) -> JsonObject {
        object([
            ("supportedVersions", json!([MCP_PROTOCOL_VERSION])),
            ("capabilities", json!({ "tools": {} })),
            ("instructions", json!(self.server.identity().instructions)),
        ])
    }

    fn server_info(&self) -> Value {
        let ServerIdentity { name, version, .. } = self.server.identity();
        json!({ "name": name, "version": version })
    }

    /// Answer a request in its own time, unless it is cancelled first.
    fn run<F>(
        self: &Rc<Self>,
        era: Era,
        id: &Value,
        cached: Cached,
        work: impl FnOnce(Rc<dyn ToolServer>, AbortSignal) -> F + 'static,
    ) where
        F: Future<Output = Result<JsonObject>> + 'static,
    {
        let serial = self.runs.get();
        self.runs.set(serial + 1);
        let controller = AbortController::new();
        let signal = controller.signal();
        let key = key_of(id);
        self.running
            .borrow_mut()
            .insert(key.clone(), Running { serial, controller });
        let (connection, id) = (self.clone(), id.clone());
        spawn(async move {
            let result = work(connection.server.clone(), signal.clone()).await;
            if !signal.aborted() {
                match result {
                    Ok(result) => connection.answer(era, &id, result, cached),
                    Err(error) => connection.fail(&id, INTERNAL_ERROR, error.message(), None),
                }
            }
            let mut running = connection.running.borrow_mut();
            if running.get(&key).is_some_and(|run| run.serial == serial) {
                running.remove(&key);
            }
        });
    }

    fn cancel(&self, message: &Message) {
        let Ok(params) = message.checked(&CANCELLED) else {
            return;
        };
        let Some(id) = params.get("requestId") else { return };
        if let Some(run) = self.running.borrow().get(&key_of(id)) {
            run.controller.abort_default();
        }
    }

    /// Nothing more is written, and what still runs is aborted.
    fn close(&self) {
        self.lines.take();
        for run in self.running.take().into_values() {
            run.controller.abort("Connection closed");
        }
    }

    fn answer(&self, era: Era, id: &Value, mut result: JsonObject, cached: Cached) {
        if era == Era::Stateless {
            result.insert("resultType".to_owned(), "complete".into());
            if cached == Cached::ForNoTime {
                result.insert("ttlMs".to_owned(), 0.into());
                result.insert("cacheScope".to_owned(), "private".into());
            }
            result.insert("_meta".to_owned(), json!({ META_SERVER_INFO: self.server_info() }));
        }
        self.send(&json!({ "result": result, "jsonrpc": "2.0", "id": id }));
    }

    fn refuse_params(&self, id: &Value, what: &str, error: &ZodError) {
        let problem = clipped(&error.to_string());
        self.fail(id, INVALID_PARAMS, &format!("{what}: {problem}"), None);
    }

    fn fail(&self, id: &Value, code: i64, message: &str, data: Option<Value>) {
        let mut error = object([("code", code.into()), ("message", message.into())]);
        if let Some(data) = data {
            error.insert("data".to_owned(), data);
        }
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "error": error }));
    }

    fn send(&self, message: &Value) {
        if let Some(lines) = &*self.lines.borrow() {
            // It fails when the output did, which ends the connection.
            let _ = lines.send(format!("{}\n", json::stringify(message)));
        }
    }
}

/// What is wrong with a request's envelope, once the connection is of the stateless revision.
fn envelope_problem(message: &Message) -> Option<String> {
    let reserved = [
        MCP_META_PROTOCOL_VERSION,
        MCP_META_CLIENT_INFO,
        MCP_META_CLIENT_CAPABILITIES,
        META_LOG_LEVEL,
    ];
    let mut envelope = JsonObject::new();
    for key in reserved {
        if let Some(value) = message.meta().and_then(|meta| meta.get(key)) {
            envelope.insert(key.to_owned(), value.clone());
        }
    }
    if envelope.is_empty() {
        return Some(format!(
            "Request is missing the required _meta envelope for protocol revision {MCP_PROTOCOL_VERSION} \
             ({MCP_META_PROTOCOL_VERSION}, {MCP_META_CLIENT_CAPABILITIES})"
        ));
    }
    let error = ENVELOPE.safe_parse(&Value::Object(envelope)).err()?;
    let problems: Vec<_> = error.issues.iter().map(|issue| issue.message.as_str()).collect();
    Some(format!(
        "Invalid _meta envelope for protocol revision {MCP_PROTOCOL_VERSION}: {}",
        clipped(&problems.join("; "))
    ))
}

fn object<const N: usize>(entries: [(&str, Value); N]) -> JsonObject {
    entries
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}
