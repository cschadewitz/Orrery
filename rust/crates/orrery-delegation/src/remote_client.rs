//! JSON-RPC to another Orrery daemon over connections handed out one at a time (#883). From
//! packages/daemon/src/delegation/remote-client.ts.
//!
//! Each connection is a stream from the profile's `SshTunnel::connect`, an authenticated `ssh -W`
//! channel to the daemon's loopback port, so a request that carries the credential is bound to that exact
//! channel and is never sent to whatever might listen on a local port. Requests that arrive while the
//! tunnel cannot give a stream fail before a byte is written; the client never redials under a request.
//!
//! HTTP only: the delegating session reads the remote run's log by cursor (`runs.events`), so it has
//! nothing to resume after a dropped connection beyond the cursor it already holds.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use http::Request;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::client::conn::http1::{self, SendRequest};
use hyper_util::rt::TokioIo;
use orrery_auth::link_proof::{LinkProofOutcome, ask_link_proof};
use orrery_base::{AbortController, AbortSignal, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_protocol::remote_access::Connection;
use orrery_protocol::{ProtocolError, RESPONSE_MESSAGE_SCHEMA, ResponseMessage};
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::remote_file::ConnectionCall;

/// Opens one stream to the remote daemon, or says why it cannot.
pub type StreamConnect = Rc<dyn Fn() -> Result<Box<dyn Connection>>>;

/// The remote daemon answered, and refused. `code` is its wire code (`AUTH_INVALID`, `RUN_STATE`, …).
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteFault {
    pub method: String,
    pub code: String,
    pub details: Option<JsonObject>,
    message: String,
}

impl RemoteFault {
    pub fn new(method: impl Into<String>, error: &ProtocolError) -> Self {
        let method = method.into();
        RemoteFault {
            message: format!("{method}: {}: {}", error.code, error.message),
            method,
            code: error.code.clone(),
            details: error.details.clone().map(|details| details.into_iter().collect()),
        }
    }

    /// The remote's refusal, when `error` is one.
    pub fn of(error: &OrreryError) -> Option<&RemoteFault> {
        error.downcast_ref()
    }

    pub fn detail(&self, name: &str) -> Option<&Json> {
        self.details.as_ref()?.get(name)
    }
}

impl fmt::Display for RemoteFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RemoteFault {}

/// No answer: the stream could not be opened, broke, or the call timed out. Nothing says whether the
/// daemon acted on the request, so only an idempotent call may be repeated.
#[derive(Clone, Debug)]
pub struct RemoteUnreachable {
    pub method: String,
    pub cause: OrreryError,
}

impl RemoteUnreachable {
    pub fn new(method: impl Into<String>, cause: OrreryError) -> Self {
        RemoteUnreachable {
            method: method.into(),
            cause,
        }
    }

    /// The missing answer, when `error` is one.
    pub fn of(error: &OrreryError) -> Option<&RemoteUnreachable> {
        error.downcast_ref()
    }
}

/// `String(error)`: these two errors have names of their own.
pub(crate) fn js_string(error: &OrreryError) -> String {
    let name = match error {
        fault if RemoteFault::of(fault).is_some() => "RemoteFault",
        lost if RemoteUnreachable::of(lost).is_some() => "RemoteUnreachable",
        other => return other.to_js_string(),
    };
    format!("{name}: {}", error.message())
}

impl fmt::Display for RemoteUnreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: no answer from the remote daemon", self.method)
    }
}

impl std::error::Error for RemoteUnreachable {}

/// The most one answer may be: an artifact's text is capped at 1 MB on the daemon side.
const ANSWER_LIMIT: usize = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// How many requests a client has under way at once, each on a connection of its own.
const MAX_SOCKETS: usize = 4;

/// One HTTP connection. Dropping it closes the stream under it.
struct Http {
    sender: SendRequest<Full<Bytes>>,
    driver: AbortHandle,
}

impl Drop for Http {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

/// Connections kept open between requests, so a burst of calls shares one stream.
struct Pool {
    connect: StreamConnect,
    /// Set for a pool that opens exactly one stream: once that stream is gone a further request fails
    /// before a byte is written instead of opening another one. What one call verified about the
    /// remote then holds for the next.
    once: Option<Cell<bool>>,
    /// Requests under way, in the order they came.
    sockets: Semaphore,
    idle: RefCell<Vec<Http>>,
    /// Ends the requests under way when the pool closes.
    closing: RefCell<AbortController>,
}

impl Pool {
    fn new(connect: StreamConnect, once: bool) -> Self {
        Pool {
            connect,
            once: once.then(|| Cell::new(false)),
            sockets: Semaphore::new(if once { 1 } else { MAX_SOCKETS }),
            idle: RefCell::default(),
            closing: RefCell::new(AbortController::new()),
        }
    }

    async fn http(&self) -> Result<Http> {
        loop {
            let idle = self.idle.borrow_mut().pop();
            let Some(mut http) = idle else { break };
            if http.sender.ready().await.is_ok() {
                return Ok(http);
            }
        }
        if let Some(opened) = &self.once
            && opened.replace(true)
        {
            return Err(OrreryError::plain(
                "the verified connection to the remote daemon is gone",
            ));
        }
        let stream = (self.connect)()?;
        let (sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(OrreryError::foreign)?;
        // What ends the connection ends the request on it too, which says so.
        let driver = tokio::task::spawn_local(async move {
            let _ = connection.await;
        })
        .abort_handle();
        Ok(Http { sender, driver })
    }

    /// One request and the whole of its answer.
    async fn exchange(&self, request: Request<Full<Bytes>>) -> Result<(u16, Vec<u8>)> {
        let _socket = self.sockets.acquire().await.map_err(OrreryError::foreign)?;
        let mut http = self.http().await?;
        let response = http.sender.send_request(request).await.map_err(OrreryError::foreign)?;
        let status = response.status().as_u16();
        let body = Limited::new(response.into_body(), ANSWER_LIMIT)
            .collect()
            .await
            .map_err(|error| {
                if error.is::<LengthLimitError>() {
                    return OrreryError::plain("answer too large");
                }
                match error.downcast::<hyper::Error>() {
                    Ok(error) => OrreryError::foreign(*error),
                    Err(error) => OrreryError::plain(error.to_string()),
                }
            })?;
        self.idle.borrow_mut().push(http);
        Ok((status, body.to_bytes().to_vec()))
    }

    fn close(&self) {
        let closing = self.closing.replace(AbortController::new());
        self.idle.take();
        closing.abort("socket hang up");
    }
}

/// Proves that the connection its calls go over is to the daemon they are meant for.
pub type Prove = Rc<dyn Fn(ConnectionCall) -> LocalBoxFuture<'static, Result<()>>>;

/// What a caller may say of one call.
#[derive(Clone, Default)]
pub struct CallOptions {
    /// Default: the client's.
    pub timeout_ms: Option<u64>,
    /// Ends the call when it aborts. One that has already aborted does not.
    pub signal: Option<AbortSignal>,
}

pub struct RemoteClientOptions {
    pub connect: StreamConnect,
    /// The bearer credential the remote daemon issued for this daemon.
    pub token: String,
    /// Per-call limit. Default 30 s.
    pub timeout_ms: Option<u64>,
}

struct Caller {
    token: String,
    timeout_ms: u64,
    next_id: Cell<i64>,
}

impl Caller {
    async fn send(&self, pool: &Pool, method: &str, params: Json, options: CallOptions) -> Result<Json> {
        let id = self.next_id.replace(self.next_id.get() + 1);
        let body = json!({ "kind": "request", "id": id, "method": method, "params": params });
        let headers = [
            ("content-type", "application/json".to_owned()),
            ("authorization", format!("Bearer {}", self.token)),
        ];
        let (status, answer) = self
            .exchange(
                pool,
                method,
                "/rpc",
                orrery_js::json::stringify(&body),
                options,
                headers,
            )
            .await?;
        let unreachable = |cause| OrreryError::foreign(RemoteUnreachable::new(method, cause));
        let answer = parse_answer(&answer).map_err(unreachable)?;
        let no_answer = || unreachable(OrreryError::plain(format!("HTTP {status} with no Orrery answer")));
        let answer = RESPONSE_MESSAGE_SCHEMA.safe_parse(&answer).map_err(|_| no_answer())?;
        match orrery_js::json::from_value::<ResponseMessage>(answer).map_err(|_| no_answer())? {
            ResponseMessage::Ok(answer) => Ok(answer.result),
            ResponseMessage::NotOk(answer) => Err(OrreryError::foreign(RemoteFault::new(method, &answer.error))),
        }
    }

    /// A request without the credential. This is the only sender that never attaches it.
    async fn ask<N: AsRef<str>>(
        &self,
        pool: &Pool,
        path: &str,
        headers: impl IntoIterator<Item = (N, String)>,
        options: CallOptions,
    ) -> Result<(u16, Option<Json>)> {
        let (status, answer) = self.exchange(pool, path, path, String::new(), options, headers).await?;
        Ok((status, parse_answer(&answer).ok()))
    }

    /// One POST and its answer. Fails with `RemoteUnreachable` when no whole answer came back; whatever
    /// ends it early closes the connection it was on.
    async fn exchange<N: AsRef<str>>(
        &self,
        pool: &Pool,
        method: &str,
        path: &str,
        body: String,
        options: CallOptions,
        headers: impl IntoIterator<Item = (N, String)>,
    ) -> Result<(u16, Vec<u8>)> {
        let unreachable = |cause| OrreryError::foreign(RemoteUnreachable::new(method, cause));
        // Never dialled: the pool's connection is the tunnel's stream. The host names the remote
        // loopback for the daemon's Host check.
        let mut request = Request::post(path)
            .header("host", "127.0.0.1")
            .header("connection", "keep-alive");
        for (name, value) in headers {
            request = request.header(name.as_ref(), value);
        }
        let request = request
            .header("content-length", body.len())
            .body(Full::new(Bytes::from(body)))
            .map_err(|error| unreachable(OrreryError::foreign(error)))?;
        let closing = pool.closing.borrow().signal();
        let signal = options.signal.filter(|signal| !signal.aborted());
        let limit = Duration::from_millis(options.timeout_ms.unwrap_or(self.timeout_ms));
        let work = closing.race(tokio::time::timeout(limit, pool.exchange(request)));
        let ended = match &signal {
            Some(signal) => signal
                .race(work)
                .await
                .map_err(|_| unreachable(OrreryError::plain("aborted")))?,
            None => work.await,
        };
        ended
            .map_err(|closed| unreachable(OrreryError::plain(closed.to_js_string())))?
            .map_err(|_| unreachable(OrreryError::plain("timed out")))?
            .map_err(unreachable)
    }
}

fn parse_answer(bytes: &[u8]) -> Result<Json> {
    orrery_js::json::parse(&String::from_utf8_lossy(bytes)).map_err(OrreryError::foreign)
}

pub struct RemoteDaemonClient {
    connect: StreamConnect,
    caller: Rc<Caller>,
    pool: Pool,
}

impl RemoteDaemonClient {
    pub fn new(options: RemoteClientOptions) -> Self {
        RemoteDaemonClient {
            pool: Pool::new(options.connect.clone(), false),
            connect: options.connect,
            caller: Rc::new(Caller {
                token: options.token,
                timeout_ms: options.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
                next_id: Cell::new(1),
            }),
        }
    }

    /// One call. Gives the result, or fails with a [`RemoteFault`] or [`RemoteUnreachable`].
    pub async fn call(&self, method: &str, params: Json, options: CallOptions) -> Result<Json> {
        self.caller.send(&self.pool, method, params, options).await
    }

    /// Calls that all travel on one new connection, closed when this is dropped (#363). A call after
    /// that connection broke fails with [`RemoteUnreachable`] without sending anything, so a check made
    /// by an earlier call is about the daemon a later call reaches.
    pub fn one_connection(&self) -> OneConnection {
        OneConnection {
            caller: self.caller.clone(),
            pool: Pool::new(self.connect.clone(), true),
        }
    }

    /// Like [`one_connection`](Self::one_connection), with one difference: nothing on the connection
    /// carries the credential until `confirm` has passed (#2011). `confirm` gets requests that are sent
    /// without it, on the same stream the calls then use, so what it establishes about the daemon is
    /// about the daemon the credential goes to. When it fails, the connection is closed and no call was
    /// ever built.
    pub async fn confirmed_connection(
        &self,
        confirm: impl AsyncFnOnce(ConnectionAsk<'_>) -> Result<()>,
    ) -> Result<OneConnection> {
        let connection = self.one_connection();
        confirm(ConnectionAsk(&connection)).await?;
        Ok(connection)
    }

    /// Calls that each go to a daemon `prove` accepted on the very connection that carries the call (#2543).
    /// Unlike [`one_connection`](Self::one_connection) they live on when a connection is lost: the call that
    /// met the loss fails, and the next one opens another connection and proves that one first. What `prove`
    /// fails with fails the call, and nothing of the call was sent. A call's limit covers its proof too. One
    /// call at a time; dropping them closes the connection.
    pub fn proven_connections(&self, prove: Prove) -> ConnectionCall {
        let (connect, caller) = (self.connect.clone(), self.caller.clone());
        let proven: Rc<RefCell<Option<Rc<OneConnection>>>> = Rc::default();
        Rc::new(move |method, params, within| {
            let (prove, proven, caller, method) = (prove.clone(), proven.clone(), caller.clone(), method.to_owned());
            let connect = connect.clone();
            Box::pin(async move {
                let until = Instant::now() + Duration::from_millis(within.timeout_ms.unwrap_or(caller.timeout_ms));
                // Taken while the call is under way: what ends the call early ends the connection with it.
                let held = proven.take();
                let known = held.is_some();
                let connection = held.unwrap_or_else(|| {
                    let pool = Pool::new(connect, true);
                    Rc::new(OneConnection { caller, pool })
                });
                let send = connection.until(until, within.signal);
                if !known {
                    prove(send.clone()).await?;
                }
                let answer = send(&method, params, CallOptions::default()).await;
                // An answer leaves the connection as it was. Anything else ends it, and what it proved.
                let answered = |error: &OrreryError| RemoteFault::of(error).is_some();
                if answer.as_ref().err().is_none_or(answered) {
                    proven.replace(Some(connection));
                }
                answer
            })
        })
    }

    /// Ends every pooled connection; the tunnel's streams close with them.
    pub fn close(&self) {
        self.pool.close();
    }
}

/// The calls made on one connection.
pub struct OneConnection {
    caller: Rc<Caller>,
    pool: Pool,
}

impl OneConnection {
    pub async fn call(&self, method: &str, params: Json) -> Result<Json> {
        self.call_with(method, params, CallOptions::default()).await
    }

    pub async fn call_with(&self, method: &str, params: Json, options: CallOptions) -> Result<Json> {
        self.caller.send(&self.pool, method, params, options).await
    }

    /// Calls on this connection that all end at `until`, and when `signal` aborts.
    fn until(self: &Rc<Self>, until: Instant, signal: Option<AbortSignal>) -> ConnectionCall {
        let connection = self.clone();
        Rc::new(move |method, params, _| {
            let (connection, method, signal) = (connection.clone(), method.to_owned(), signal.clone());
            Box::pin(async move {
                let left = until.saturating_duration_since(Instant::now()).as_millis();
                if left == 0 {
                    let late = OrreryError::plain("timed out");
                    return Err(OrreryError::foreign(RemoteUnreachable::new(method, late)));
                }
                let timeout_ms = Some(u64::try_from(left).unwrap_or(u64::MAX));
                connection
                    .call_with(&method, params, CallOptions { timeout_ms, signal })
                    .await
            })
        })
    }
}

/// Requests on a connection that carry no credential: a path, headers and no body.
#[derive(Clone, Copy)]
pub struct ConnectionAsk<'a>(&'a OneConnection);

impl ConnectionAsk<'_> {
    /// The status and the answer's JSON (`None` when it is not JSON), whatever the status.
    pub async fn ask<N: AsRef<str>>(
        &self,
        path: &str,
        headers: impl IntoIterator<Item = (N, String)>,
        options: CallOptions,
    ) -> Result<(u16, Option<Json>)> {
        self.0.caller.ask(&self.0.pool, path, headers, options).await
    }

    /// Asks the daemon to prove that it is `workspace_id` and holds `token`'s record, without sending the
    /// token (#2011).
    pub async fn link_proof(&self, token: &str, workspace_id: &str) -> Result<LinkProofOutcome> {
        let ask = |path, headers| async move {
            let (status, body) = self.ask(path, headers, CallOptions::default()).await?;
            Ok((status, body.unwrap_or_default()))
        };
        ask_link_proof(ask, token, workspace_id).await
    }
}

#[cfg(test)]
mod tests;
