//! What `node:http` and `node:https` do for the daemon: a listener, its connections, and one handler
//! that every request goes to.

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
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::{TokioIo, TokioTimer};
use orrery_auth::IncomingRequest;
use orrery_base::node_error::{NodeError, code_of, message_of};
use orrery_base::{AbortController, AbortSignal, LocalBoxFuture, Result, finish};
use orrery_sys::os::interface_id;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Node's `--max-http-header-size`.
const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Node's `server.maxHeadersCount`.
const MAX_HEADERS: usize = 2000;
/// Node's `server.headersTimeout`. It also ends an idle connection, which Node does sooner, but tells
/// its client so with a header that this server does not send.
const HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
/// Node's `handshakeTimeout`.
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(120);

pub type HttpBody = Pin<Box<dyn Body<Data = Bytes, Error = Infallible>>>;

/// One request, as a handler gets it.
pub struct HttpRequest {
    pub head: IncomingRequest,
    pub body: Incoming,
    /// Aborted when the caller goes away before it has its answer: `res.once("close", …)`.
    pub closed: AbortSignal,
    /// Present when the request asks for another protocol: Node's `upgrade` event.
    pub upgrade: Option<OnUpgrade>,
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

/// `Buffer.concat(chunks)` of a request, unless it has more than `limit` bytes or ends early.
pub async fn read_body(mut body: Incoming, limit: usize) -> std::result::Result<Vec<u8>, BodyError> {
    let mut read = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| BodyError::Aborted)?;
        let Ok(data) = frame.into_data() else { continue };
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
    Aborted,
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BodyError::TooLarge => "body too large",
            BodyError::Aborted => "aborted",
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

/// `server.listen(port, host)`.
pub async fn listen_tcp(host: &str, port: u16) -> Result<TcpListener> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let described = if bare.contains(':') {
        format!("{bare}:{port}")
    } else {
        format!("{host}:{port}")
    };
    // Node takes the first address of a name, and does not try the others.
    let address = tokio::net::lookup_host((bare, port))
        .await
        .and_then(|mut found| found.next().ok_or_else(|| io::ErrorKind::NotFound.into()))
        .map_err(|_| {
            let message = format!("getaddrinfo ENOTFOUND {host}");
            NodeError::with_message("ENOTFOUND", "getaddrinfo", message)
        })?;
    TcpListener::bind(address)
        .await
        .map_err(|error| listen_error(&error, &described))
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
        let accepting = self.accepting.borrow_mut().take();
        let connections = self.connections.open.take();
        let tasks: Vec<_> = accepting.into_iter().chain(connections.into_values()).collect();
        // All of them now, before one is waited for: nothing is accepted or read from here on.
        tasks.iter().for_each(JoinHandle::abort);
        for task in tasks {
            // It ends as cancelled, unless it had ended before.
            let _ = task.await;
        }
    }
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        let accepting = self.accepting.borrow_mut().take();
        for task in accepting.iter().chain(self.connections.open.borrow().values()) {
            task.abort();
        }
    }
}

async fn accept_loop(acceptor: Acceptor, handler: HttpHandler, connections: Rc<Connections>) {
    loop {
        let (stream, peer) = match acceptor.accept().await {
            Ok(accepted) => accepted,
            // The connection failed before it was accepted, or this process has no file handle left.
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            }
        };
        let id = connections.next.get();
        connections.next.set(id + 1);
        let served = serve_connection(stream, acceptor.tls(), peer, handler.clone());
        let task = orrery_base::spawn({
            let connections = connections.clone();
            async move {
                served.await;
                connections.open.borrow_mut().remove(&id);
            }
        });
        connections.open.borrow_mut().insert(id, task);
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
    let service = service_fn(move |request| answer(request, peer.clone(), handler.clone()));
    let served = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADERS_TIMEOUT)
        .max_buf_size(MAX_HEADER_BYTES)
        .max_headers(MAX_HEADERS)
        .serve_connection(TokioIo::new(stream), service)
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

/// Aborts when it is dropped: hyper drops a request's future once its caller has gone.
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
) -> impl Future<Output = std::result::Result<Response<HttpBody>, Destroyed>> {
    let gone = AbortOnDrop(AbortController::new());
    let closed = gone.0.signal();
    let bad_request = request.version() == http::Version::HTTP_11 && !request.headers().contains_key(header::HOST);
    let upgrade = asks_to_upgrade(&request).then(|| hyper::upgrade::on(&mut request));
    async move {
        if bad_request {
            // Node's `requireHostHeader`.
            let mut response = Response::new(full_body(Bytes::new()));
            *response.status_mut() = StatusCode::BAD_REQUEST;
            response
                .headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            return Ok(response);
        }
        let (head, body) = request.into_parts();
        let headers = head
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), latin1(value.as_bytes())));
        let request = HttpRequest {
            head: IncomingRequest::new(head.method.as_str(), head.uri.to_string(), headers, peer),
            body,
            closed,
            upgrade,
        };
        // Its own task: the caller may go away, and what it asked for is still done.
        let reply = finish(handler(request)).await;
        drop(gone);
        match reply {
            Reply::Answer(response) => Ok(response),
            Reply::Destroy => Err(Destroyed),
        }
    }
}

/// Node's `req.upgrade`: both headers say so.
fn asks_to_upgrade(request: &Request<Incoming>) -> bool {
    let connection = request.headers().get_all(header::CONNECTION);
    request.headers().contains_key(header::UPGRADE)
        && connection.iter().any(|value| {
            latin1(value.as_bytes())
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        })
}

/// Header bytes as Node reads them.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv6Addr, SocketAddrV6};

    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_link_local_peer_names_the_interface_it_was_reached_on() {
        let from = |address: &str, scope_id| {
            let address: Ipv6Addr = address.parse().unwrap();
            remote_address(SocketAddrV6::new(address, 50_000, 0, scope_id).into())
        };
        assert_eq!(from("fe80::1c2b", 1), format!("fe80::1c2b%{}", interface_id(1)));
        assert_eq!(from("fe80::1c2b", 0), "fe80::1c2b");
        assert_eq!(from("fd00:1::20", 1), "fd00:1::20");
        assert_eq!(remote_address(([192, 168, 1, 33], 50_000).into()), "192.168.1.33");
    }
}
