//! Orrery's client for `codex app-server` (#1156): JSON-RPC 2.0 over stdio, one JSON message per
//! line, without the `jsonrpc` field (Codex omits it), pinned to the Codex versions whose
//! generated protocol is checked in.
//!
//! - **Messages** are told apart by the keys they carry: `method` and `id` is a request from
//!   Codex (an ask), `method` alone a notification, `id` with `result` or `error` the answer to
//!   one of Orrery's requests. Anything else, a line that is not JSON, an answer to no pending
//!   request, or a line longer than the limit, is a protocol error: the client closes and every
//!   pending request fails. It never guesses.
//! - **Requests** time out (the outcome is then unknown and the request is not sent again).
//!   Codex's overload error (`-32001`) means the request was not taken, so it is retried a
//!   bounded number of times with exponential backoff and jitter.
//! - **Asks** from Codex go to the handler the caller gives; a method the pinned protocol does
//!   not list, or one with no handler, is answered with an error, never left unanswered.
//! - **The handshake** (`initialize_codex_app_server`): `initialize` with Orrery's `clientInfo`,
//!   `experimentalApi` only when the caller asks for it, and the notifications Orrery opts out
//!   of; then the Codex version from the answer's `userAgent` must be a pinned one and every
//!   method the caller needs must be in that version's protocol, or the session is refused
//!   before `initialized` is sent.
//!
//! Mapping onto Orrery sessions is the session driver's (#1157).

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::child_process::StdinDestroyed;
use orrery_base::node_error::stream_error;
use orrery_base::{ErrorCode, OrreryError, Result, timer_delay};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::codex_protocol::v0_171_0;
use crate::codex_protocol::v0_171_0::types::{ClientInfo, InitializeCapabilities, InitializeParams};
use crate::json;
use crate::start::{microtask, start};

/// The methods of one pinned Codex version.
#[derive(Debug)]
pub struct CodexPinnedProtocol {
    pub version: &'static str,
    pub client_requests: &'static [&'static str],
    /// Requests only the experimental API has (#1171): required only with `experimental_api`.
    pub experimental_client_requests: &'static [&'static str],
    pub client_notifications: &'static [&'static str],
    pub server_requests: &'static [&'static str],
    pub server_notifications: &'static [&'static str],
}

/// The protocol of each Codex version Orrery is pinned to.
pub const CODEX_APP_SERVER_PINNED: &[CodexPinnedProtocol] = &[CodexPinnedProtocol {
    version: v0_171_0::manifest::CODEX_PROTOCOL_VERSION,
    client_requests: v0_171_0::manifest::CLIENT_REQUEST_METHODS,
    experimental_client_requests: v0_171_0::experimental::EXPERIMENTAL_CLIENT_REQUEST_METHODS,
    client_notifications: v0_171_0::manifest::CLIENT_NOTIFICATION_METHODS,
    server_requests: v0_171_0::manifest::SERVER_REQUEST_METHODS,
    server_notifications: v0_171_0::manifest::SERVER_NOTIFICATION_METHODS,
}];

/// Codex's "server overloaded" error: the request was not taken and may be sent again.
pub const CODEX_OVERLOADED: i64 = -32001;
/// JSON-RPC "method not found", Orrery's answer to an ask it does not handle.
pub const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INTERNAL_ERROR: i64 = -32603;

/// An error answer from the other side, or one Orrery gives to an ask. It travels as
/// `OrreryError::foreign`; `CodexRpcError::of` is `error instanceof CodexRpcError`.
#[derive(Clone, Debug, PartialEq)]
pub struct CodexRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl CodexRpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        CodexRpcError {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn of(error: &OrreryError) -> Option<&CodexRpcError> {
        error.downcast_ref()
    }
}

impl fmt::Display for CodexRpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CodexRpcError {}

impl From<CodexRpcError> for OrreryError {
    fn from(error: CodexRpcError) -> Self {
        OrreryError::foreign(error)
    }
}

type LineListener = Box<dyn Fn(&str)>;
type CloseListener = Box<dyn Fn(Option<&OrreryError>)>;

/// One line in, one line out.
pub trait CodexLineTransport {
    /// Send one message; the transport adds the newline.
    fn send(&self, line: &str) -> Result<()>;
    /// Called with each complete line received, without its newline.
    fn on_line(&self, listener: LineListener);
    /// Called once when the other side is gone, with the reason when there is one.
    fn on_close(&self, listener: CloseListener);
    fn close(&self);
}

/// The longest line accepted by default: well above any file Codex sends, and bounded.
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// The line transport of a child's stdio. See `stdio_line_transport`.
struct StdioLines {
    max: usize,
    line_listeners: RefCell<Vec<Rc<LineListener>>>,
    close_listeners: RefCell<Vec<Rc<CloseListener>>>,
    /// The bytes of a line whose newline has not come yet.
    pending: RefCell<Vec<u8>>,
    closed: Cell<bool>,
    /// To the task that writes stdin. `None` once it was ended.
    stdin: RefCell<Option<mpsc::UnboundedSender<String>>>,
}

/// A line transport over a child's stdio. A line longer than `max_line_bytes` closes it with an
/// error rather than grow without bound.
pub fn stdio_line_transport(
    stdin: impl AsyncWrite + Unpin + 'static,
    stdout: impl AsyncRead + Unpin + 'static,
    max_line_bytes: usize,
) -> Rc<dyn CodexLineTransport> {
    let (to_stdin, lines) = mpsc::unbounded_channel();
    let transport = Rc::new(StdioLines {
        max: max_line_bytes,
        line_listeners: RefCell::default(),
        close_listeners: RefCell::default(),
        pending: RefCell::default(),
        closed: Cell::new(false),
        stdin: RefCell::new(Some(to_stdin)),
    });
    orrery_base::spawn(write_lines(stdin, lines, Rc::downgrade(&transport)));
    orrery_base::spawn(read_lines(stdout, transport.clone()));
    transport
}

/// Writes each line in the order `send` was given them, and ends stdin once told to, after the
/// last of them.
async fn write_lines(
    mut stdin: impl AsyncWrite + Unpin,
    mut lines: mpsc::UnboundedReceiver<String>,
    transport: Weak<StdioLines>,
) {
    while let Some(line) = lines.recv().await {
        let written = async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await
        };
        if let Err(error) = written.await {
            // Codex has exited. Node reports no error for this, and what Codex wrote before is still
            // to be read: the end of its output closes the transport.
            if StdinDestroyed::is(&error) {
                return;
            }
            if let Some(transport) = transport.upgrade() {
                transport.finish(Some(&stream_error("write", &error)));
            }
            return;
        }
    }
    let _ = stdin.shutdown().await;
}

/// Reads until the output ends. Once the transport is closed it still reads, and drops what
/// comes, so a Codex on its way out never waits on a full pipe.
async fn read_lines(mut stdout: impl AsyncRead + Unpin, transport: Rc<StdioLines>) {
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match stdout.read(&mut chunk).await {
            Ok(0) => return transport.finish(None),
            Ok(n) => transport.receive(&chunk[..n]),
            Err(error) => return transport.finish(Some(&stream_error("read", &error))),
        }
        // What this chunk woke runs before the next one is read, as Node runs its callbacks.
        tokio::task::yield_now().await;
    }
}

impl StdioLines {
    fn finish(&self, error: Option<&OrreryError>) {
        if self.closed.replace(true) {
            return;
        }
        self.pending.take();
        let listeners = self.close_listeners.borrow().clone();
        for listener in listeners {
            listener(error);
        }
    }

    fn too_long(&self) {
        self.finish(Some(&OrreryError::plain(format!(
            "codex app-server sent a line longer than {} bytes",
            self.max
        ))));
    }

    /// A line's length is every byte before its newline (a CR included), counted across chunks
    /// and checked before anything is joined, decoded or delivered: the same bytes are accepted
    /// or refused however stdout happens to split them.
    fn receive(&self, chunk: &[u8]) {
        let mut data = chunk;
        while !self.closed.get()
            && let Some(newline) = data.iter().position(|b| *b == b'\n')
        {
            let mut line = self.pending.take();
            if line.len() + newline > self.max {
                return self.too_long();
            }
            line.extend_from_slice(&data[..newline]);
            data = &data[newline + 1..];
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                continue;
            }
            let line = String::from_utf8_lossy(&line);
            let listeners = self.line_listeners.borrow().clone();
            for listener in listeners {
                listener(&line);
            }
        }
        if self.closed.get() || data.is_empty() {
            return;
        }
        if self.pending.borrow().len() + data.len() > self.max {
            return self.too_long();
        }
        self.pending.borrow_mut().extend_from_slice(data);
    }
}

impl CodexLineTransport for StdioLines {
    fn send(&self, line: &str) -> Result<()> {
        if self.closed.get() {
            return Err(OrreryError::plain("codex app-server connection is closed"));
        }
        if let Some(stdin) = &*self.stdin.borrow() {
            // A writer that stopped has already closed the transport with its error.
            let _ = stdin.send(format!("{line}\n"));
        }
        Ok(())
    }

    fn on_line(&self, listener: LineListener) {
        self.line_listeners.borrow_mut().push(Rc::new(listener));
    }

    fn on_close(&self, listener: CloseListener) {
        self.close_listeners.borrow_mut().push(Rc::new(listener));
    }

    fn close(&self) {
        self.stdin.take();
        self.finish(None);
    }
}

/// A result whose authority lasts only while `valid()` holds: the client settles it at the moment
/// it writes the answer, sending `value` if `valid()` still holds and `fallback` otherwise, so
/// nothing that retires the ask between the handler's return and the write can let `value` out.
pub struct CodexGuardedResult {
    pub value: Value,
    pub fallback: Value,
    pub valid: Box<dyn Fn() -> bool>,
}

/// What a handler answers an ask with.
pub enum CodexAnswer {
    Value(Value),
    Guarded(CodexGuardedResult),
}

impl From<Value> for CodexAnswer {
    fn from(value: Value) -> Self {
        CodexAnswer::Value(value)
    }
}

pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// Asks from Codex: the method, its params (`null` when there are none) and the ask's id, a
/// string or an integer. Give the result, or `CodexRpcError` for an error answer; any other error
/// is answered as an internal one.
pub type OnServerRequest = Rc<dyn Fn(String, Value, Value) -> LocalFuture<Result<CodexAnswer>>>;

#[derive(Clone)]
pub struct CodexAppServerClientOptions {
    /// Per-request limit, unless the call gives its own. Default 30 s.
    pub request_timeout_ms: u64,
    /// How many times an overloaded request is sent again. Default 3.
    pub overload_retries: u32,
    /// First backoff; it doubles each retry, up to `max_backoff_ms`, scaled by jitter. Default 250 ms.
    pub base_backoff_ms: u64,
    /// Default 4 s.
    pub max_backoff_ms: u64,
    /// For tests: a number in [0, 1).
    pub random: Rc<dyn Fn() -> f64>,
    /// Absent: every ask is answered "not handled".
    pub on_server_request: Option<OnServerRequest>,
    /// For tests: called with a handled ask's method once its handler returned, before a guarded
    /// result (`CodexGuardedResult`) is settled and written.
    pub before_answer_write: Option<Rc<dyn Fn(&str)>>,
    /// Notifications from Codex: the method and its params (`null` when there are none). An error
    /// means it could not be read, and ends the connection.
    pub on_notification: Option<Rc<dyn Fn(&str, &Value) -> Result<()>>>,
    /// Called once when the connection ends, with the reason.
    pub on_close: Option<Rc<dyn Fn(&OrreryError)>>,
    /// The asks the protocol in use lists. Before the handshake there is no version yet, so it is
    /// set by `initialize_codex_app_server`; until then every ask is answered "not handled".
    pub server_requests: &'static [&'static str],
}

impl Default for CodexAppServerClientOptions {
    fn default() -> Self {
        CodexAppServerClientOptions {
            request_timeout_ms: 30_000,
            overload_retries: 3,
            base_backoff_ms: 250,
            max_backoff_ms: 4_000,
            random: Rc::new(random),
            on_server_request: None,
            before_answer_write: None,
            on_notification: None,
            on_close: None,
            server_requests: &[],
        }
    }
}

/// `Math.random()`.
fn random() -> f64 {
    let mut bytes = [0; 4];
    // Without randomness the backoff only loses its jitter.
    let _ = getrandom::fill(&mut bytes);
    f64::from(u32::from_le_bytes(bytes)) / (f64::from(u32::MAX) + 1.0)
}

struct Pending {
    method: String,
    settle: oneshot::Sender<Result<Value>>,
    timer: AbortHandle,
}

struct Connection {
    transport: Rc<dyn CodexLineTransport>,
    options: CodexAppServerClientOptions,
    next_id: Cell<i64>,
    /// By id, in the order sent.
    pending: RefCell<IndexMap<i64, Pending>>,
    closed_with: RefCell<Option<OrreryError>>,
    server_requests: Cell<&'static [&'static str]>,
}

/// The JSON-RPC connection to one `codex app-server`. Clones are the same connection.
#[derive(Clone)]
pub struct CodexAppServerClient(Rc<Connection>);

impl CodexAppServerClient {
    pub fn new(transport: Rc<dyn CodexLineTransport>, options: CodexAppServerClientOptions) -> Self {
        let connection = Rc::new(Connection {
            server_requests: Cell::new(options.server_requests),
            transport: transport.clone(),
            options,
            next_id: Cell::new(1),
            pending: RefCell::default(),
            closed_with: RefCell::default(),
        });
        let weak = Rc::downgrade(&connection);
        transport.on_line(Box::new(move |line| {
            if let Some(connection) = weak.upgrade() {
                connection.receive(line);
            }
        }));
        let weak = Rc::downgrade(&connection);
        transport.on_close(Box::new(move |error| {
            let Some(connection) = weak.upgrade() else { return };
            let ended = match error {
                Some(error) => OrreryError::new(
                    ErrorCode::AgentTransport,
                    format!("codex app-server connection closed: {error}"),
                )
                .with_details(json!({ "cause": error.message() })),
                None => OrreryError::new(ErrorCode::AgentTransport, "codex app-server connection closed"),
            };
            connection.shutdown(ended);
        }));
        CodexAppServerClient(connection)
    }

    /// Whether the connection has ended, and why.
    pub fn closed(&self) -> Option<OrreryError> {
        self.0.closed_with.borrow().clone()
    }

    /// Use the asks a pinned protocol lists (`initialize_codex_app_server` does).
    pub fn use_server_requests(&self, methods: &'static [&'static str]) {
        self.0.server_requests.set(methods);
    }

    /// Send a request and wait for its answer: the result, `CodexRpcError` for an error answer,
    /// `AGENT_TRANSPORT` when the connection ends or the time runs out (the outcome then unknown).
    /// Overloaded requests are sent again, `overload_retries` times at most.
    ///
    /// The request is written before this returns. Dropping the future does not withdraw it; it
    /// only gives up the retries. `params` of `None` leaves the field out.
    pub fn request(
        &self,
        method: &str,
        params: impl Into<Option<Value>>,
    ) -> impl Future<Output = Result<Value>> + 'static {
        self.request_within(method, params, None)
    }

    /// `request` with a limit of its own, in milliseconds.
    pub fn request_within(
        &self,
        method: &str,
        params: impl Into<Option<Value>>,
        timeout_ms: impl Into<Option<u64>>,
    ) -> impl Future<Output = Result<Value>> + 'static {
        let connection = self.0.clone();
        let (method, params) = (method.to_owned(), params.into());
        let timeout_ms = timeout_ms.into().unwrap_or(connection.options.request_timeout_ms);
        let mut answer = connection.once(&method, params.as_ref(), timeout_ms);
        async move {
            let options = &connection.options;
            for attempt in 0.. {
                let error = match answer.wait().await {
                    Ok(result) => return Ok(result),
                    Err(error) => error,
                };
                let overloaded = CodexRpcError::of(&error).is_some_and(|e| e.code == CODEX_OVERLOADED);
                if !overloaded || attempt >= options.overload_retries {
                    return Err(error);
                }
                let doubled = options.base_backoff_ms.saturating_mul(1 << attempt.min(32));
                let ceiling = Duration::from_millis(doubled.min(options.max_backoff_ms)).as_secs_f64() * 1_000.0;
                let wait = (ceiling * (0.5 + (options.random)() / 2.0)).round();
                tokio::time::sleep(Duration::from_secs_f64(wait / 1_000.0)).await;
                if let Some(ended) = connection.closed_with.borrow().clone() {
                    return Err(ended);
                }
                answer = connection.once(&method, params.as_ref(), timeout_ms);
            }
            Err(OrreryError::new(ErrorCode::Internal, "unreachable: the retries end"))
        }
    }

    /// Send a request nobody waits for: retried like any other, its outcome dropped.
    pub fn request_and_forget(&self, method: &str, params: impl Into<Option<Value>>) {
        let answer = self.request(method, params);
        orrery_base::spawn(async move {
            let _ = answer.await;
        });
    }

    /// Send a notification.
    pub fn notify(&self, method: &str, params: impl Into<Option<Value>>) -> Result<()> {
        let mut message = Map::new();
        message.insert("method".into(), method.into());
        if let Some(params) = params.into() {
            message.insert("params".into(), params);
        }
        self.0.write(message)
    }

    /// End the connection; pending requests fail.
    pub fn close(&self) {
        self.close_because("closed by Orrery");
    }

    pub fn close_because(&self, reason: &str) {
        self.0.shutdown(OrreryError::new(
            ErrorCode::AgentTransport,
            format!("codex app-server connection {reason}"),
        ));
        self.0.transport.close();
    }

    /// End the connection because Codex sent `what`, which the protocol does not allow: pending
    /// requests fail, and `on_close` gets `AGENT_PROTOCOL`.
    pub fn close_on_protocol_error(&self, what: &str) {
        self.0.close_on_protocol_error(what);
    }
}

/// The answer to one request, sent or refused.
enum Answer {
    Refused(OrreryError),
    Sent(oneshot::Receiver<Result<Value>>),
}

impl Answer {
    async fn wait(self: &mut Answer) -> Result<Value> {
        match self {
            Answer::Refused(error) => Err(error.clone()),
            Answer::Sent(answer) => match answer.await {
                Ok(answer) => answer,
                // Its sender is only dropped with the whole connection, which settles it first.
                Err(_) => std::future::pending().await,
            },
        }
    }
}

impl Connection {
    fn once(self: &Rc<Self>, method: &str, params: Option<&Value>, timeout_ms: u64) -> Answer {
        if let Some(ended) = &*self.closed_with.borrow() {
            return Answer::Refused(ended.clone());
        }
        let id = self.next_id.replace(self.next_id.get() + 1);
        let (settle, answer) = oneshot::channel();
        let timer = orrery_base::spawn({
            let connection = Rc::downgrade(self);
            async move {
                tokio::time::sleep(timer_delay(timeout_ms)).await;
                let Some(connection) = connection.upgrade() else { return };
                let Some(waiting) = connection.pending.borrow_mut().shift_remove(&id) else {
                    return;
                };
                let method = waiting.method;
                let _ = waiting.settle.send(Err(OrreryError::new(
                    ErrorCode::AgentTransport,
                    format!(
                        "codex app-server did not answer {method} within {timeout_ms} ms; whether it acted on it is unknown"
                    ),
                )
                .with_details(json!({ "method": method, "timeoutMs": timeout_ms }))));
            }
        });
        let pending = Pending {
            method: method.to_owned(),
            settle,
            timer: timer.abort_handle(),
        };
        self.pending.borrow_mut().insert(id, pending);
        let mut message = Map::new();
        message.insert("id".into(), id.into());
        message.insert("method".into(), method.into());
        if let Some(params) = params {
            message.insert("params".into(), params.clone());
        }
        if let Err(error) = self.write(message) {
            self.take_pending(id);
            return Answer::Refused(error);
        }
        Answer::Sent(answer)
    }

    fn take_pending(&self, id: i64) -> Option<Pending> {
        let waiting = self.pending.borrow_mut().shift_remove(&id)?;
        waiting.timer.abort();
        Some(waiting)
    }

    fn write(&self, message: Map<String, Value>) -> Result<()> {
        if let Some(ended) = &*self.closed_with.borrow() {
            return Err(ended.clone());
        }
        self.transport.send(&json::stringify(&Value::Object(message)))
    }

    fn receive(self: &Rc<Self>, line: &str) {
        if self.closed_with.borrow().is_some() {
            return;
        }
        let Some(message) = json::parse(line) else {
            return self.close_on_protocol_error("a line that is not JSON");
        };
        let Value::Object(mut message) = message else {
            return self.close_on_protocol_error("a message that is not an object");
        };
        let id = message.get("id").cloned();
        if let Some(method) = message.get("method") {
            let Some(method) = method.as_str().map(str::to_owned) else {
                return self.close_on_protocol_error("a method that is not a string");
            };
            let params = message.remove("params").unwrap_or(Value::Null);
            let Some(id) = id else {
                return self.notified(&method, &params);
            };
            if !(id.is_string() || json::is_integer(&id)) {
                return self.close_on_protocol_error("a request id that is neither a string nor an integer");
            }
            drop(start(self.clone().answer(id, method, params)));
            return;
        }
        let Some(id) = id.filter(Value::is_number) else {
            return self.close_on_protocol_error("a message that is neither a request, a notification nor an answer");
        };
        let own = json::safe_integer(Some(&id));
        let Some((own, method)) = own.and_then(|id| Some((id, self.pending.borrow().get(&id)?.method.clone()))) else {
            return self.close_on_protocol_error(&format!(
                "an answer to request {}, which is not pending",
                json::stringify(&id)
            ));
        };
        let (result, error) = (message.remove("result"), message.remove("error"));
        let answer = match (result, error) {
            (Some(result), None) => Ok(result),
            (None, Some(error)) => Err(answered_error(&method, &error)),
            (both, _) => {
                let count = if both.is_some() { "both" } else { "neither" };
                return self.close_on_protocol_error(&format!("an answer to {method} with {count} result and error"));
            }
        };
        if let Some(waiting) = self.take_pending(own) {
            let _ = waiting.settle.send(answer);
        }
    }

    fn notified(&self, method: &str, params: &Value) {
        let Some(on_notification) = &self.options.on_notification else {
            return;
        };
        if let Err(error) = on_notification(method, params) {
            // A handler that cannot read what Codex sent ends the connection.
            self.close_on_protocol_error(&format!("a {method} notification Orrery could not read ({error})"));
        }
    }

    async fn answer(self: Rc<Self>, id: Value, method: String, params: Value) {
        let handler = self.options.on_server_request.as_ref();
        let answered = match handler.filter(|_| self.server_requests.get().contains(&method.as_str())) {
            None => Err(CodexRpcError::new(
                JSONRPC_METHOD_NOT_FOUND,
                format!("Orrery does not handle {method}"),
            )),
            Some(handler) => {
                let answered = handler(method.clone(), params, id.clone()).await;
                // The lines that came with the ask count first: one may end the turn, or the connection.
                microtask().await;
                answered.map_err(|error| {
                    CodexRpcError::of(&error).cloned().unwrap_or_else(|| {
                        CodexRpcError::new(JSONRPC_INTERNAL_ERROR, format!("Orrery could not answer {method}"))
                    })
                })
            }
        };
        let has_ended = || self.closed_with.borrow().is_some();
        if has_ended() {
            return;
        }
        let mut reply = Map::new();
        reply.insert("id".into(), id);
        match answered {
            Ok(CodexAnswer::Value(result)) => {
                reply.insert("result".into(), result);
            }
            Ok(CodexAnswer::Guarded(guarded)) => {
                if let Some(before_answer_write) = &self.options.before_answer_write {
                    before_answer_write(&method);
                }
                if has_ended() {
                    return;
                }
                // Settled here, without a wait before the write: nothing runs between the check
                // and the send.
                let settled = if (guarded.valid)() {
                    guarded.value
                } else {
                    guarded.fallback
                };
                reply.insert("result".into(), settled);
            }
            Err(CodexRpcError { code, message, data }) => {
                let mut error = Map::new();
                error.insert("code".into(), code.into());
                error.insert("message".into(), message.into());
                if let Some(data) = data {
                    error.insert("data".into(), data);
                }
                reply.insert("error".into(), error.into());
            }
        }
        if let Err(error) = self.write(reply) {
            self.shutdown(OrreryError::new(
                ErrorCode::AgentTransport,
                format!("could not answer {method}: {error}"),
            ));
        }
    }

    fn close_on_protocol_error(&self, what: &str) {
        self.shutdown(OrreryError::new(
            ErrorCode::AgentProtocol,
            format!("codex app-server sent {what}; Orrery closed the connection"),
        ));
        self.transport.close();
    }

    fn shutdown(&self, error: OrreryError) {
        if self.closed_with.borrow().is_some() {
            return;
        }
        *self.closed_with.borrow_mut() = Some(error.clone());
        for (_, waiting) in self.pending.take() {
            waiting.timer.abort();
            let _ = waiting.settle.send(Err(error.clone()));
        }
        if let Some(on_close) = &self.options.on_close {
            on_close(&error);
        }
    }
}

/// A malformed error is not Codex refusing the request: it is a protocol error of Orrery's own
/// finding, so callers never read it as a definite refusal (`CodexRpcError` is only that).
/// JSON-RPC 2.0 §5.1: the code is an integer.
fn answered_error(method: &str, error: &Value) -> OrreryError {
    match (json::safe_integer(error.get("code")), json::text(error, "message")) {
        (Some(code), Some(message)) => CodexRpcError {
            code,
            message: message.to_owned(),
            data: error.get("data").cloned(),
        }
        .into(),
        _ => OrreryError::new(
            ErrorCode::AgentProtocol,
            format!("codex app-server answered {method} with a malformed error"),
        )
        .with_details(json!({ "method": method })),
    }
}

/// What the handshake learned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodexAppServerHandshake {
    /// The pinned Codex version the server reported.
    pub version: String,
    /// The CODEX_HOME the server runs with, as it reports it.
    pub codex_home: String,
    pub platform_family: String,
    pub platform_os: String,
}

/// The name Orrery gives Codex as its client; the server's `userAgent` begins with it.
pub const CODEX_CLIENT_NAME: &str = "orrery";

/// The Codex version in an `initialize` answer's `userAgent` (`orrery/0.171.0 (…)`), or `None`.
pub fn codex_version_from_user_agent(user_agent: &str) -> Option<&str> {
    let rest = user_agent.strip_prefix(CODEX_CLIENT_NAME)?.strip_prefix('/')?;
    let version = rest.split(' ').next()?;
    let parts: Vec<&str> = version.split('.').collect();
    let numeric = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    (parts.len() == 3 && parts.iter().all(numeric)).then_some(version)
}

#[derive(Clone, Debug, Default)]
pub struct CodexHandshakeOptions<'a> {
    pub agent_id: &'a str,
    /// Orrery's own version, for `clientInfo`.
    pub orrery_version: &'a str,
    /// Only when a feature that needs Codex's experimental API is on.
    pub experimental_api: bool,
    /// Notifications Orrery does not use.
    pub opt_out_notification_methods: &'a [&'a str],
    /// Methods the session will call; each must be in the pinned protocol.
    pub required_methods: &'a [&'a str],
    pub timeout_ms: Option<u64>,
}

/// `initialize`, the checks, then `initialized`. Refused (`NOT_SUPPORTED`), with the connection
/// closed and `initialized` never sent, when the server's Codex is not a pinned version or its
/// protocol lacks a method in `required_methods`; `AGENT_PROTOCOL` when the answer is not the
/// generated shape.
pub async fn initialize_codex_app_server(
    client: &CodexAppServerClient,
    options: &CodexHandshakeOptions<'_>,
) -> Result<CodexAppServerHandshake> {
    let agent_id = options.agent_id;
    let opt_out = options.opt_out_notification_methods;
    let params = InitializeParams {
        client_info: ClientInfo {
            name: CODEX_CLIENT_NAME.to_owned(),
            title: Some("Orrery".to_owned()),
            version: options.orrery_version.to_owned(),
        },
        capabilities: Some(InitializeCapabilities {
            required_human_approval: None,
            explicit_gateway_oauth: None,
            experimental_api: options.experimental_api,
            request_attestation: false,
            mcp_server_openai_form_elicitation: None,
            opt_out_notification_methods: (!opt_out.is_empty())
                .then(|| Some(opt_out.iter().map(|m| (*m).to_owned()).collect())),
            extensions: None,
        }),
    };
    let timeout_ms = options.timeout_ms.filter(|ms| *ms != 0);
    let answer = client
        .request_within("initialize", json::to_json(&params), timeout_ms)
        .await?;
    let refuse = |code: ErrorCode, message: String, details: Value| {
        client.close_because("closed after a refused handshake");
        let mut all = Map::new();
        all.insert("agentId".into(), agent_id.into());
        if let Value::Object(details) = details {
            all.extend(details);
        }
        OrreryError::new(code, format!("agent {agent_id}: {message}")).with_details(all)
    };
    let (Some(user_agent), Some(codex_home), Some(platform_family), Some(platform_os)) = (
        json::text(&answer, "userAgent"),
        json::text(&answer, "codexHome"),
        json::text(&answer, "platformFamily"),
        json::text(&answer, "platformOs"),
    ) else {
        return Err(refuse(
            ErrorCode::AgentProtocol,
            "codex app-server answered initialize with a shape Orrery does not know".to_owned(),
            Value::Null,
        ));
    };
    let version = codex_version_from_user_agent(user_agent);
    let Some(pinned) = CODEX_APP_SERVER_PINNED.iter().find(|p| Some(p.version) == version) else {
        let supported: Vec<&str> = CODEX_APP_SERVER_PINNED.iter().map(|p| p.version).collect();
        let reported = match version {
            None => format!("no version Orrery can read ({})", json::quote(user_agent)),
            Some(version) => format!("Codex {version}"),
        };
        return Err(refuse(
            ErrorCode::NotSupported,
            format!(
                "codex app-server reports {reported}, and Orrery runs this driver only with Codex {}. Install a supported Codex.",
                supported.join(", ")
            ),
            json!({ "version": version, "supported": supported }),
        ));
    };
    let version = pinned.version;
    // An experimental method counts only when the session asked for the experimental API.
    let offered = |method: &str| {
        pinned.client_requests.contains(&method)
            || (options.experimental_api && pinned.experimental_client_requests.contains(&method))
    };
    let missing: Vec<&str> = options
        .required_methods
        .iter()
        .copied()
        .filter(|m| !offered(m))
        .collect();
    if !missing.is_empty() {
        return Err(refuse(
            ErrorCode::NotSupported,
            format!(
                "Codex {version}'s app-server protocol has no {}, which this session needs.",
                missing.join(", ")
            ),
            json!({ "version": version, "missing": missing }),
        ));
    }
    client.use_server_requests(pinned.server_requests);
    client.notify("initialized", None)?;
    Ok(CodexAppServerHandshake {
        version: version.to_owned(),
        codex_home: codex_home.to_owned(),
        platform_family: platform_family.to_owned(),
        platform_os: platform_os.to_owned(),
    })
}

#[cfg(test)]
mod tests;
