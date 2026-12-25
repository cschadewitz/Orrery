//! One HTTPS request at a time, for the push adapters: what they use of Node's `fetch` and
//! `http2.connect`. A redirect is handed back like any other answer; nothing is followed.

use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use http::header::{ACCEPT, HOST, HeaderValue, USER_AGENT};
use http::{Request, Response, Uri, Version};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use orrery_base::{OrreryError, Result};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

/// The cryptography every TLS connection of this crate uses.
#[allow(
    deprecated,
    reason = "ring has no post-quantum key exchange; the peers here do not ask for it"
)]
pub(crate) fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The certificate authorities a connection trusts.
#[derive(Clone)]
pub struct Trust(Arc<RootCertStore>);

impl Trust {
    /// The machine's own, and any `NODE_EXTRA_CA_CERTS` names, read once.
    pub fn system() -> Self {
        static SYSTEM: OnceLock<Trust> = OnceLock::new();
        SYSTEM
            .get_or_init(|| {
                let mut roots = RootCertStore::empty();
                // A store that cannot be read leaves no roots: every connection is then refused.
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                if let Some(file) = std::env::var_os("NODE_EXTRA_CA_CERTS")
                    && let Ok(certs) = CertificateDer::pem_file_iter(file)
                {
                    roots.add_parsable_certificates(certs.flatten());
                }
                Trust(Arc::new(roots))
            })
            .clone()
    }

    /// Only the certificates in this PEM text, as Node's `ca` option.
    pub fn only(pem: &str) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            roots
                .add(cert.map_err(OrreryError::foreign)?)
                .map_err(OrreryError::foreign)?;
        }
        Ok(Trust(Arc::new(roots)))
    }

    fn client(&self, alpn: &[&[u8]]) -> Result<Arc<ClientConfig>> {
        let mut config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(OrreryError::foreign)?
            .with_root_certificates(self.0.clone())
            .with_no_client_auth();
        config.alpn_protocols = alpn.iter().map(|name| name.to_vec()).collect();
        Ok(Arc::new(config))
    }
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

async fn connect(url: &Url, trust: &Trust, alpn: &[&[u8]]) -> Result<TokioIo<Box<dyn Stream>>> {
    let missing = || OrreryError::plain("Invalid URL");
    let host = url.host_str().ok_or_else(missing)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port_or_known_default().ok_or_else(missing)?;
    let tcp = TcpStream::connect((host, port)).await.map_err(OrreryError::foreign)?;
    tcp.set_nodelay(true).map_err(OrreryError::foreign)?;
    if url.scheme() != "https" {
        return Ok(TokioIo::new(Box::new(tcp)));
    }
    let name = ServerName::try_from(host.to_owned()).map_err(OrreryError::foreign)?;
    let tls = TlsConnector::from(trust.client(alpn)?)
        .connect(name, tcp)
        .await
        .map_err(OrreryError::foreign)?;
    if alpn.contains(&&b"h2"[..]) && tls.get_ref().1.alpn_protocol() != Some(b"h2") {
        return Err(OrreryError::plain("the server does not speak HTTP/2"));
    }
    Ok(TokioIo::new(Box::new(tls)))
}

/// Send `request` to `url` over a connection of its own. Dropping the response's body ends it.
pub async fn fetch(url: &Url, request: Request<Full<Bytes>>, trust: &Trust) -> Result<Response<Incoming>> {
    let io = connect(url, trust, &[b"http/1.1"]).await?;
    let (mut sender, connection) = http1::handshake(io).await.map_err(OrreryError::foreign)?;
    tokio::spawn(connection);
    let (mut head, body) = request.into_parts();
    let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
    head.uri = target.parse::<Uri>().map_err(OrreryError::foreign)?;
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let host = HeaderValue::from_str(host).map_err(OrreryError::foreign)?;
    head.headers.insert(HOST, host);
    head.headers.entry(ACCEPT).or_insert(HeaderValue::from_static("*/*"));
    head.headers
        .entry(USER_AGENT)
        .or_insert(HeaderValue::from_static("node"));
    sender
        .send_request(Request::from_parts(head, body))
        .await
        .map_err(OrreryError::foreign)
}

/// A shared HTTP/2 connection to `origin`.
#[derive(Clone)]
pub struct Http2Session {
    sender: http2::SendRequest<Full<Bytes>>,
    origin: Url,
}

impl Http2Session {
    pub async fn connect(origin: &str, trust: &Trust) -> Result<Self> {
        let origin = Url::parse(origin).map_err(|_| OrreryError::plain("Invalid URL"))?;
        let io = connect(&origin, trust, &[b"h2"]).await?;
        let (sender, connection) = http2::Builder::new(TokioExecutor::new())
            .timer(TokioTimer::new())
            .handshake(io)
            .await
            .map_err(OrreryError::foreign)?;
        tokio::spawn(connection);
        Ok(Http2Session { sender, origin })
    }

    /// Whether the connection can still take a request.
    pub fn is_open(&self) -> bool {
        !self.sender.is_closed()
    }

    /// Send `request`, whose URI is a path.
    pub async fn send(&self, request: Request<Full<Bytes>>) -> Result<Response<Incoming>> {
        let (mut head, body) = request.into_parts();
        let path = head.uri.path_and_query().map_or("/", |path| path.as_str());
        head.uri = Uri::builder()
            .scheme(self.origin.scheme())
            .authority(&self.origin[url::Position::BeforeHost..url::Position::AfterPort])
            .path_and_query(path)
            .build()
            .map_err(OrreryError::foreign)?;
        head.version = Version::HTTP_2;
        let mut sender = self.sender.clone();
        sender.ready().await.map_err(OrreryError::foreign)?;
        sender
            .send_request(Request::from_parts(head, body))
            .await
            .map_err(OrreryError::foreign)
    }
}
