//! Connections, made and kept as undici does.

use std::error::Error;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::uri::Scheme;
use http::{HeaderMap, HeaderName, HeaderValue, Uri, header};
use http_body_util::Full;
use hyper_rustls::{HttpsConnector, MaybeHttpsStream};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::proxy::{SocksV5, Tunnel};
use hyper_util::client::legacy::connect::{CaptureConnection, HttpConnector};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsConnector;
use tower_service::Service;

use crate::ending::Connect;
use crate::proxies::{Proxies, Proxy};

pub type Connections = Client<Connect<Connector>, Full<Bytes>>;
type BoxError = Box<dyn Error + Send + Sync>;
/// To the host, or to the proxy and through it.
type Stream = MaybeHttpsStream<TokioIo<TcpStream>>;

/// How long an idle connection is kept.
const KEEP_ALIVE: Duration = Duration::from_secs(4);
/// How much sooner than the server says it is given up.
const KEEP_ALIVE_MARGIN: Duration = Duration::from_secs(2);
/// How long undici gives a connection to be made: the name, TCP and TLS.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long undici waits for an answer to begin, a proxy's among them.
pub const SILENCE: Duration = Duration::from_secs(300);
/// undici counts the bytes of the headers only (see `client.rs`), and hyper wants a number of them too.
const MAX_HEADERS: usize = 2_000;

/// A client of its own: no other request comes on its connections.
pub fn connections(
    proxies: Arc<Proxies>,
    roots: Arc<RootCertStore>,
    limit: Duration,
) -> Result<Connections, rustls::Error> {
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut tcp = HttpConnector::new();
    tcp.enforce_http(false);
    tcp.set_nodelay(true);
    let connector = Connector {
        tcp,
        tls: Arc::new(tls),
        proxies,
        limit,
    };
    Ok(Client::builder(TokioExecutor::new())
        .pool_idle_timeout(KEEP_ALIVE)
        .pool_timer(TokioTimer::new())
        .http1_max_headers(MAX_HEADERS)
        .build(Connect(connector)))
}

#[derive(Clone)]
pub struct Connector {
    tcp: HttpConnector,
    tls: Arc<ClientConfig>,
    proxies: Arc<Proxies>,
    limit: Duration,
}

impl Connector {
    async fn connect(mut self, to: Uri) -> Result<MaybeHttpsStream<Stream>, BoxError> {
        let stream = match self.proxies.of(&to).cloned() {
            None => Stream::Http(self.tcp.call(to.clone()).await?),
            Some(proxy) => self.through(proxy, to.clone()).await?,
        };
        if to.scheme() != Some(&Scheme::HTTPS) {
            return Ok(MaybeHttpsStream::Http(stream));
        }
        let host = to.host().unwrap_or_default().trim_matches(['[', ']']);
        let host = ServerName::try_from(host.to_owned())?;
        let stream = TlsConnector::from(self.tls).connect(host, TokioIo::new(stream)).await?;
        Ok(stream.into())
    }

    async fn through(&self, proxy: Proxy, to: Uri) -> Result<Stream, BoxError> {
        let connector = HttpsConnector::from((self.tcp.clone(), self.tls.clone()));
        match proxy {
            Proxy::Tunnel { at, authorization } => {
                let mut headers = HeaderMap::new();
                headers.extend(authorization.map(|value| (header::PROXY_AUTHORIZATION, value)));
                let kept = HeaderName::from_static("proxy-connection");
                headers.insert(kept, HeaderValue::from_static("keep-alive"));
                Ok(Tunnel::new(at, connector).with_headers(headers).call(to).await?)
            }
            Proxy::Socks { at, login } => {
                let mut socks = SocksV5::new(at, connector);
                if let Some((user, password)) = login {
                    socks = socks.with_auth(user, password);
                }
                Ok(socks.call(to).await?)
            }
            Proxy::Unusable => Err("the environment names a proxy that cannot be used".into()),
        }
    }
}

impl Service<Uri> for Connector {
    type Response = MaybeHttpsStream<Stream>;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.tcp.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, to: Uri) -> Self::Future {
        let limit = match self.proxies.of(&to) {
            None => self.limit,
            Some(_) => SILENCE,
        };
        let connecting = timeout(limit, self.clone().connect(to));
        Box::pin(async { connecting.await.map_err(|_| "Connect Timeout Error")? })
    }
}

/// A server may say for how long it keeps the connection. A request sent just as it closes would be lost.
pub fn keep_no_longer_than(said: &str, connection: CaptureConnection) {
    let Some((_, seconds)) = said.split_once("timeout=") else {
        return;
    };
    let digits = seconds.len() - seconds.trim_start_matches(|char: char| char.is_ascii_digit()).len();
    let Ok(seconds) = seconds[..digits].parse() else { return };
    let left = Duration::from_secs(seconds).saturating_sub(KEEP_ALIVE_MARGIN);
    let give_up = move || {
        if let Some(connection) = &*connection.connection_metadata() {
            connection.poison();
        }
    };
    if left.is_zero() {
        give_up();
    } else if left < KEEP_ALIVE {
        tokio::spawn(async move {
            sleep(left).await;
            give_up();
        });
    }
}
