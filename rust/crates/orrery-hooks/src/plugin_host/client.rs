//! Calls to the plugin host, and the calls it makes. The messages are described in
//! packages/cli/src/plugin-host.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use orrery_base::{
    AbortController, AbortListener, AbortSignal, ErrorCode, InFlight, Json, LocalBoxFuture, Logger, OrreryError,
    Promise, Resolver, Result, json, spawn,
};
use orrery_js::json::stringify;

use super::error::write_error;
use super::frames;
pub use super::process::{Answer, PluginHostProgram};
use super::process::{Heard, Hearing, HostProcess, answer_of};
use super::streams::{HostStreamReader, HostStreamWriter, Streams};

/// The messages this client speaks. A host of another version is refused.
const PROTOCOL: u64 = 3;
/// How long the daemon's thread waits for a synchronous function of a plugin.
const LONGEST_BLOCK: Duration = Duration::from_secs(30);
/// How long a host whose input is closed gets to exit: longer than what [`PluginHost::stopping`] gives plugins.
const CLOSE_GRACE: Duration = Duration::from_secs(4);
/// How long after it was killed.
const KILL_GRACE: Duration = Duration::from_secs(5);

/// Answers a method the host calls. The number names the call, for a method whose work calls back.
pub type CallHandler = Rc<dyn Fn(HostCall) -> LocalBoxFuture<'static, Answer>>;
pub type NotifyHandler = Rc<dyn Fn(Json)>;

/// One call from the host.
pub struct HostCall {
    pub id: u64,
    pub params: Json,
    /// Fires when the plugin cancels the call, and when the host is gone.
    pub signal: AbortSignal,
}

struct Waiting {
    answer: Resolver<Answer>,
    /// Passes the caller's cancellation on for as long as the call waits.
    _cancel: Option<AbortListener>,
    _in_flight: InFlight,
}

pub(super) struct Inner {
    process: RefCell<HostProcess>,
    logger: Rc<dyn Logger>,
    ready: Resolver<Result<()>>,
    next_id: Cell<u64>,
    waiting: RefCell<HashMap<u64, Waiting>>,
    /// The host's own calls that are being answered.
    serving: RefCell<HashMap<u64, AbortController>>,
    calls: RefCell<HashMap<&'static str, CallHandler>>,
    notifications: RefCell<HashMap<&'static str, NotifyHandler>>,
    pub streams: Streams,
    closing: Cell<bool>,
    ended: Resolver<()>,
}

/// The process that runs `config.plugins`. Clones are the same host; when the last one is dropped the
/// host's input ends, and with it the host.
#[derive(Clone)]
pub struct PluginHost(Rc<Inner>);

impl fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginHost").field("ended", &self.ended()).finish()
    }
}

impl PluginHost {
    /// Starts the host, and waits until it can load plugins.
    pub async fn start(program: &PluginHostProgram, logger: Rc<dyn Logger>) -> Result<PluginHost> {
        let (process, hearing) = HostProcess::start(program).map_err(|error| {
            let message = format!("the plugin host does not start: {}: {error}", program.node);
            OrreryError::new(ErrorCode::Internal, message)
        })?;
        let host = PluginHost(Rc::new(Inner {
            process: RefCell::new(process),
            logger,
            ready: Promise::with_resolver().1,
            next_id: Cell::new(1),
            waiting: RefCell::default(),
            serving: RefCell::default(),
            calls: RefCell::default(),
            notifications: RefCell::default(),
            streams: Streams::default(),
            closing: Cell::new(false),
            ended: Promise::with_resolver().1,
        }));
        spawn(listen(Rc::downgrade(&host.0), hearing));
        host.0.ready.promise().await?;
        Ok(host)
    }

    /// Call `method` in the host. It is sent before this returns. `signal` cancels it there, and the
    /// host still answers.
    pub fn call(&self, method: &str, params: Json, signal: Option<&AbortSignal>) -> Promise<Answer> {
        self.call_numbered(method, params, signal).1
    }

    /// `call` with the number the host knows the call by, for notifications that name it.
    pub(super) fn call_numbered(
        &self,
        method: &str,
        params: Json,
        signal: Option<&AbortSignal>,
    ) -> (u64, Promise<Answer>) {
        let id = self.0.next_id();
        if self.ended() {
            return (id, Promise::resolved(Err(gone())));
        }
        let (promise, answer) = Promise::with_resolver();
        self.0
            .message(&json!({ "op": "call", "id": id, "method": method, "params": params }));
        let inner = Rc::downgrade(&self.0);
        let cancel = signal.map(|signal| {
            signal.on_abort(move |reason| {
                if let Some(inner) = inner.upgrade() {
                    inner.message(&json!({ "op": "cancel", "id": id, "reason": reason.to_js_string() }));
                }
            })
        });
        let waiting = Waiting {
            answer,
            _cancel: cancel,
            _in_flight: InFlight::new(),
        };
        self.0.waiting.borrow_mut().insert(id, waiting);
        (id, promise)
    }

    /// Call a synchronous function of a plugin, with the daemon's thread blocked until it answers, as
    /// calling it in the daemon would be. JavaScript never waits this way for the daemon, so the two
    /// cannot wait for each other. A host that takes too long is ended: it would block every such call.
    pub fn call_sync(&self, method: &str, params: Json) -> Answer {
        let id = self.0.next_id();
        let answered = self.0.process.borrow().block_on(id).ok_or_else(gone)?;
        self.0
            .message(&json!({ "op": "call", "id": id, "method": method, "params": params }));
        match answered.recv_timeout(LONGEST_BLOCK) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Disconnected) => Err(gone()),
            Err(RecvTimeoutError::Timeout) => {
                self.0.process.borrow().kill();
                let seconds = LONGEST_BLOCK.as_secs();
                let message = format!("the plugin host did not answer '{method}' in {seconds} seconds and was stopped");
                Err(OrreryError::new(ErrorCode::Internal, message))
            }
        }
    }

    pub fn notify(&self, method: &str, params: Json) {
        self.0
            .message(&json!({ "op": "notify", "method": method, "params": params }));
    }

    /// Answer the host's calls of `method`. The calls are started in the order they came in.
    pub fn on_call(&self, method: &'static str, handler: CallHandler) {
        self.0.calls.borrow_mut().insert(method, handler);
    }

    pub fn on_notify(&self, method: &'static str, handler: NotifyHandler) {
        self.0.notifications.borrow_mut().insert(method, handler);
    }

    /// What the host sends on `stream`, from its first byte. For whoever takes it first.
    pub fn read_stream(&self, stream: u32) -> HostStreamReader {
        HostStreamReader::new(&self.0, stream)
    }

    /// Bytes for the host on `stream`. Dropping the writer ends the stream.
    pub fn write_stream(&self, stream: u32) -> HostStreamWriter {
        HostStreamWriter::new(&self.0, stream)
    }

    /// Whether the host is gone.
    pub fn ended(&self) -> bool {
        self.0.ended()
    }

    /// Settles once the host is gone.
    pub(super) fn end(&self) -> Promise<()> {
        self.0.ended.promise()
    }

    /// The daemon stops: what plugins have under way gets 2 s from now, and then the host exits.
    /// Until its input is closed it still answers.
    pub fn stopping(&self) {
        if !self.0.closing.replace(true) {
            self.notify("close", json!({}));
        }
    }

    /// End the host: its input is closed, and it is killed if it has not gone soon.
    pub async fn close(&self) {
        self.stopping();
        self.0.process.borrow_mut().close();
        let ended = self.0.ended.promise();
        if tokio::time::timeout(CLOSE_GRACE, ended.clone()).await.is_err() {
            self.0.process.borrow().kill();
            // A process that even that does not end, for want of a disk for example, holds up no daemon.
            if tokio::time::timeout(KILL_GRACE, ended).await.is_err() {
                self.0.over("it does not end");
            }
        }
    }
}

fn gone() -> OrreryError {
    OrreryError::new(ErrorCode::Internal, "the plugin host has ended")
}

async fn listen(inner: Weak<Inner>, mut hearing: Hearing) {
    while let Some(heard) = hearing.next().await {
        let Some(inner) = inner.upgrade() else { return };
        match heard {
            Heard::Message(message) => inner.hear(message),
            Heard::Bytes(stream, bytes) => {
                let unread = inner.streams.hear(stream, bytes);
                inner.took(stream, unread);
            }
            Heard::Ended(how) => inner.over(&how),
        }
    }
}

impl Inner {
    pub fn ended(&self) -> bool {
        self.ended.is_settled()
    }

    /// Send `bytes` on `stream`, or its end if there are none.
    pub fn bytes(&self, stream: u32, bytes: &[u8]) {
        self.frame(frames::BYTES, &[&stream.to_be_bytes(), bytes]);
    }

    /// Let the host send as many `bytes` more on `stream`: those that it sent before are dealt with.
    pub fn took(&self, stream: u32, bytes: usize) {
        if bytes > 0 && !self.ended() {
            self.message(&json!({ "op": "taken", "stream": stream, "bytes": bytes }));
        }
    }

    fn next_id(&self) -> u64 {
        self.next_id.replace(self.next_id.get() + 1)
    }

    fn message(&self, message: &Json) {
        self.frame(frames::JSON, &[stringify(message).as_bytes()]);
    }

    fn frame(&self, kind: u8, parts: &[&[u8]]) {
        match frames::frame(kind, parts) {
            Ok(frame) => self.process.borrow().send(frame),
            // It cannot be sent, and leaving it out would leave somebody waiting for ever.
            Err(error) => {
                self.logger
                    .error("plugin host", json!({ "message": error.to_string() }));
                self.process.borrow().kill();
            }
        }
    }

    fn hear(self: &Rc<Self>, message: Json) {
        let id = message.get("id").and_then(Json::as_u64);
        match (message.get("op").and_then(Json::as_str), id) {
            (Some("result" | "error"), Some(id)) => {
                let waiting = self.waiting.borrow_mut().remove(&id);
                if let (Some(waiting), Some(answer)) = (waiting, answer_of(&message)) {
                    waiting.answer.resolve(answer);
                }
            }
            (Some("call"), Some(id)) => self.serve(id, message),
            (Some("cancel"), Some(id)) => {
                let call = self.serving.borrow().get(&id).cloned();
                if let Some(call) = call {
                    call.abort(message.get("reason").and_then(Json::as_str).unwrap_or("cancelled"));
                }
            }
            (Some("taken"), _) => {
                let number = |field| message.get(field).and_then(Json::as_u64);
                let stream = number("stream").and_then(|stream| u32::try_from(stream).ok());
                let bytes = number("bytes").and_then(|bytes| usize::try_from(bytes).ok());
                if let Some((stream, bytes)) = stream.zip(bytes) {
                    self.streams.taken(stream, bytes);
                }
            }
            (Some("notify"), _) => {
                let method = message.get("method").and_then(Json::as_str).unwrap_or_default();
                let handler = self.notifications.borrow().get(method).cloned();
                match handler {
                    Some(handler) => handler(params_of(message)),
                    None => self.unknown("a notification", method),
                }
            }
            (Some("ready"), _) => {
                let speaks = message.get("protocol").and_then(Json::as_u64);
                self.ready.resolve(if speaks == Some(PROTOCOL) {
                    Ok(())
                } else {
                    Err(OrreryError::new(
                        ErrorCode::Internal,
                        "the plugin host is of another version of Orrery than this daemon",
                    ))
                });
            }
            (op, _) => self.unknown("a message", op.unwrap_or_default()),
        }
    }

    fn unknown(&self, what: &str, name: &str) {
        self.logger.warn(
            "plugin host",
            json!({ "message": format!("it sent {what} that is not known"), "name": name }),
        );
    }

    fn serve(self: &Rc<Self>, id: u64, message: Json) {
        let method = message.get("method").and_then(Json::as_str).unwrap_or_default();
        let handler = self.calls.borrow().get(method).cloned();
        let Some(handler) = handler else {
            let error = OrreryError::new(
                ErrorCode::NotSupported,
                format!("the daemon has no '{method}' for plugins"),
            );
            return self.answer(id, Err(error));
        };
        let call = AbortController::new();
        let signal = call.signal();
        self.serving.borrow_mut().insert(id, call);
        let answer = handler(HostCall {
            id,
            params: params_of(message),
            signal,
        });
        let inner = Rc::downgrade(self);
        spawn(async move {
            let answer = answer.await;
            if let Some(inner) = inner.upgrade() {
                inner.serving.borrow_mut().remove(&id);
                inner.answer(id, answer);
            }
        });
    }

    fn answer(&self, id: u64, answer: Answer) {
        self.message(&match answer {
            Ok(Some(value)) => json!({ "op": "result", "id": id, "value": value }),
            Ok(None) => json!({ "op": "result", "id": id }),
            Err(error) => json!({ "op": "error", "id": id, "error": write_error(&error) }),
        });
    }

    /// The host is gone: nothing it was asked will be answered, and nobody waits for what it asked. Of a
    /// daemon that stops, nobody hears of it: a step that its process ended with has not failed, and is
    /// taken up again after the next start.
    fn over(&self, how: &str) {
        self.ended.resolve(());
        if !self.closing.get() {
            self.logger.error(
                "the plugin host has ended; plugins do not work until the daemon is restarted",
                json!({ "how": how }),
            );
        }
        self.ready.resolve(Err(OrreryError::new(
            ErrorCode::Internal,
            format!("the plugin host ended before it could load plugins: {how}"),
        )));
        let waiting = std::mem::take(&mut *self.waiting.borrow_mut());
        if !self.closing.get() {
            for (_, waiting) in waiting {
                waiting.answer.resolve(Err(gone()));
            }
        }
        let serving = std::mem::take(&mut *self.serving.borrow_mut());
        for (_, call) in serving {
            call.abort(gone());
        }
        self.streams.over();
    }
}

/// Without its last user a host is not heard any more, so whoever waits for its end hears of it here.
impl Drop for Inner {
    fn drop(&mut self) {
        self.ended.resolve(());
        self.streams.over();
    }
}

fn params_of(mut message: Json) -> Json {
    message.get_mut("params").map(Json::take).unwrap_or_default()
}
