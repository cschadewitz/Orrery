//! Local servers and certificates for this crate's tests.

use std::cell::RefCell;
use std::future::Future;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;

use bytes::Bytes;
use http::{HeaderMap, Method, Response, Uri};
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, LocalSet};
use tokio_rustls::TlsAcceptor;

use crate::http_client::crypto_provider;

/// Run a test as the daemon runs: one thread, with local tasks.
pub fn run<T>(test: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
    LocalSet::new().block_on(&runtime.expect("a runtime"), test)
}

pub struct TlsFixture {
    pub cert: String,
    pub key: String,
}

/// A certificate for `localhost` and 127.0.0.1 that only its own PEM vouches for.
pub fn self_signed_localhost() -> TlsFixture {
    let names = ["localhost".to_owned(), "127.0.0.1".to_owned()];
    let made = rcgen::generate_simple_self_signed(names).expect("a certificate");
    TlsFixture {
        cert: made.cert.pem(),
        key: made.signing_key.serialize_pem(),
    }
}

impl TlsFixture {
    pub fn server(&self, alpn: &[u8]) -> TlsAcceptor {
        let cert = CertificateDer::from_pem_slice(self.cert.as_bytes()).expect("a certificate");
        let key = PrivateKeyDer::from_pem_slice(self.key.as_bytes()).expect("a key");
        let mut config = ServerConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .and_then(|config| config.with_no_client_auth().with_single_cert(vec![cert], key))
            .expect("a server configuration");
        config.alpn_protocols = vec![alpn.to_vec()];
        TlsAcceptor::from(Arc::new(config))
    }
}

/// A request as a test server saw it, its body read to the end.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub body: String,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    pub fn json(&self) -> serde_json::Value {
        orrery_js::json::parse(&self.body).expect("a JSON body")
    }
}

pub type Body = UnsyncBoxBody<Bytes, std::io::Error>;

pub fn body(text: impl Into<Bytes>) -> Body {
    Full::new(text.into()).map_err(|never| match never {}).boxed_unsync()
}

/// An HTTP server on 127.0.0.1 that answers with `handler`. It stops when dropped.
pub struct TestServer {
    pub address: SocketAddr,
    pub seen: Rc<RefCell<Vec<Seen>>>,
    accept: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

impl TestServer {
    pub async fn start(tls: Option<TlsAcceptor>, handler: impl Fn(&Seen) -> Response<Body> + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a listener");
        let address = listener.local_addr().expect("an address");
        let seen = Rc::new(RefCell::new(Vec::new()));
        let handler = Rc::new(handler);
        let log = seen.clone();
        let accept = tokio::task::spawn_local(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let (tls, log, handler) = (tls.clone(), log.clone(), handler.clone());
                tokio::task::spawn_local(async move {
                    let service = service_fn(move |request: http::Request<hyper::body::Incoming>| {
                        let (log, handler) = (log.clone(), handler.clone());
                        async move {
                            let (head, body) = request.into_parts();
                            let body = body.collect().await?.to_bytes();
                            let one = Seen {
                                method: head.method,
                                uri: head.uri,
                                headers: head.headers,
                                body: String::from_utf8_lossy(&body).into_owned(),
                            };
                            let response = handler(&one);
                            log.borrow_mut().push(one);
                            Ok::<_, hyper::Error>(response)
                        }
                    });
                    // A client that goes away mid-answer is part of what the tests do.
                    let _ = match tls {
                        Some(tls) => {
                            let Ok(stream) = tls.accept(tcp).await else { return };
                            hyper::server::conn::http2::Builder::new(LocalExecutor)
                                .serve_connection(TokioIo::new(stream), service)
                                .await
                        }
                        None => {
                            hyper::server::conn::http1::Builder::new()
                                .serve_connection(TokioIo::new(tcp), service)
                                .await
                        }
                    };
                });
            }
        });
        TestServer { address, seen, accept }
    }

    pub fn take(&self) -> Vec<Seen> {
        self.seen.take()
    }
}

#[derive(Clone, Copy)]
struct LocalExecutor;

impl<F: Future<Output: 'static> + 'static> hyper::rt::Executor<F> for LocalExecutor {
    fn execute(&self, work: F) {
        tokio::task::spawn_local(work);
    }
}

