//! An HTTP/2 connection for APNs: what the push adapter uses of Node's `http2.connect`. HTTP/1.1
//! requests go through `orrery-fetch`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, Uri, Version};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::client::conn::http2;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use orrery_base::{OrreryError, Result};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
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
    /// Node's own, and any `NODE_EXTRA_CA_CERTS` names, read once.
    pub fn default_roots() -> Self {
        Trust(orrery_fetch::trusted_roots())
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

    fn client(&self) -> Result<Arc<ClientConfig>> {
        let mut config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(OrreryError::foreign)?
            .with_root_certificates(self.0.clone())
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec()];
        Ok(Arc::new(config))
    }
}

/// Node's `autoSelectFamilyAttemptTimeout`.
const ATTEMPT: Duration = Duration::from_millis(250);

/// The order Node tries the addresses of a name in: as the resolver gave them, the families in turn.
fn in_turn(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first = addresses.first().map(SocketAddr::is_ipv6);
    let (own, other): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| Some(address.is_ipv6()) == first);
    let turns = own.len().max(other.len());
    (0..turns)
        .flat_map(|turn| [own.get(turn), other.get(turn)])
        .flatten()
        .copied()
        .collect()
}

/// Node's `autoSelectFamily`: an address that does not answer soon is left for the next one, so one
/// network without a route does not cost the whole request. The last has all the time there is.
async fn first_to_answer<T, W>(addresses: Vec<SocketAddr>, connect: impl Fn(SocketAddr) -> W) -> std::io::Result<T>
where
    W: Future<Output = std::io::Result<T>>,
{
    let mut failed = std::io::Error::new(std::io::ErrorKind::NotFound, "the name has no address");
    let mut left = in_turn(addresses).into_iter().peekable();
    while let Some(address) = left.next() {
        let attempt = connect(address);
        let answer = if left.peek().is_none() {
            attempt.await
        } else {
            timeout(ATTEMPT, attempt).await.unwrap_or_else(|late| Err(late.into()))
        };
        match answer {
            Ok(connected) => return Ok(connected),
            Err(error) => failed = error,
        }
    }
    Err(failed)
}

async fn connect(url: &Url, trust: &Trust) -> Result<TokioIo<TlsStream<TcpStream>>> {
    let missing = || OrreryError::plain("Invalid URL");
    let host = url.host_str().ok_or_else(missing)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port_or_known_default().ok_or_else(missing)?;
    let addresses = lookup_host((host, port)).await.map_err(OrreryError::foreign)?.collect();
    let tcp = first_to_answer(addresses, TcpStream::connect)
        .await
        .map_err(OrreryError::foreign)?;
    tcp.set_nodelay(true).map_err(OrreryError::foreign)?;
    let name = ServerName::try_from(host.to_owned()).map_err(OrreryError::foreign)?;
    let tls = TlsConnector::from(trust.client()?)
        .connect(name, tcp)
        .await
        .map_err(OrreryError::foreign)?;
    if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
        return Err(OrreryError::plain("the server does not speak HTTP/2"));
    }
    Ok(TokioIo::new(tls))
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
        let io = connect(&origin, trust).await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::io::{Error, ErrorKind};

    fn addresses(all: &[&str]) -> Vec<SocketAddr> {
        all.iter().map(|address| address.parse().unwrap()).collect()
    }

    #[test]
    fn tries_the_families_in_turn_beginning_with_the_resolvers_first() {
        let given = addresses(&["[::1]:1", "[::2]:1", "[::3]:1", "1.1.1.1:1", "2.2.2.2:1"]);
        let order = addresses(&["[::1]:1", "1.1.1.1:1", "[::2]:1", "2.2.2.2:1", "[::3]:1"]);
        assert_eq!(in_turn(given), order);
        assert_eq!(in_turn(vec![]), vec![]);
    }

    #[tokio::test(start_paused = true)]
    async fn leaves_an_address_that_does_not_answer_for_the_next() {
        let begun = tokio::time::Instant::now();
        let tried = RefCell::new(vec![]);
        let connected = first_to_answer(addresses(&["[::1]:1", "1.1.1.1:1", "2.2.2.2:1"]), |address| {
            tried.borrow_mut().push(address);
            async move {
                match address.to_string().as_str() {
                    "[::1]:1" => std::future::pending().await,
                    "1.1.1.1:1" => Err(Error::from(ErrorKind::ConnectionRefused)),
                    // The last is not cut off.
                    _ => {
                        tokio::time::sleep(ATTEMPT * 4).await;
                        Ok(address)
                    }
                }
            }
        });
        assert_eq!(connected.await.unwrap().to_string(), "2.2.2.2:1");
        assert_eq!(tried.into_inner().len(), 3);
        assert_eq!(begun.elapsed(), ATTEMPT * 5);
    }

    #[tokio::test(start_paused = true)]
    async fn fails_as_the_last_address_did() {
        let refused = first_to_answer(addresses(&["1.1.1.1:1", "2.2.2.2:1"]), |address| async move {
            if address.ip().to_string() == "1.1.1.1" {
                return std::future::pending().await;
            }
            Err::<(), _>(Error::from(ErrorKind::ConnectionRefused))
        });
        assert_eq!(refused.await.unwrap_err().kind(), ErrorKind::ConnectionRefused);
        let nowhere = first_to_answer(vec![], |_| async { Ok(()) });
        assert_eq!(nowhere.await.unwrap_err().kind(), ErrorKind::NotFound);
    }
}
