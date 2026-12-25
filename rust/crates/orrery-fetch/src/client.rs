use crate::{Body, BodySource, Fetch, FetchError, Headers, Redirect, Request, Response};
use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use orrery_base::{AbortSignal, Result};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::OnceCell;
use tokio::time::timeout;
use url::Url;

type Connections = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// How long Node keeps an idle connection, unless the server says otherwise.
const KEEP_ALIVE: Duration = Duration::from_secs(4);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long Node waits for an answer to begin, and then for each next part of its body: undici's
/// `headersTimeout` and `bodyTimeout`, which its `fetch` leaves as they are.
const SILENCE: Duration = Duration::from_secs(300);
const MAX_REDIRECTS: usize = 20;

/// `fetch` over HTTP/1.1, which is all Node's own speaks by default.
///
/// It asks for no compression, where Node's asks for some: every body then arrives as the server
/// wrote it.
#[derive(Default)]
pub struct HttpFetch {
    connections: OnceCell<Connections>,
}

impl HttpFetch {
    pub fn new() -> Self {
        Self::default()
    }

    async fn connections(&self) -> Result<&Connections> {
        self.connections
            .get_or_try_init(|| async {
                let roots = tokio::task::spawn_blocking(system_roots)
                    .await
                    .map_err(FetchError::failed)?;
                #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let tls = rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .map_err(FetchError::failed)?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let mut tcp = HttpConnector::new();
                tcp.enforce_http(false);
                tcp.set_nodelay(true);
                tcp.set_connect_timeout(Some(CONNECT_TIMEOUT));
                let connector = HttpsConnectorBuilder::new()
                    .with_tls_config(tls)
                    .https_or_http()
                    .enable_http1()
                    .wrap_connector(tcp);
                Ok(Client::builder(TokioExecutor::new())
                    .pool_idle_timeout(KEEP_ALIVE)
                    .pool_timer(TokioTimer::new())
                    .build(connector))
            })
            .await
    }

    async fn send(
        &self,
        url: &Url,
        method: &Method,
        headers: &Headers,
        body: Option<&Bytes>,
        signal: &AbortSignal,
    ) -> Result<Response> {
        let mut request = http::Request::new(Full::new(body.cloned().unwrap_or_default()));
        *request.method_mut() = method.clone();
        *request.uri_mut() = target(url)?;
        for (name, value) in headers.iter() {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(FetchError::failed)?;
            // A header value is a byte string: each character is one byte.
            let value: Option<Vec<u8>> = value.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect();
            let value = value.ok_or_else(|| FetchError::new("a header value is not a byte string"))?;
            let value = HeaderValue::from_bytes(&value).map_err(FetchError::failed)?;
            request.headers_mut().append(name, value);
        }
        for (name, value) in DEFAULTS {
            if !request.headers().contains_key(&name) {
                request.headers_mut().insert(name, HeaderValue::from_static(value));
            }
        }
        let connections = self.connections().await?;
        let answer = signal
            .race(timeout(SILENCE, connections.request(request)))
            .await
            .map_err(|reason| reason.to_error())?
            .map_err(|_| FetchError::failed("Headers Timeout Error"))?
            .map_err(FetchError::failed)?;
        let (head, body) = answer.into_parts();
        let headers = head
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str(),
                    value.as_bytes().iter().copied().map(char::from).collect::<String>(),
                )
            })
            .collect();
        Ok(Response {
            status: head.status.as_u16(),
            headers,
            url: Some(url.clone()),
            body: Body::stream(Received {
                body,
                signal: signal.clone(),
            }),
        })
    }
}

/// What Node's `fetch` sends when the caller says nothing.
const DEFAULTS: [(HeaderName, &str); 4] = [
    (http::header::ACCEPT, "*/*"),
    (http::header::ACCEPT_LANGUAGE, "*"),
    (http::header::ACCEPT_ENCODING, "identity"),
    (http::header::USER_AGENT, "node"),
];

fn target(url: &Url) -> Result<Uri> {
    let mut url = url.clone();
    url.set_fragment(None);
    Ok(Uri::try_from(url.as_str()).map_err(FetchError::failed)?)
}

/// The system's certificate authorities, and those of `NODE_EXTRA_CA_CERTS`. The first call reads them from
/// disk.
pub fn system_roots() -> Arc<rustls::RootCertStore> {
    static ROOTS: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();
    let read = || {
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        if let Some(path) = std::env::var_os("NODE_EXTRA_CA_CERTS")
            && let Ok(certificates) = CertificateDer::pem_file_iter(path)
        {
            roots.add_parsable_certificates(certificates.flatten());
        }
        Arc::new(roots)
    };
    ROOTS.get_or_init(read).clone()
}

struct Received {
    body: Incoming,
    signal: AbortSignal,
}

#[async_trait(?Send)]
impl BodySource for Received {
    async fn read(&mut self) -> Result<Option<Bytes>> {
        loop {
            let frame = self
                .signal
                .race(timeout(SILENCE, self.body.frame()))
                .await
                .map_err(|reason| reason.to_error())?
                .map_err(|_| FetchError::terminated("Body Timeout Error"))?;
            match frame {
                None => return Ok(None),
                Some(Err(error)) => return Err(FetchError::terminated(error).into()),
                // Trailers are not part of the body.
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data));
                    }
                }
            }
        }
    }
}

#[async_trait(?Send)]
impl Fetch for HttpFetch {
    async fn fetch(&self, request: Request) -> Result<Response> {
        let Request {
            mut url,
            method,
            mut headers,
            mut body,
            redirect,
            signal,
        } = request;
        signal.check()?;
        // Node's message goes on with the URL. That would tell the password to every log.
        if !url.username().is_empty() || url.password().is_some() {
            return Err(FetchError::new("Request cannot be constructed from a URL that includes credentials").into());
        }
        let mut method = Method::from_bytes(method.as_bytes()).map_err(FetchError::failed)?;
        for redirects in 0.. {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(FetchError::failed("unknown scheme").into());
            }
            let answer = self.send(&url, &method, &headers, body.as_ref(), &signal).await?;
            let location = answer.headers.get("location");
            let (true, Some(location)) = (matches!(answer.status, 301 | 302 | 303 | 307 | 308), location) else {
                return Ok(answer);
            };
            match redirect {
                Redirect::Manual => return Ok(answer),
                Redirect::Error => return Err(FetchError::failed("unexpected redirect").into()),
                Redirect::Follow => {}
            }
            let mut next = url.join(&location).map_err(FetchError::failed)?;
            if next.fragment().is_none() {
                next.set_fragment(url.fragment());
            }
            if redirects >= MAX_REDIRECTS {
                return Err(FetchError::failed("redirect count exceeded").into());
            }
            let same_origin = next.origin() == url.origin();
            if !same_origin && (!next.username().is_empty() || next.password().is_some()) {
                return Err(FetchError::failed("cross origin not allowed for request mode \"cors\"").into());
            }
            let read = method == Method::GET || method == Method::HEAD;
            if (matches!(answer.status, 301 | 302) && method == Method::POST) || (answer.status == 303 && !read) {
                method = Method::GET;
                body = None;
                for name in [
                    "content-encoding",
                    "content-language",
                    "content-location",
                    "content-type",
                    "content-length",
                ] {
                    headers.delete(name);
                }
            }
            // Credentials do not follow a redirect to another origin.
            if !same_origin {
                for name in ["authorization", "proxy-authorization", "cookie", "host"] {
                    headers.delete(name);
                }
            }
            url = next;
        }
        unreachable!("the loop above returns")
    }
}

#[cfg(test)]
mod tests;
