use crate::Headers;
use async_trait::async_trait;
use bytes::Bytes;
use orrery_base::{AbortSignal, OrreryError, Result};
use serde_json::Value;
use std::fmt;
use url::Url;

/// No answer came: Node's `TypeError: fetch failed`, or a request `fetch` will not send. The
/// message never holds the URL's query or a header.
#[derive(Debug)]
pub struct FetchError {
    message: &'static str,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl FetchError {
    pub fn new(message: &'static str) -> Self {
        FetchError { message, source: None }
    }

    /// `fetch failed`, because of `source`.
    pub fn failed(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        FetchError {
            message: "fetch failed",
            source: Some(source.into()),
        }
    }

    /// The body stopped short because of `source`. The answer itself had come.
    pub fn terminated(source: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Self {
        FetchError {
            message: "terminated",
            source: Some(source.into()),
        }
    }
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for FetchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref().map(|source| source as _)
    }
}

impl From<FetchError> for OrreryError {
    fn from(error: FetchError) -> Self {
        OrreryError::foreign(error)
    }
}

/// `redirect`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Redirect {
    /// Follow it, at most 20 times.
    #[default]
    Follow,
    /// Hand the `3xx` answer to the caller.
    Manual,
    /// Fail.
    Error,
}

/// What `fetch(url, init)` is called with.
#[derive(Clone, Debug)]
pub struct Request {
    pub url: Url,
    pub method: String,
    pub headers: Headers,
    /// Not `fetch` but a request of `node:https` with `agent: false`: these headers and none that `fetch`
    /// adds, a connection of its own to the host itself, and the answer as it came, `3xx` and coded included.
    pub exact_headers: bool,
    pub body: Option<Bytes>,
    pub redirect: Redirect,
    pub signal: AbortSignal,
}

impl Request {
    pub fn new(method: impl Into<String>, url: Url) -> Self {
        Request {
            url,
            method: method.into(),
            headers: Headers::new(),
            exact_headers: false,
            body: None,
            redirect: Redirect::default(),
            signal: AbortSignal::never(),
        }
    }

    pub fn get(url: Url) -> Self {
        Self::new("GET", url)
    }

    #[must_use]
    pub fn header(mut self, name: &str, value: impl AsRef<str>) -> Self {
        self.headers.set(name, value);
        self
    }

    #[must_use]
    pub fn exact_headers(mut self) -> Self {
        self.exact_headers = true;
        self
    }

    #[must_use]
    pub fn body(mut self, body: impl Into<Bytes>) -> Self {
        self.body = Some(body.into());
        self
    }

    #[must_use]
    pub fn redirect(mut self, redirect: Redirect) -> Self {
        self.redirect = redirect;
        self
    }

    #[must_use]
    pub fn signal(mut self, signal: AbortSignal) -> Self {
        self.signal = signal;
        self
    }
}

/// Where a body's bytes come from. Dropping it is `cancel()`.
#[async_trait(?Send)]
pub trait BodySource {
    /// The next bytes, or `None` at the end.
    async fn read(&mut self) -> Result<Option<Bytes>>;
}

/// `response.body`, read as a stream. Dropping it closes the connection it came on.
pub struct Body(Option<Box<dyn BodySource>>);

impl Body {
    /// `null`.
    pub fn empty() -> Self {
        Body(None)
    }

    pub fn stream(source: impl BodySource + 'static) -> Self {
        Body(Some(Box::new(source)))
    }

    /// The next bytes, or `None` at the end.
    pub async fn read(&mut self) -> Result<Option<Bytes>> {
        let Some(source) = &mut self.0 else { return Ok(None) };
        let read = source.read().await;
        if !matches!(read, Ok(Some(_))) {
            self.0 = None;
        }
        read
    }

    /// The rest of the body.
    pub async fn bytes(mut self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        while let Some(chunk) = self.read().await? {
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

struct Whole(Option<Bytes>);

#[async_trait(?Send)]
impl BodySource for Whole {
    async fn read(&mut self) -> Result<Option<Bytes>> {
        Ok(self.0.take())
    }
}

impl<T: Into<Bytes>> From<T> for Body {
    fn from(bytes: T) -> Self {
        Body::stream(Whole(Some(bytes.into())))
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "Body" } else { "Body(null)" })
    }
}

/// An answer.
#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    /// Where the answer came from, after redirects. `None` for one made by hand.
    pub url: Option<Url>,
    pub body: Body,
}

impl Response {
    /// `new Response(body, { status, headers })`.
    pub fn new(status: u16, headers: impl Into<Headers>, body: impl Into<Body>) -> Self {
        Response {
            status,
            headers: headers.into(),
            url: None,
            body: body.into(),
        }
    }

    /// `new Response(JSON.stringify(value), { status, headers: { "content-type": "application/json" } })`.
    pub fn json_of(status: u16, value: &Value) -> Self {
        let text = orrery_js::json::stringify(value);
        Self::new(
            status,
            [("content-type", "application/json")],
            orrery_js::string::to_utf8(&text).into_owned(),
        )
    }

    /// `response.ok`.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// `response.text()`: a byte order mark is dropped and bad UTF-8 is replaced.
    pub async fn text(self) -> Result<String> {
        Ok(orrery_js::buffer::decode_utf8(&self.body.bytes().await?))
    }

    /// `response.json()`.
    pub async fn json(self) -> Result<Value> {
        orrery_js::json::parse(&self.text().await?).map_err(OrreryError::foreign)
    }
}
