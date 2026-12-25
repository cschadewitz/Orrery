//! What `node:http` and `node:https` do for the daemon: a listener, its connections, and one handler
//! that every request goes to.

mod wire;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use futures_util::FutureExt;
use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, Version, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use orrery_auth::IncomingRequest;
use orrery_base::node_error::{NodeError, code_of, message_of};
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, Result, finish};
use orrery_js::regexp;
use orrery_sys::os::interface_id;
use serde::Serialize;
use socket2::SockRef;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpSocket};
use tokio::task::JoinHandle;
use tokio::time::{Instant, Sleep, sleep_until};

use wire::Wire;

/// Node's `--max-http-header-size`: the target, the names and the values of a head.
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// How many headers Node takes: its `maxHeaderPairs`, 2000, counts a name and its value as two.
const MAX_HEADERS: usize = 1000;
/// The most that a head may have with what Node does not count: the method, and what stands between the
/// names and the values.
const MAX_HEAD_BYTES: usize = 24 * 1024;
/// Node's `server.requestTimeout`: how long a whole request may take to arrive.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
/// Node's `server.keepAliveTimeout`, as its answers announce it.
const KEEP_ALIVE: &str = "timeout=5";
/// Node's `backlog`: how many connections may wait to be accepted.
const BACKLOG: u32 = 511;
/// Node's `handshakeTimeout`.
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(120);

pub type HttpBody = Pin<Box<dyn Body<Data = Bytes, Error = Infallible>>>;

/// One request, as a handler gets it.
pub struct HttpRequest {
    pub head: IncomingRequest,
    pub body: RequestBody,
    /// Aborted when the caller ends the connection, or only its side of it, before it has its answer:
    /// `res.once("close", …)`.
    pub closed: AbortSignal,
    /// Present when the request asks for another protocol: Node's `upgrade` event.
    pub upgrade: Option<OnUpgrade>,
    /// What Node answers by itself, before any handler of requests, if nobody takes the upgrade. A
    /// request that asks for none never gets here with one.
    pub refused: Option<Response<HttpBody>>,
}

/// The body of a request, which has until a certain time to arrive.
pub struct RequestBody(Rc<RefCell<Unread>>);

/// What a handler has not read of a body. Once the request has its answer it is the connection's.
struct Unread {
    incoming: Option<Incoming>,
    overdue: Pin<Box<Sleep>>,
    reader: Option<Waker>,
}

impl RequestBody {
    fn new(incoming: Incoming, deadline: Instant) -> Self {
        RequestBody(Rc::new(RefCell::new(Unread {
            incoming: Some(incoming).filter(|incoming| !incoming.is_end_stream()),
            overdue: Box::pin(sleep_until(deadline)),
            reader: None,
        })))
    }

    /// The rest of it. Whoever still reads it finds its end.
    fn take_rest(&self) -> Option<RequestBody> {
        let mut unread = self.0.borrow_mut();
        let incoming = unread.incoming.take()?;
        if let Some(reader) = unread.reader.take() {
            reader.wake();
        }
        Some(RequestBody::new(incoming, unread.overdue.deadline()))
    }
}

impl Body for RequestBody {
    type Data = Bytes;
    type Error = BodyError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, BodyError>>> {
        let unread = &mut *self.0.borrow_mut();
        let Some(incoming) = &mut unread.incoming else {
            return Poll::Ready(None);
        };
        if let Poll::Ready(frame) = Pin::new(incoming).poll_frame(cx) {
            if frame.is_none() {
                unread.incoming = None;
            }
            return Poll::Ready(frame.map(|frame| frame.map_err(|_| BodyError::Aborted)));
        }
        if unread.overdue.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err(BodyError::TimedOut)));
        }
        unread.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// What a handler does with a request.
pub enum Reply {
    Answer(Response<HttpBody>),
    /// `socket.destroy()`: no answer, the connection ends.
    Destroy,
}

impl From<Response<HttpBody>> for Reply {
    fn from(response: Response<HttpBody>) -> Self {
        Reply::Answer(response)
    }
}

pub type HttpHandler = Rc<dyn Fn(HttpRequest) -> LocalBoxFuture<'static, Reply>>;

pub fn full_body(body: impl Into<Bytes>) -> HttpBody {
    Box::pin(Full::new(body.into()))
}

/// `sendJson(res, status, body, headers)`. What must be checked as it is written has been
/// (`published` in dispatch.rs).
pub fn send_json(status: u16, body: &impl Serialize, headers: &[(&'static str, String)]) -> Response<HttpBody> {
    let text = orrery_js::json::stringify(&orrery_js::json::to_value(body));
    let mut response = Response::new(full_body(text));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let kept = response.headers_mut();
    kept.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(value) {
            kept.insert(HeaderName::from_static(name), value);
        }
    }
    response
}

/// A status and nothing more.
fn bare(status: StatusCode) -> Response<HttpBody> {
    let mut response = Response::new(full_body(Bytes::new()));
    *response.status_mut() = status;
    response
}

/// What Node's server answers to what it cannot read: a status, and the end of the connection.
pub fn closing_with(status: StatusCode) -> Response<HttpBody> {
    let mut response = bare(status);
    close(&mut response);
    undated(response)
}

fn close(response: &mut Response<HttpBody>) {
    let close = HeaderValue::from_static("close");
    response.headers_mut().insert(header::CONNECTION, close);
}

/// Marks an answer that Node writes to the socket itself, not as a `ServerResponse`.
#[derive(Clone)]
struct Undated;

/// `response` without a `Date`.
pub fn undated(mut response: Response<HttpBody>) -> Response<HttpBody> {
    response.extensions_mut().insert(Undated);
    response
}

/// `Buffer.concat(chunks)` of a request, unless it has more than `limit` bytes, ends early or takes too
/// long.
pub async fn read_body(mut body: RequestBody, limit: usize) -> std::result::Result<Vec<u8>, BodyError> {
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(data) = frame?.into_data() else { continue };
        if read.len() + data.len() > limit {
            return Err(BodyError::TooLarge);
        }
        read.extend_from_slice(&data);
    }
    Ok(read)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyError {
    TooLarge,
    /// The caller went away, or sent something that is not a body.
    Aborted,
    TimedOut,
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BodyError::TooLarge => "body too large",
            BodyError::Aborted => "aborted",
            BodyError::TimedOut => "Request timeout",
        })
    }
}

impl std::error::Error for BodyError {}

// ---------------------------------------------------------------- listening

/// `error` of `server.listen`: `listen EADDRINUSE: address already in use 127.0.0.1:6722`.
pub fn listen_error(error: &io::Error, address: &str) -> orrery_base::OrreryError {
    let code = code_of(error);
    NodeError::with_message(code, "listen", format!("listen {code}: {} {address}", message_of(code))).into()
}

/// [`listen_error`] for a port of an address. Node leaves out a port that it was not asked for.
pub fn listen_error_at(error: &io::Error, address: impl fmt::Display, port: u16) -> orrery_base::OrreryError {
    match port {
        0 => listen_error(error, &address.to_string()),
        port => listen_error(error, &format!("{address}:{port}")),
    }
}

/// `server.listen(port, host)`.
pub async fn listen_tcp(host: &str, port: u16) -> Result<TcpListener> {
    // Node takes the first address of a name, and does not try the others. `[::1]` is not an address,
    // except to Windows.
    let address = tokio::net::lookup_host((host, port))
        .await
        .and_then(|mut found| found.next().ok_or_else(|| io::ErrorKind::NotFound.into()))
        .map_err(|_| {
            let message = format!("getaddrinfo ENOTFOUND {host}");
            NodeError::with_message("ENOTFOUND", "getaddrinfo", message)
        })?;
    listen_at(address).map_err(|error| listen_error_at(&error, address.ip(), port))
}

/// What libuv does with an address. `::` also takes the callers of IPv4, which not every system does by
/// itself.
fn listen_at(address: SocketAddr) -> io::Result<TcpListener> {
    let socket = match address {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => {
            let socket = TcpSocket::new_v6()?;
            SockRef::from(&socket).set_only_v6(false)?;
            socket
        }
    };
    // On Windows this would let two programs have the same port.
    #[cfg(not(windows))]
    socket.set_reuseaddr(true)?;
    socket.bind(address)?;
    socket.listen(BACKLOG)
}

/// A listener on a Unix socket, whose file goes when it closes, as Node's does.
#[cfg(unix)]
pub struct UnixSocket {
    listener: tokio::net::UnixListener,
    path: String,
}

#[cfg(unix)]
impl Drop for UnixSocket {
    fn drop(&mut self) {
        // While it still listens, so the file cannot be a newer listener's. It may be gone already.
        let _ = orrery_sys::fs::sync::unlink(&self.path);
    }
}

/// `server.listen(path)`.
#[cfg(unix)]
pub fn listen_unix(path: &str) -> Result<UnixSocket> {
    let listener = tokio::net::UnixListener::bind(path).map_err(|error| listen_error(&error, path))?;
    Ok(UnixSocket {
        listener,
        path: path.to_owned(),
    })
}

/// A connection's bytes, whatever carries them.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Where connections come from.
pub enum Acceptor {
    Tcp(TcpListener),
    Tls(TcpListener, Arc<rustls::ServerConfig>),
    #[cfg(unix)]
    Unix(UnixSocket),
}

/// `socket.remoteAddress`: a link-local peer's address names the interface it was reached on.
fn remote_address(peer: SocketAddr) -> String {
    match peer {
        SocketAddr::V6(peer) if peer.ip().is_unicast_link_local() && peer.scope_id() > 0 => {
            format!("{}%{}", peer.ip(), interface_id(peer.scope_id()))
        }
        _ => peer.ip().to_string(),
    }
}

impl Acceptor {
    /// `server.address().port`.
    pub fn port(&self) -> Option<u16> {
        match self {
            Acceptor::Tcp(listener) | Acceptor::Tls(listener, _) => listener.local_addr().ok().map(|a| a.port()),
            #[cfg(unix)]
            Acceptor::Unix(_) => None,
        }
    }

    /// The next connection, with its peer's address: `socket.remoteAddress`, none on a Unix socket.
    async fn accept(&self) -> io::Result<(Box<dyn Stream>, Option<String>)> {
        match self {
            Acceptor::Tcp(listener) | Acceptor::Tls(listener, _) => {
                let (stream, peer) = listener.accept().await?;
                // Node's `noDelay`. A socket that has already gone fails here, and again when it is read.
                let _ = stream.set_nodelay(true);
                Ok((Box::new(stream), Some(remote_address(peer))))
            }
            #[cfg(unix)]
            Acceptor::Unix(socket) => {
                let (stream, _) = socket.listener.accept().await?;
                Ok((Box::new(stream), None))
            }
        }
    }

    fn tls(&self) -> Option<Arc<rustls::ServerConfig>> {
        match self {
            Acceptor::Tls(_, config) => Some(config.clone()),
            _ => None,
        }
    }
}

/// Every open connection of one listener.
#[derive(Default)]
struct Connections {
    next: Cell<u64>,
    open: RefCell<HashMap<u64, JoinHandle<()>>>,
}

/// A listener that serves requests until it is closed.
pub struct HttpServer {
    accepting: RefCell<Option<JoinHandle<()>>>,
    connections: Rc<Connections>,
}

impl HttpServer {
    pub fn serve(acceptor: Acceptor, handler: HttpHandler) -> HttpServer {
        let connections = Rc::<Connections>::default();
        let accepting = orrery_base::spawn(accept_loop(acceptor, handler, connections.clone()));
        HttpServer {
            accepting: RefCell::new(Some(accepting)),
            connections,
        }
    }

    pub fn listening(&self) -> bool {
        self.accepting.borrow().is_some()
    }

    /// `server.close()` with `server.closeAllConnections()`: the port is free and every connection has
    /// ended once this returns. A handler that is still at work goes on, with nobody to answer.
    pub async fn close(&self) {
        for task in self.stop() {
            // It ends as cancelled, unless it had ended before.
            let _ = task.await;
        }
    }

    /// End the listener and every connection in this turn, and give what is left of them to wait for.
    fn stop(&self) -> Vec<JoinHandle<()>> {
        let accepting = self.accepting.borrow_mut().take();
        let connections = self.connections.open.take();
        let tasks: Vec<_> = accepting.into_iter().chain(connections.into_values()).collect();
        for task in &tasks {
            task.abort();
        }
        tasks
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A descriptor to give up when a connection comes and there is no other left: libuv's `emfile_fd`.
fn spare_descriptor() -> Option<std::fs::File> {
    std::fs::File::open("/").ok()
}

/// With one descriptor to spare, end every connection that waits, as libuv does. A caller learns at once
/// that nobody has read its request, and need not wonder later whether it was done after all.
fn turn_away(acceptor: &Acceptor) {
    while let Some(Ok(_)) = acceptor.accept().now_or_never() {}
}

async fn accept_loop(acceptor: Acceptor, handler: HttpHandler, connections: Rc<Connections>) {
    let mut spare = spare_descriptor();
    loop {
        let (stream, peer) = match acceptor.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                let none_left = matches!(code_of(&error), "EMFILE" | "ENFILE");
                if none_left && spare.take().is_some() {
                    turn_away(&acceptor);
                }
                if spare.is_none() {
                    spare = spare_descriptor();
                }
                // Another connection failed before it was accepted, or not even one could be ended.
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
        };
        let id = connections.next.get();
        connections.next.set(id + 1);
        let served = serve_connection(stream, acceptor.tls(), peer, handler.clone());
        let entry = Entry(connections.clone(), id);
        let task = orrery_base::spawn(async move {
            let _entry = entry;
            served.await;
        });
        connections.open.borrow_mut().insert(id, task);
    }
}

/// Takes a connection off the list when its task ends, also when a handler's panic ends it.
struct Entry(Rc<Connections>, u64);

impl Drop for Entry {
    fn drop(&mut self) {
        self.0.open.borrow_mut().remove(&self.1);
    }
}

async fn serve_connection(
    stream: Box<dyn Stream>,
    tls: Option<Arc<rustls::ServerConfig>>,
    peer: Option<String>,
    handler: HttpHandler,
) {
    let stream: Box<dyn Stream> = match tls {
        None => stream,
        Some(config) => {
            let handshake = tokio_rustls::TlsAcceptor::from(config).accept(stream);
            match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, handshake).await {
                Ok(Ok(stream)) => Box::new(stream),
                // A peer that does not speak TLS, or not this version of it.
                Ok(Err(_)) | Err(_) => return,
            }
        }
    };
    let wire = Wire::new(stream);
    let service = {
        let wire = wire.clone();
        service_fn(move |request| answer(request, peer.clone(), handler.clone(), wire.clone()))
    };
    let served = http1::Builder::new()
        // The wire has the time limit, and watches for the caller's end.
        .header_read_timeout(None)
        .half_close(true)
        // `complete` writes it, where Node does.
        .auto_date_header(false)
        .max_buf_size(MAX_HEAD_BYTES)
        .max_headers(MAX_HEADERS)
        .serve_connection(TokioIo::new(wire), service)
        .with_upgrades();
    // The caller went away, sent something that is not HTTP, or a handler destroyed the connection.
    let _ = served.await;
}

/// The error that makes hyper end a connection without an answer.
#[derive(Debug)]
struct Destroyed;

impl fmt::Display for Destroyed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the connection was destroyed")
    }
}

impl std::error::Error for Destroyed {}

/// Aborts when it is dropped: hyper drops a request's future when the connection ends.
struct AbortOnDrop(AbortController);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort_default();
    }
}

fn answer(
    mut request: Request<Incoming>,
    peer: Option<String>,
    handler: HttpHandler,
    wire: Wire,
) -> impl Future<Output = std::result::Result<Response<HttpBody>, Destroyed>> {
    // In this turn, before hyper reads on.
    let sent = wire.take_head();
    let asks_to_upgrade =
        request.headers().contains_key(header::UPGRADE) && connection_says(request.headers(), "upgrade");
    let upgrade = asks_to_upgrade.then(|| hyper::upgrade::on(&mut request));
    async move {
        let Some(sent) = sent else { return Err(Destroyed) };
        if let Some(status) = sent.refused {
            return Ok(closing_with(status));
        }
        let (head, body) = request.into_parts();
        // Node keeps no connection of HTTP/1.0, whatever its client asks: it writes the head of an answer
        // before it knows how long the body is. (It knows for the dashboard's files, and may keep that.)
        let stays = sent.is_http_11 && !connection_says(&head.headers, "close");
        let version = head.version;
        let headers = head
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), latin1(value.as_bytes())));
        let request = IncomingRequest::new(head.method.as_str(), sent.target, headers, peer);
        let refused = sent.is_http_11.then_some(&request).and_then(refused_by_node);
        let gone = AbortOnDrop(AbortController::new());
        let body = RequestBody::new(body, sent.begun + REQUEST_TIMEOUT);
        let unread = RequestBody(body.0.clone());
        let reply = match refused {
            Some(refused) if upgrade.is_none() => refused.into(),
            refused => {
                let request = HttpRequest {
                    head: request,
                    body,
                    closed: gone.0.signal(),
                    upgrade,
                    refused,
                };
                // Its own task: the caller may go away, and what it asked for is still done.
                while_watched(finish(handler(request)), &wire, &gone.0).await?
            }
        };
        let response = match reply {
            Reply::Answer(response) => complete(response, stays, version),
            Reply::Destroy => return Err(Destroyed),
        };
        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            wire.upgraded();
            return Ok(response);
        }
        // `req._dump()`: the next request comes behind the rest of this one. On a connection that ends,
        // hyper must not wait for that rest.
        let rest = unread.take_rest();
        if let Some(mut rest) = rest.filter(|_| !connection_says(response.headers(), "close")) {
            orrery_base::spawn(async move { while let Some(Ok(_)) = rest.frame().await {} });
        }
        Ok(response.map(|body| while_read(body, wire)))
    }
}

/// Node's `requireHostHeader` and `checkExpectation`, for a request of HTTP/1.1.
fn refused_by_node(head: &IncomingRequest) -> Option<Response<HttpBody>> {
    if head.header("host").is_none() {
        let mut refused = bare(StatusCode::BAD_REQUEST);
        close(&mut refused);
        return Some(refused);
    }
    let expected = head.header("expect")?;
    let continues = regexp!(r"(?:^|\W)100-continue(?:$|\W)", "i").test(expected);
    (!continues).then(|| bare(StatusCode::EXPECTATION_FAILED))
}

/// `response` with what Node adds to each: when it was written, and whether the connection `stays`.
/// `version` is what hyper takes the request's for.
fn complete(mut response: Response<HttpBody>, stays: bool, version: Version) -> Response<HttpBody> {
    // hyper adds `keep-alive` to an answer of HTTP/1.1 to a client of HTTP/1.0 that asks for it.
    *response.version_mut() = version;
    let dated = response.extensions_mut().remove::<Undated>().is_none();
    if dated && let Ok(date) = HeaderValue::from_str(&utc_date(orrery_js::date::now())) {
        response.headers_mut().insert(header::DATE, date);
    }
    if response.status() == StatusCode::SWITCHING_PROTOCOLS {
        return response;
    }
    if !stays {
        close(&mut response);
    } else if !response.headers().contains_key(header::CONNECTION) {
        let headers = response.headers_mut();
        headers.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        headers.insert(
            HeaderName::from_static("keep-alive"),
            HeaderValue::from_static(KEEP_ALIVE),
        );
    }
    response
}

/// `new Date(time).toUTCString()`: `Fri, 25 Dec 2026 10:00:00 GMT`.
fn utc_date(time: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let day = time.div_euclid(86_400_000).rem_euclid(7);
    let weekday = usize::try_from(day).ok().and_then(|day| WEEKDAYS.get(day));
    let iso = orrery_js::date::to_iso_string(time);
    let part = |from, to| iso.get(from..to).unwrap_or_default();
    let month = part(5, 7).parse::<usize>().ok().and_then(|month| month.checked_sub(1));
    let month = month.and_then(|month| MONTHS.get(month));
    let (weekday, month) = (weekday.unwrap_or(&""), month.unwrap_or(&""));
    format!("{weekday}, {} {month} {} {} GMT", part(8, 10), part(0, 4), part(11, 19))
}

/// Wait for a handler's reply, and tell the handler if the caller goes away meanwhile. A caller that
/// has only said that it sends nothing more looks the same as one that has gone, so it is still answered.
async fn while_watched(
    reply: impl Future<Output = Reply>,
    wire: &Wire,
    gone: &AbortController,
) -> std::result::Result<Reply, Destroyed> {
    let mut reply = std::pin::pin!(reply);
    let mut watching = true;
    std::future::poll_fn(move |cx| {
        if let Poll::Ready(reply) = reply.as_mut().poll(cx) {
            return Poll::Ready(Ok(reply));
        }
        if watching && let Poll::Ready(end) = wire.poll_gone(cx) {
            watching = false;
            gone.abort_default();
            if end.is_err() {
                return Poll::Ready(Err(Destroyed));
            }
        }
        Poll::Pending
    })
    .await
}

/// `body`, and if it is one that is still being written, only for as long as the caller is there: it is
/// dropped when the caller has gone.
fn while_read(body: HttpBody, wire: Wire) -> HttpBody {
    match body.size_hint().exact() {
        Some(_) => body,
        None => Box::pin(Streamed { body, wire }),
    }
}

struct Streamed {
    body: HttpBody,
    wire: Wire,
}

impl Body for Streamed {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, Infallible>>> {
        if let Poll::Ready(frame) = self.body.as_mut().poll_frame(cx) {
            return Poll::Ready(frame);
        }
        self.wire.poll_gone(cx).map(|_| None)
    }
}

/// Whether a `Connection` header has `option` among its own.
fn connection_says(headers: &HeaderMap, option: &str) -> bool {
    let mut values = headers.get_all(header::CONNECTION).iter();
    values.any(|value| says(value.as_bytes(), option))
}

fn says(connection: &[u8], option: &str) -> bool {
    let mut options = connection.split(|&byte| byte == b',');
    options.any(|said| said.trim_ascii().eq_ignore_ascii_case(option.as_bytes()))
}

/// Header bytes as Node reads them.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

#[cfg(test)]
pub(crate) mod tests;
