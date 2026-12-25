//! One MCP server Orrery started: the messages to it and from it, in line.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{
    AbortController, AbortListener, AbortSignal, JsonObject, OrreryError, Promise, Resolver, describe_error,
};
use orrery_contracts::acp::{MessageReader, MessageWriter};
use orrery_contracts::agents::{AgentSpec, EnvValue, SpawnAgentOptions};
use orrery_guards::process_cleanup::{ProcessCleanup, process_cleanup};
use serde_json::{Map, Value, json};

use super::{
    Fault, Inner, MCP_RELAY_ERROR_MESSAGE_LIMIT, MCP_RELAY_START_TIMEOUT_MS, METHOD_NOT_FOUND, McpRelayContext,
    McpRelayDispatch, McpRelayElicitation, McpRelayElicitationResult, McpRelayFailureReason, McpRelayOptions,
    RELAY_UPSTREAM_PROTOCOL_VERSION, RelayElicit, RelayFailure, RelayedMcpServer, bounded, object, why_aborted,
};
use crate::mcp_over_acp::McpProtocolError;

/// A server that finished starting.
#[derive(Clone)]
pub(super) struct Upstream {
    /// What it answered `initialize` with.
    pub initialized: Rc<JsonObject>,
    pub server: Rc<Server>,
}

/// A spawned server, from its start to its end.
pub(super) struct Server {
    name: String,
    options: McpRelayOptions,
    relay: std::rc::Weak<Inner>,
    cleanup: ProcessCleanup,
    writer: Rc<dyn MessageWriter>,
    /// Requests that were written and not answered yet.
    pending: RefCell<IndexMap<i64, Rc<Call>>>,
    /// Requests that were written and then cancelled: a late answer to one is expected, and dropped.
    cancelled: RefCell<HashSet<i64>>,
    /// Tool calls written to the server and not yet settled: what a form it asks for belongs to.
    tool_calls: RefCell<IndexMap<i64, Rc<Call>>>,
    next_id: Cell<i64>,
    ended: Cell<Option<McpRelayFailureReason>>,
    /// Called once when the server can no longer be used, so the next request starts it again.
    on_end: Rc<dyn Fn()>,
    /// Settles once every message so far was handed to the transport or dropped.
    tail: RefCell<Promise<()>>,
    stopped: RefCell<Option<Promise<()>>>,
}

/// One request to the server.
struct Call {
    id: i64,
    message: JsonObject,
    is_tool_call: bool,
    signal: AbortSignal,
    /// The request's authority on the policy as it is at the handoff, not as it was decided.
    authority: Option<Rc<dyn McpRelayDispatch>>,
    context: Option<McpRelayContext>,
    /// Aborts once the call settles in any way.
    retired: AbortController,
    written: Cell<bool>,
    outcome: Resolver<Result<JsonObject, Fault>>,
    on_abort: RefCell<Option<AbortListener>>,
}

/// A message in the line to the server.
enum Queued {
    Message(JsonObject),
    Request(Rc<Call>),
    /// A person's answer to a form the server asked for during `call`, which `live` is alive with.
    Form {
        id: Value,
        call: Rc<Call>,
        live: AbortSignal,
        answer: McpRelayElicitationResult,
    },
}

/// Starts `server` and opens it. `on_end` runs when it can no longer be used.
pub(super) async fn start(
    relay: &Rc<Inner>,
    server: &RelayedMcpServer,
    on_end: Rc<dyn Fn()>,
) -> Result<Upstream, McpRelayFailureReason> {
    let options = &relay.options;
    let logger = &options.logger;
    let stopping = relay.stopping.signal();
    if stopping.aborted() {
        return Err(McpRelayFailureReason::SessionClosed);
    }
    let agent = AgentSpec {
        command: server.command.clone(),
        args: server.args.clone(),
        env: server
            .env
            .iter()
            .map(|(name, value)| (name.clone(), EnvValue::String(value.clone())))
            .collect(),
        ..AgentSpec::new(format!("mcp-{}", server.name), Default::default())
    };
    let spawn = SpawnAgentOptions {
        cwd: options.cwd.clone(),
        env: options.env.clone(),
        secrets: None,
        // The session's credential boundary holds for its servers as it does for its agent.
        withheld_env: (!options.withheld_env.is_empty()).then(|| options.withheld_env.clone()),
    };
    let could_not_spawn = |error: &OrreryError| {
        logger.warn(
            "relayed MCP server could not be spawned",
            json!({ "server": server.name, "error": describe_error(error) }),
        );
        McpRelayFailureReason::StartFailed
    };
    let process = options
        .host
        .spawn_agent(&agent, spawn)
        .await
        .map_err(|error| could_not_spawn(&error))?;
    let cleanup = process_cleanup(process.clone(), options.exit_grace_ms);
    let stream = match process.stream() {
        Ok(stream) => stream,
        Err(error) => {
            let _ = cleanup.run().await;
            return Err(could_not_spawn(&error));
        }
    };
    let running = Rc::new(Server {
        name: server.name.clone(),
        options: options.clone(),
        relay: Rc::downgrade(relay),
        cleanup,
        writer: stream.writable,
        pending: RefCell::default(),
        cancelled: RefCell::default(),
        tool_calls: RefCell::default(),
        next_id: Cell::new(0),
        ended: Cell::new(None),
        on_end,
        tail: RefCell::new(Promise::resolved(())),
        stopped: RefCell::default(),
    });
    // Registered before anything can wait on the server, so `close` stops it even mid-start.
    relay.running.borrow_mut().push(running.clone());
    orrery_base::spawn(running.clone().read(stream.readable));
    orrery_base::spawn({
        let (running, exited) = (running.clone(), process.exited());
        async move {
            // An exit that cannot be observed says nothing.
            if exited.await.is_ok() {
                running.end(McpRelayFailureReason::ServerExited);
            }
        }
    });

    let deadline = AbortSignal::timeout(Duration::from_millis(
        options.start_timeout_ms.unwrap_or(MCP_RELAY_START_TIMEOUT_MS),
    ));
    let initialize = object([
        ("protocolVersion", json!(RELAY_UPSTREAM_PROTOCOL_VERSION)),
        // Form elicitation only, and only where the session puts forms to a person (#1135).
        (
            "capabilities",
            if options.elicit.is_some() {
                json!({ "elicitation": {} })
            } else {
                json!({})
            },
        ),
        ("clientInfo", json!(options.client_info)),
    ]);
    let answer = running
        .request(
            "initialize",
            Some(initialize),
            AbortSignal::any([&stopping, &deadline]),
            None,
            None,
        )
        .await;
    match answer {
        Ok(initialized) => {
            // Not awaited: a server that stops reading must not hold the start.
            drop(running.enqueue(Queued::Message(object([(
                "method",
                json!("notifications/initialized"),
            )]))));
            logger.debug("relayed MCP server started", json!({ "server": server.name }));
            Ok(Upstream {
                initialized: Rc::new(initialized),
                server: running,
            })
        }
        Err(fault) => {
            running.stop().await;
            Err(match fault {
                _ if stopping.aborted() => McpRelayFailureReason::SessionClosed,
                Fault::Failed(McpRelayFailureReason::Deadline) => McpRelayFailureReason::StartTimeout,
                Fault::Failed(reason) => reason,
                Fault::Refused(_) | Fault::Answered(_) => McpRelayFailureReason::StartFailed,
            })
        }
    }
}

impl Server {
    /// Ends the server and its process. Settles once the process is gone or given up on.
    pub fn stop(self: &Rc<Self>) -> Promise<()> {
        if let Some(stopped) = &*self.stopped.borrow() {
            return stopped.clone();
        }
        let (stopped, settle) = Promise::with_resolver();
        *self.stopped.borrow_mut() = Some(stopped.clone());
        if let Some(relay) = self.relay.upgrade() {
            relay.running.borrow_mut().retain(|server| !Rc::ptr_eq(server, self));
        }
        self.end(McpRelayFailureReason::SessionClosed);
        let server = self.clone();
        orrery_base::spawn(async move {
            let _ = server.cleanup.run().await;
            settle.resolve(());
        });
        // Not waited for: a write the server is not reading would hold it for ever.
        let writer = self.writer.clone();
        orrery_base::spawn(async move {
            let closed = RelayFailure(McpRelayFailureReason::SessionClosed);
            let _ = writer.abort(OrreryError::foreign(closed)).await;
        });
        stopped
    }

    /// The server can no longer be used: everything it has pending fails.
    fn end(&self, reason: McpRelayFailureReason) {
        if self.ended.get().is_some() {
            return;
        }
        self.ended.set(Some(reason));
        let pending: Vec<Rc<Call>> = self.pending.borrow().values().cloned().collect();
        for call in pending {
            self.settle(&call, Err(Fault::Failed(reason)));
        }
        (self.on_end)();
    }

    /// The server broke the protocol: nothing it has pending can be trusted, so all of it fails and
    /// it stops.
    fn violation(self: &Rc<Self>, what: &str) {
        self.options.logger.warn(
            "relayed MCP server broke the protocol; stopping it",
            json!({ "server": self.name, "what": what }),
        );
        self.end(McpRelayFailureReason::InvalidResponse);
        drop(self.stop());
    }

    /// One message at a time is handed to the transport, each only once the one before it was
    /// taken. What decides whether it goes runs at that handoff, not when the message was queued: a
    /// request whose turn ended, whose deadline passed or whose authority no longer holds while it
    /// waited is dropped there and never reaches the server. Resolves to whether it was sent.
    fn enqueue(self: &Rc<Self>, message: Queued) -> Promise<Result<bool, OrreryError>> {
        let (handed, next) = Promise::with_resolver();
        let before = self.tail.replace(handed);
        let server = self.clone();
        Promise::spawn(async move {
            before.await;
            let sent = server.hand_over(message).await;
            next.resolve(());
            sent
        })
    }

    async fn hand_over(&self, queued: Queued) -> Result<bool, OrreryError> {
        // Its turn in line: anything asynchronous is decided first, while no other message can go
        // ahead of it, and then the last check, the message and the write happen in one synchronous
        // step.
        if self.ended.get().is_some() {
            return Ok(false);
        }
        if let Queued::Request(call) = &queued
            && (!self.prepare(call).await || self.ended.get().is_some() || !self.check(call))
        {
            return Ok(false);
        }
        let mut message = object([("jsonrpc", json!("2.0"))]);
        message.extend(match queued {
            Queued::Message(message) => message,
            Queued::Request(call) => call.message.clone(),
            Queued::Form { id, call, live, answer } => {
                // Decided at the handoff, not when the answer joined the line: the writer may still
                // have been busy with earlier messages, and a call that ended meanwhile takes the
                // person's answer with it.
                let gone = live.aborted() || !self.tool_calls.borrow().values().any(|own| Rc::ptr_eq(own, &call));
                let answer = if gone {
                    McpRelayElicitationResult::Cancel
                } else {
                    answer
                };
                object([("id", id), ("result", answer.to_json())])
            }
        });
        self.writer.write(message).await?;
        Ok(true)
    }

    async fn prepare(&self, call: &Rc<Call>) -> bool {
        if call.over() {
            return false;
        }
        if let Some(authority) = call.authority.clone() {
            // Its slot in line is held only while the request lives: when it ends, the line moves on,
            // and whatever the policy read says later dispatches nothing.
            let recheck = Promise::spawn(async move { authority.recheck().await });
            match call.signal.race(recheck).await {
                Err(_) => return false,
                Ok(Err(error)) => {
                    if !call.signal.aborted() {
                        self.settle(call, Err(Fault::Refused(error.message().to_owned())));
                    }
                    return false;
                }
                Ok(Ok(())) => {}
            }
        }
        !call.over()
    }

    fn check(&self, call: &Rc<Call>) -> bool {
        if call.over() {
            return false;
        }
        if let Some(Err(error)) = call.authority.as_ref().map(|authority| authority.dispatch()) {
            self.settle(call, Err(Fault::Refused(error.message().to_owned())));
            return false;
        }
        // Only now can an answer to it be taken: a reply to anything not yet sent is a reply to
        // nothing.
        call.written.set(true);
        if call.is_tool_call {
            self.tool_calls.borrow_mut().insert(call.id, call.clone());
        }
        self.pending.borrow_mut().insert(call.id, call.clone());
        true
    }

    /// Every path of a request ends here, and only the first one counts.
    fn settle(&self, call: &Rc<Call>, outcome: Result<JsonObject, Fault>) {
        if call.outcome.is_settled() {
            return;
        }
        call.outcome.resolve(outcome);
        self.pending.borrow_mut().shift_remove(&call.id);
        if self.tool_calls.borrow_mut().shift_remove(&call.id).is_some() {
            call.retired.abort_default();
        }
        drop(call.on_abort.take());
    }

    /// Sends a request once it reaches the head of the line. It settles whether or not the caller
    /// waits.
    pub fn request(
        self: &Rc<Self>,
        method: &str,
        params: Option<JsonObject>,
        signal: AbortSignal,
        authority: Option<Rc<dyn McpRelayDispatch>>,
        context: Option<McpRelayContext>,
    ) -> Promise<Result<JsonObject, Fault>> {
        if let Some(reason) = self.ended.get() {
            return Promise::resolved(Err(Fault::Failed(reason)));
        }
        if let Some(reason) = signal.reason() {
            return Promise::resolved(Err(Fault::Failed(why_aborted(&reason))));
        }
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        let mut message = object([("id", json!(id)), ("method", json!(method))]);
        if let Some(params) = params {
            message.insert("params".to_owned(), Value::Object(params));
        }
        let (answer, outcome) = Promise::with_resolver();
        let call = Rc::new(Call {
            id,
            message,
            is_tool_call: method == "tools/call",
            signal: signal.clone(),
            authority,
            context,
            retired: AbortController::new(),
            written: Cell::new(false),
            outcome,
            on_abort: RefCell::default(),
        });
        let listener = signal.on_abort({
            let (server, call) = (self.clone(), call.clone());
            move |reason| {
                if call.outcome.is_settled() {
                    return;
                }
                // Already with the server: tell it. Still queued: the handoff drops it.
                if call.written.get() {
                    server.cancelled.borrow_mut().insert(call.id);
                    drop(server.enqueue(Queued::Message(object([
                        ("method", json!("notifications/cancelled")),
                        ("params", json!({ "requestId": call.id, "reason": "cancelled" })),
                    ]))));
                }
                server.settle(&call, Err(Fault::Failed(why_aborted(reason))));
            }
        });
        *call.on_abort.borrow_mut() = Some(listener);
        let sent = self.enqueue(Queued::Request(call.clone()));
        let server = self.clone();
        orrery_base::spawn(async move {
            match sent.await {
                Ok(true) => {}
                Ok(false) => {
                    let reason = server.ended.get().unwrap_or(McpRelayFailureReason::Cancelled);
                    server.settle(&call, Err(Fault::Failed(reason)));
                }
                Err(error) => {
                    server.options.logger.debug(
                        "relayed MCP write failed",
                        json!({ "server": server.name, "error": describe_error(&error) }),
                    );
                    server.settle(&call, Err(Fault::Failed(McpRelayFailureReason::WriteFailed)));
                }
            }
        });
        answer
    }

    /// Takes what the server sends until its stream ends.
    async fn read(self: Rc<Self>, mut readable: Box<dyn MessageReader>) {
        loop {
            match readable.read().await {
                Ok(Some(message)) => {
                    if self.ended.get().is_none() {
                        self.receive(message);
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    self.options.logger.debug(
                        "relayed MCP server stream failed",
                        json!({ "server": self.name, "error": describe_error(&error) }),
                    );
                    break;
                }
            }
        }
        self.end(McpRelayFailureReason::ServerExited);
    }

    fn receive(self: &Rc<Self>, mut message: Map<String, Value>) {
        let id = message.get("id").cloned();
        if let Some(method) = message.get("method") {
            let Some(method) = method.as_str() else {
                return self.violation("a method that is not a string");
            };
            // Notifications belong to no request Orrery relays.
            let Some(id) = id else { return };
            if !(id.is_number() || id.is_string()) {
                return self.violation("a request id of the wrong type");
            }
            if method == "elicitation/create"
                && let Some(elicit) = &self.options.elicit
            {
                // A form asked during a tool call goes to a person when the session offers one
                // (#1135).
                self.put_form(elicit, id, message.shift_remove("params"));
            } else {
                // Any other request the server makes of its client: Orrery has nobody to put it to.
                drop(self.enqueue(Queued::Message(object([
                    ("id", id),
                    ("error", json!({ "code": METHOD_NOT_FOUND, "message": "not offered" })),
                ]))));
            }
            return;
        }
        let id = id.as_ref().and_then(Value::as_i64);
        if id.is_some_and(|id| self.cancelled.borrow_mut().remove(&id)) {
            return;
        }
        let call = id.and_then(|id| self.pending.borrow().get(&id).cloned());
        // An answer to nothing Orrery asked, or that cannot be matched: which request it settles is
        // ambiguous, so none is trusted.
        let Some(call) = call else {
            return self.violation("a response that matches no pending request");
        };
        let answer = match (message.shift_remove("result"), message.shift_remove("error")) {
            (Some(Value::Object(result)), None) => Ok(result),
            // Its code and a bounded, redacted message; whatever `data` it attached stays here.
            (None, Some(error)) => match (
                error.get("code").and_then(Value::as_i64),
                error.get("message").and_then(Value::as_str),
            ) {
                (Some(code), Some(said)) => {
                    let said = bounded(&(self.options.redact)(said), MCP_RELAY_ERROR_MESSAGE_LIMIT);
                    Err(Fault::Answered(McpProtocolError::new(code, said, None)))
                }
                _ => Err(Fault::Failed(McpRelayFailureReason::InvalidResponse)),
            },
            // Both, neither, or a result that is not an object: settled as a failure, never left
            // open.
            _ => Err(Fault::Failed(McpRelayFailureReason::InvalidResponse)),
        };
        self.settle(&call, answer);
    }

    /// A form the server asks for (#1135): put to `elicit` when it belongs to one tool call, else
    /// `cancel`.
    fn put_form(self: &Rc<Self>, elicit: &RelayElicit, id: Value, params: Option<Value>) {
        let respond = |result: McpRelayElicitationResult| {
            Queued::Message(object([("id", id.clone()), ("result", result.to_json())]))
        };
        // Only one call in flight says which call, turn and tool use the form is part of.
        let call = {
            let calls = self.tool_calls.borrow();
            match calls.values().next() {
                Some(call) if calls.len() == 1 => Some(call.clone()),
                _ => None,
            }
        };
        let (Some(call), Some(Value::Object(mut params))) = (call, params) else {
            drop(self.enqueue(respond(McpRelayElicitationResult::Cancel)));
            return;
        };
        // Only forms are offered: a page the server would send a person to is not shown.
        if params.get("mode").is_some_and(|mode| mode != "form") {
            drop(self.enqueue(respond(McpRelayElicitationResult::Decline)));
            return;
        }
        // The form lives only as long as its call: once the call settles in any way (a reply, an
        // error, a cancel, the server gone), the person's prompt is retired and nothing is forwarded.
        let live = AbortSignal::any([&call.signal, &call.retired.signal()]);
        let form = McpRelayElicitation {
            server: self.name.clone(),
            message: params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            requested_schema: params.shift_remove("requestedSchema"),
        };
        let answering = elicit(form, live.clone(), call.context.clone());
        let server = self.clone();
        orrery_base::spawn(async move {
            let answer = answering.await.unwrap_or_else(|error| {
                server.options.logger.debug(
                    "relayed MCP form not answered",
                    json!({ "server": server.name, "error": describe_error(&error) }),
                );
                McpRelayElicitationResult::Cancel
            });
            drop(server.enqueue(Queued::Form { id, call, live, answer }));
        });
    }
}

impl Call {
    /// Settled, or about to be.
    fn over(&self) -> bool {
        self.outcome.is_settled() || self.signal.aborted()
    }
}
