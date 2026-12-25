use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::connect::capture_connection;
use orrery_base::{AbortSignal, InFlight, Result};
use tokio::sync::OnceCell;
use tokio::time::timeout;
use url::Url;

use crate::connect::{CONNECT_TIMEOUT, Connections, SILENCE, connections, keep_no_longer_than};
use crate::decoding::{ACCEPTED, decoded};
use crate::proxies::Proxies;
use crate::{Body, BodySource, Fetch, FetchError, Headers, Redirect, Request, Response, Trusted};

const MAX_REDIRECTS: usize = 20;
/// The names and values of one answer's headers, in bytes.
const MAX_HEADERS_SIZE: usize = 16 * 1024;

/// `fetch` over HTTP/1.1, which is all Node's own speaks by default.
pub struct HttpFetch {
    proxies: Arc<Proxies>,
    trusted: fn() -> &'static Trusted,
    connections: OnceCell<Connections>,
}

impl Default for HttpFetch {
    fn default() -> Self {
        Self::with(Proxies::asked(|name| std::env::var(name).ok()), Trusted::by_default)
    }
}

impl HttpFetch {
    pub fn new() -> Self {
        Self::default()
    }

    fn with(proxies: Proxies, trusted: fn() -> &'static Trusted) -> Self {
        HttpFetch {
            proxies: Arc::new(proxies),
            trusted,
            connections: OnceCell::new(),
        }
    }

    /// `limit` is for how long making a connection may take.
    async fn connect(&self, proxies: Arc<Proxies>, limit: Duration) -> Result<Connections> {
        // The first time, they are read from disk.
        let trusted = tokio::task::spawn_blocking(self.trusted).await;
        Ok(connections(proxies, trusted.map_err(FetchError::failed)?, limit).map_err(FetchError::failed)?)
    }

    /// One request over the connections that are kept, and what becomes of its answer on the way to the caller.
    async fn ask(
        &self,
        url: &Url,
        method: &Method,
        headers: &Headers,
        body: Option<&Bytes>,
        signal: &AbortSignal,
    ) -> Result<Response> {
        if url.port().is_some_and(|port| BAD_PORTS.contains(&port)) {
            return Err(FetchError::failed("bad port").into());
        }
        let mut headers = headers.clone();
        let encoding = if headers.has("range") { "identity" } else { ACCEPTED };
        // A server may send a body where HEAD allows none, so that connection is not used again.
        let connection = if *method == Method::HEAD { "close" } else { "keep-alive" };
        for (name, value) in [
            ("connection", connection),
            ("accept", "*/*"),
            ("accept-language", "*"),
            ("sec-fetch-mode", "cors"),
            ("user-agent", "node"),
            ("accept-encoding", encoding),
        ] {
            if !headers.has(name) {
                headers.set(name, value);
            }
        }
        if body.is_none() && matches!(*method, Method::POST | Method::PUT | Method::PATCH) {
            headers.set("content-length", "0");
        }
        let connections = self
            .connections
            .get_or_try_init(|| self.connect(self.proxies.clone(), CONNECT_TIMEOUT))
            .await?;
        let mut answer = send(connections, url, method, &headers, body, signal).await?;
        if answer.status == 421 {
            // It says that the connection is the wrong one for this host.
            let another = self.connect(self.proxies.clone(), CONNECT_TIMEOUT).await?;
            answer = send(&another, url, method, &headers, body, signal).await?;
        }
        if answer.status == 407 {
            return Err(FetchError::failed("proxy authentication required").into());
        }
        if *method == Method::HEAD || matches!(answer.status, 204 | 205 | 304) {
            answer.body = Body::empty();
        } else if let Some(encoding) = answer.headers.get("content-encoding") {
            answer.body = decoded(&encoding, answer.body, signal)?;
        }
        Ok(answer)
    }
}

async fn send(
    connections: &Connections,
    url: &Url,
    method: &Method,
    headers: &Headers,
    body: Option<&Bytes>,
    signal: &AbortSignal,
) -> Result<Response> {
    let in_flight = InFlight::new();
    let mut request = http::Request::new(Full::new(body.cloned().unwrap_or_default()));
    *request.method_mut() = method.clone();
    *request.uri_mut() = Uri::try_from(url.as_str()).map_err(FetchError::failed)?;
    for (name, value) in headers.iter() {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(FetchError::failed)?;
        // A header value is a byte string: each character is one byte.
        let value: Option<Vec<u8>> = value.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect();
        let value = value.ok_or_else(|| FetchError::new("a header value is not a byte string"))?;
        let value = HeaderValue::from_bytes(&value).map_err(FetchError::failed)?;
        request.headers_mut().append(name, value);
    }
    let connection = capture_connection(&mut request);
    let answer = signal
        .race(timeout(SILENCE, connections.request(request)))
        .await
        .map_err(|reason| reason.to_error())?
        .map_err(|_| FetchError::failed("Headers Timeout Error"))?
        .map_err(FetchError::failed)?;
    let (head, body) = answer.into_parts();
    if head.status.as_u16() == 101 {
        return Err(FetchError::failed("bad upgrade").into());
    }
    let size = |(name, value): (&HeaderName, &HeaderValue)| name.as_str().len() + value.len();
    if head.headers.iter().map(size).sum::<usize>() >= MAX_HEADERS_SIZE {
        return Err(FetchError::failed("Headers Overflow Error").into());
    }
    let text = |value: &HeaderValue| value.as_bytes().iter().copied().map(char::from).collect::<String>();
    if let Some(said) = head.headers.get(HeaderName::from_static("keep-alive")) {
        keep_no_longer_than(&text(said), connection);
    }
    Ok(Response {
        status: head.status.as_u16(),
        headers: head
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), text(value)))
            .collect(),
        url: Some(url.clone()),
        body: Body::stream(Received {
            body,
            signal: signal.clone(),
            _in_flight: in_flight,
        }),
    })
}

/// Ports of other protocols, which `fetch` never asks (https://fetch.spec.whatwg.org/#port-blocking).
const BAD_PORTS: [u16; 82] = [
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110,
    111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532,
    540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061,
    6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

struct Received {
    body: Incoming,
    signal: AbortSignal,
    _in_flight: InFlight,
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
            exact_headers,
            redirect,
            signal,
        } = request;
        signal.check()?;
        // Node's message goes on with the URL. That would tell the password to every log.
        if !url.username().is_empty() || url.password().is_some() {
            return Err(FetchError::new("Request cannot be constructed from a URL that includes credentials").into());
        }
        let mut method = Method::from_bytes(method.as_bytes()).map_err(FetchError::failed)?;
        // It is not sent, and no answer's `url` has it.
        url.set_fragment(None);
        if exact_headers {
            // `node:https` waits for a connection as long as its caller does.
            let own = self.connect(Arc::default(), SILENCE).await?;
            return send(&own, &url, &method, &headers, body.as_ref(), &signal).await;
        }
        for redirects in 0.. {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(FetchError::failed("unknown scheme").into());
            }
            let answer = self.ask(&url, &method, &headers, body.as_ref(), &signal).await?;
            if !matches!(answer.status, 301 | 302 | 303 | 307 | 308) || redirect == Redirect::Manual {
                return Ok(answer);
            }
            if redirect == Redirect::Error {
                return Err(FetchError::failed("unexpected redirect").into());
            }
            let Some(location) = answer.headers.get("location") else {
                return Ok(answer);
            };
            // Some servers send it as UTF-8, and a header's characters are bytes.
            let location: Vec<u8> = location.chars().map(|char| char as u8).collect();
            let mut next = url
                .join(&String::from_utf8_lossy(&location))
                .map_err(FetchError::failed)?;
            next.set_fragment(None);
            if redirects >= MAX_REDIRECTS {
                return Err(FetchError::failed("redirect count exceeded").into());
            }
            if !next.username().is_empty() || next.password().is_some() {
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
            if next.origin() != url.origin() {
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
