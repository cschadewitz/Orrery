//! A JSON-RPC connection to an agent over a stream of messages: `Connection` in the SDK's
//! core/jsonrpc.js, with the handlers its `client()` builder registers.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::abort::AbortName;
use orrery_base::{AbortController, AbortReason, AbortSignal, Logger, OrreryError, Promise, Resolver, Result, json};
use orrery_contracts::acp::{
    AnyMessage, MessageReader, MessageStream, MessageWriter, RequestError, SessionNotification, methods,
    protocol_error_response,
};
use orrery_js::json as js_json;
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use super::schemas;

/// What the client does with what the agent sends.
#[async_trait(?Send)]
pub trait Client {
    /// A `session/update`, checked. They come in the order the agent sent them.
    fn session_update(&self, notification: SessionNotification);

    /// Answers one request, each in a task of its own; `signal` aborts when the agent withdraws the
    /// request or the connection closes. The agent is told a [`RequestError`] as it is and any other
    /// error as an internal one. For a method the client does not have, the answer is
    /// [`RequestError::method_not_found`].
    async fn answer(&self, method: &str, params: Option<Value>, signal: AbortSignal) -> Result<Value>;
}

/// The client's end of a connection. Clones are the same connection, and dropping them all does not
/// close it: it closes with `close`, or when the agent ends its stream.
#[derive(Clone)]
pub struct Connection(Rc<Inner>);

struct Inner {
    outgoing: mpsc::UnboundedSender<Outgoing>,
    /// By id, so that a closed connection fails them in the order they were sent.
    pending: RefCell<BTreeMap<u64, Resolver<Result<Value>>>>,
    /// The agent's requests that are not answered yet, by the JSON of their id.
    incoming: RefCell<IndexMap<String, AbortController>>,
    next_request_id: Cell<u64>,
    /// Aborted with the reason once the connection is closed.
    closing: AbortController,
    closed: Resolver<()>,
    logger: Rc<dyn Logger>,
}

struct Outgoing {
    message: AnyMessage,
    sent: Resolver<Result<()>>,
}

impl Connection {
    /// Starts reading and answering at once.
    pub fn open(stream: MessageStream, client: Rc<dyn Client>, logger: Rc<dyn Logger>) -> Self {
        let (outgoing, queue) = mpsc::unbounded_channel();
        let inner = Rc::new(Inner {
            outgoing,
            pending: RefCell::default(),
            incoming: RefCell::default(),
            next_request_id: Cell::new(0),
            closing: AbortController::new(),
            closed: Promise::with_resolver().1,
            logger,
        });
        orrery_base::spawn(write(Rc::downgrade(&inner), stream.writable, queue));
        orrery_base::spawn(receive(inner.clone(), stream.readable, client));
        Connection(inner)
    }

    /// Settles when the connection closes, whoever closed it.
    pub fn closed(&self) -> Promise<()> {
        self.0.closed.promise()
    }

    /// Sends a request now; the promise is its answer. The agent's own error is a [`RequestError`],
    /// and the answer is not checked further than that.
    pub fn request(&self, method: &str, params: Value) -> Promise<Result<Value>> {
        if let Some(reason) = self.0.closed_reason() {
            return Promise::resolved(Err(reason));
        }
        let id = self.0.next_request_id.replace(self.0.next_request_id.get() + 1);
        let (answer, resolver) = Promise::with_resolver();
        self.0.pending.borrow_mut().insert(id, resolver);
        // A message that cannot be written closes the connection, which fails the request.
        drop(self.0.send(message([
            ("id", Value::from(id)),
            ("method", Value::from(method)),
            ("params", params),
        ])));
        answer
    }

    /// Sends a notification now; the promise settles once it is written.
    pub fn notify(&self, method: &str, params: Value) -> Promise<Result<()>> {
        self.0
            .send(message([("method", Value::from(method)), ("params", params)]))
    }

    /// Closes the connection and fails the requests that wait for an answer with `reason`. What the
    /// agent sent and was not handled yet is dropped. Does nothing once the connection is closed.
    pub fn close(&self, reason: Option<OrreryError>) {
        self.0.shutdown(reason);
    }
}

/// `{ jsonrpc: "2.0", ...fields }`.
fn message<const N: usize>(fields: [(&str, Value); N]) -> AnyMessage {
    let mut message = Map::new();
    message.insert("jsonrpc".to_owned(), Value::from("2.0"));
    message.extend(fields.map(|(name, value)| (name.to_owned(), value)));
    message
}

/// Writes one message at a time, in the order they were sent, for as long as the connection is
/// there: what is under the stream stays open until then, as the agent may still be reading.
async fn write(connection: Weak<Inner>, writable: Rc<dyn MessageWriter>, mut queue: mpsc::UnboundedReceiver<Outgoing>) {
    while let Some(Outgoing { message, sent }) = queue.recv().await {
        let Some(connection) = connection.upgrade() else { return };
        if let Some(reason) = connection.closed_reason() {
            sent.resolve(Err(reason));
            continue;
        }
        let written = writable.write(message).await;
        if let Err(error) = &written {
            connection.shutdown(Some(error.clone()));
        }
        sent.resolve(written);
    }
}

async fn receive(connection: Rc<Inner>, mut readable: Box<dyn MessageReader>, client: Rc<dyn Client>) {
    let closed = connection.closing.signal();
    let failed = loop {
        let message = tokio::select! {
            biased;
            _ = closed.wait() => break None,
            message = readable.read() => message,
        };
        match message {
            Ok(Some(message)) => connection.receive(message, &client),
            Ok(None) => break None,
            Err(error) => break Some(error),
        }
        // Who waited for this message goes on before the next one is handled, as in JavaScript: a
        // turn that ended is over before the updates sent after it arrive.
        tokio::task::yield_now().await;
    };
    connection.shutdown(failed);
}

/// `isJsonRpcId`.
fn is_id(id: &Value) -> bool {
    match id {
        Value::Null | Value::String(_) => true,
        Value::Number(number) => number.as_f64().is_some_and(f64::is_finite),
        Value::Bool(_) | Value::Array(_) | Value::Object(_) => false,
    }
}

fn is_envelope(message: &AnyMessage) -> bool {
    message.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
}

/// The answer in a response, or `None` when the response is malformed (`isResponseMessage`).
fn answer_in(response: &AnyMessage) -> Option<Result<Value>> {
    if !is_envelope(response) {
        return None;
    }
    match (response.get("result"), response.get("error")) {
        (Some(result), None) => Some(Ok(result.clone())),
        (None, Some(error)) => {
            let code = error.get("code")?.as_f64().filter(|code| code.fract() == 0.0)?;
            let message = error.get("message")?.as_str()?;
            // A whole number; one past the range of an i64 is no code anybody compares.
            let error = RequestError::new(code as i64, message, error.get("data").cloned());
            Some(Err(error.into()))
        }
        _ => None,
    }
}

impl Inner {
    fn closed_reason(&self) -> Option<OrreryError> {
        self.closing.signal().reason().map(|reason| reason.to_error())
    }

    fn send(&self, message: AnyMessage) -> Promise<Result<()>> {
        if let Some(reason) = self.closed_reason() {
            return Promise::resolved(Err(reason));
        }
        let (promise, sent) = Promise::with_resolver();
        if let Err(unsent) = self.outgoing.send(Outgoing { message, sent }) {
            // The runtime is ending and took the task that writes.
            unsent.0.sent.resolve(Err(OrreryError::plain("ACP connection closed")));
        }
        promise
    }

    fn shutdown(&self, error: Option<OrreryError>) {
        if self.closing.signal().aborted() {
            return;
        }
        let error = error.unwrap_or_else(|| OrreryError::plain("ACP connection closed"));
        self.closing.abort(error.clone());
        self.closed.resolve(());
        for (_, waiting) in std::mem::take(&mut *self.pending.borrow_mut()) {
            waiting.resolve(Err(error.clone()));
        }
        let incoming = std::mem::take(&mut *self.incoming.borrow_mut());
        for request in incoming.values() {
            request.abort(error.clone());
        }
    }

    fn receive(self: &Rc<Self>, mut message: AnyMessage, client: &Rc<dyn Client>) {
        let has = |name: &str| message.contains_key(name);
        let call = is_envelope(&message)
            && message.get("method").is_some_and(Value::is_string)
            && message.get("id").is_none_or(is_id);
        // Response-shaped messages, malformed ones included, are never answered.
        let response = !has("method") && (has("id") || has("result") || has("error"));
        if response {
            return self.receive_response(message);
        }
        if !call {
            let refused = RequestError::invalid_request(Some(Value::Object(message)), None);
            drop(self.send(protocol_error_response(&refused)));
            return;
        }
        let method = match message.remove("method") {
            Some(Value::String(method)) => method,
            _ => return,
        };
        let params = message.remove("params");
        match message.remove("id") {
            Some(id) => self.receive_request(id, method, params, client.clone()),
            None => self.receive_notification(&method, params, client),
        }
    }

    fn receive_notification(&self, method: &str, params: Option<Value>, client: &Rc<dyn Client>) {
        match method {
            methods::CANCEL_REQUEST => {
                let Some(id) = params
                    .as_ref()
                    .and_then(|params| params.get("requestId"))
                    .filter(|id| is_id(id))
                else {
                    return;
                };
                let withdrawn = self.incoming.borrow().get(&js_json::stringify(id)).cloned();
                if let Some(request) = withdrawn {
                    let reason = RequestError {
                        data: Some(json!({ "requestId": id })),
                        ..RequestError::request_cancelled()
                    };
                    request.abort(OrreryError::from(reason));
                }
            }
            methods::client::SESSION_UPDATE => match schemas::session_notification(params) {
                Ok(Some(notification)) => client.session_update(notification),
                Ok(None) => {}
                Err(_) => self.logger.warn("Error handling notification", json!({})),
            },
            _ => {}
        }
    }

    fn receive_request(self: &Rc<Self>, id: Value, method: String, params: Option<Value>, client: Rc<dyn Client>) {
        let key = js_json::stringify(&id);
        let request = AbortController::new();
        self.incoming.borrow_mut().insert(key.clone(), request.clone());
        let connection = self.clone();
        orrery_base::spawn(async move {
            let signal = request.signal();
            let answer = client.answer(&method, params, signal.clone()).await;
            let outcome = match answer {
                Ok(result) => ("result", result),
                Err(error) => ("error", refusal(&error, &signal).to_json()),
            };
            // Once the connection is closed there is nobody to answer.
            let _ = connection.send(message([("id", id), outcome])).await;
            let mut incoming = connection.incoming.borrow_mut();
            // An agent that used the id again has a newer request under it.
            if incoming.get(&key).is_some_and(|now| now.signal().same_as(&signal)) {
                incoming.shift_remove(&key);
            }
        });
    }

    fn receive_response(&self, response: AnyMessage) {
        let waiting = response
            .get("id")
            .and_then(Value::as_f64)
            .filter(|id| id.fract() == 0.0 && *id >= 0.0)
            // Whole and not negative, checked just above.
            .and_then(|id| self.pending.borrow_mut().remove(&(id as u64)));
        match waiting {
            Some(waiting) => waiting.resolve(
                answer_in(&response)
                    .unwrap_or_else(|| Err(RequestError::invalid_request(Some(Value::Object(response)), None).into())),
            ),
            None if response.contains_key("id") => {
                self.logger.warn("Got response to unknown request", json!({}));
            }
            // Its keys only: a message can carry credentials.
            None => self.logger.warn(
                "Invalid message",
                json!({ "type": "object", "keys": response.keys().collect::<Vec<_>>() }),
            ),
        }
    }
}

/// What the agent is told of a request that failed (`errorToRequestResult`).
fn refusal(error: &OrreryError, signal: &AbortSignal) -> RequestError {
    if let Some(reason) = signal.reason()
        && error.attached::<AbortName>() == Some(&AbortName::AbortError)
    {
        return withdrawn(&reason);
    }
    if let Some(error) = error.downcast_ref::<RequestError>() {
        return error.clone();
    }
    let details = error.message();
    RequestError::internal_error(Some(if details.is_empty() {
        json!({})
    } else {
        js_json::parse(details).unwrap_or_else(|_| json!({ "details": details }))
    }))
}

/// `requestCancelledError`.
fn withdrawn(reason: &AbortReason) -> RequestError {
    let error = match reason {
        AbortReason::Error(error) => error.downcast_ref::<RequestError>(),
        AbortReason::Default | AbortReason::Timeout | AbortReason::Text(_) => None,
    };
    match error {
        Some(error) if error.code == -32800 => error.clone(),
        _ => RequestError {
            data: Some(match reason {
                AbortReason::Text(text) => Value::from(&**text),
                // An `Error` has no properties of its own that JSON shows.
                AbortReason::Default | AbortReason::Timeout | AbortReason::Error(_) => json!({}),
            }),
            ..RequestError::request_cancelled()
        },
    }
}

#[cfg(test)]
mod tests;
