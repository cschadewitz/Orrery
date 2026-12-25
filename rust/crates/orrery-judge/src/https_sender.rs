//! The HTTPS sender for a hosted review judge on the user's own key (#701). A judge connection hands
//! it the frame and the leased credential ([`crate::secret_credentials`]), for one fixed destination:
//!
//! - one POST to one fixed URL (the destination the key is pinned to), over TLS with certificate
//!   checks always on (TLS 1.2 or later), on a fresh connection (no pooled socket outlives the call);
//! - no redirects (any status but 200 is a failure, a 3xx is never followed) and no retries;
//! - the response is bounded: a declared or streamed body past `max_response_bytes` is cut off,
//!   compressed or non-JSON bodies are refused, and the text must be valid UTF-8;
//! - cancellation drops the request at once and settles the send, so a caller's slot is never held by
//!   a socket nobody is waiting on;
//! - the key goes only into the one configured auth header. It is read from the lease inside the
//!   call, checked for header safety, and never appears in an error, a log or the sender's version;
//! - every failure is a fixed code ([`JudgeSenderFailed`]), never a provider message, header or body.
//!
//! Tests use an injected `fetch` against local fakes.
//!
//! From packages/agents/src/review-judge/https-sender.ts.

use std::fmt;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{OrreryError, Result, json};
use orrery_fetch::{Fetch, Headers, HttpFetch, Redirect, Request, Url};
use orrery_js::json::stringify;
use orrery_js::{number, regexp, string};

use crate::connection::JudgeDelivery;
use crate::plain_rule_providers::sha256_text;
use crate::secret_credentials::JudgeSecretCredential;

pub const HTTPS_JUDGE_SENDER_VERSION: &str = "https-judge-sender/v1";

/// Fixed reasons a send fails. Never a value, a header, a body or a provider's own words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JudgeSenderFailure {
    Cancelled,
    CredentialMismatch,
    CredentialInvalid,
    RequestInvalid,
    Network,
    HttpStatus,
    ContentType,
    ContentEncoding,
    ResponseTooLarge,
    MalformedUtf8,
}

impl JudgeSenderFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::CredentialMismatch => "credential-mismatch",
            Self::CredentialInvalid => "credential-invalid",
            Self::RequestInvalid => "request-invalid",
            Self::Network => "network",
            Self::HttpStatus => "http-status",
            Self::ContentType => "content-type",
            Self::ContentEncoding => "content-encoding",
            Self::ResponseTooLarge => "response-too-large",
            Self::MalformedUtf8 => "malformed-utf8",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JudgeSenderFailed {
    pub code: JudgeSenderFailure,
    /// `HttpStatus` only: the response's status code, a whole number from 100 to 599 and nothing else
    /// of the response, so a failing provider can be told apart (a rejected key from a spent balance
    /// or a retired model) without keeping its words.
    pub status: Option<u16>,
}

impl JudgeSenderFailed {
    pub fn new(code: JudgeSenderFailure, status: Option<u16>) -> Self {
        let kept = status.filter(|status| code == JudgeSenderFailure::HttpStatus && (100..=599).contains(status));
        Self { code, status: kept }
    }
}

impl From<JudgeSenderFailure> for JudgeSenderFailed {
    fn from(code: JudgeSenderFailure) -> Self {
        Self::new(code, None)
    }
}

impl fmt::Display for JudgeSenderFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "judge sender failed: {}", self.code.as_str())
    }
}

impl std::error::Error for JudgeSenderFailed {}

/// Where the key goes: `Authorization: Bearer <key>`, or the key alone in an `x-api-key` header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpsJudgeAuth {
    Bearer,
    XApiKey,
}

pub struct HttpsJudgeSenderOptions {
    /// The exact URL the key is pinned to and every request goes to, such as
    /// `https://judge.example/v1/messages`: the secret's `destination`, written in canonical form,
    /// with no credentials, query or fragment.
    pub destination: String,
    pub auth: HttpsJudgeAuth,
    /// Fixed non-secret headers the provider requires (such as an API version). Never auth or framing
    /// headers.
    pub headers: IndexMap<String, String>,
    /// Tests inject one; the system's own unless given.
    pub fetch: Option<Rc<dyn Fetch>>,
}

/// Why no sender was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpsJudgeSenderInvalid {
    Destination,
    Headers,
}

/// Headers a configured extra may not set: auth, framing, routing and encoding are the sender's own.
const RESERVED_HEADERS: [&str; 14] = [
    "authorization",
    "x-api-key",
    "proxy-authorization",
    "cookie",
    "host",
    "content-length",
    "content-type",
    "content-encoding",
    "transfer-encoding",
    "accept-encoding",
    "connection",
    "upgrade",
    "te",
    "expect",
];

fn valid_destination(destination: &str) -> Option<Url> {
    let url = Url::parse(destination).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || !url.password().unwrap_or("").is_empty() {
        return None;
    }
    if url.host_str().unwrap_or("").is_empty() || destination.contains(['?', '#']) {
        return None;
    }
    let path = url.path();
    if !regexp!(r"^\/[A-Za-z0-9._~/-]{0,255}$").test(path) || path.split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    // Written exactly in its canonical form, so the pin, the connection and the request name one URL.
    let canonical = url.as_str() == destination || (path == "/" && url.origin().ascii_serialization() == destination);
    canonical.then_some(url)
}

fn valid_headers(headers: &IndexMap<String, String>) -> bool {
    headers.iter().all(|(name, value)| {
        regexp!(r"^[a-z0-9][a-z0-9-]{0,63}$").test(name)
            && !RESERVED_HEADERS.contains(&name.as_str())
            && regexp!(r"^[\x20-\x7e]{1,256}$").test(value)
    })
}

/// The leased value, or a fixed failure. Read once, inside the call; never kept past it.
fn leased_key(credential: &JudgeSecretCredential, destination: &str) -> std::result::Result<String, JudgeSenderFailed> {
    if credential.destination() != destination {
        return Err(JudgeSenderFailure::CredentialMismatch.into());
    }
    // A value that could split or smuggle a header is refused, never sent.
    credential
        .reveal()
        .ok()
        .filter(|value| regexp!(r"^[\x21-\x7e]{1,4096}$").test(value))
        .ok_or_else(|| JudgeSenderFailure::CredentialInvalid.into())
}

/// A sender for one destination URL.
#[derive(Clone)]
pub struct HttpsJudgeSender(Rc<Sender>);

struct Sender {
    version: String,
    destination: String,
    url: Url,
    auth: HttpsJudgeAuth,
    headers: IndexMap<String, String>,
    fetch: Rc<dyn Fetch>,
}

impl HttpsJudgeSender {
    /// Invalid options are refused here, before any key is touched. The version names the
    /// destination, auth placement and extra headers, never the key.
    pub fn new(options: HttpsJudgeSenderOptions) -> std::result::Result<Self, HttpsJudgeSenderInvalid> {
        let HttpsJudgeSenderOptions {
            destination,
            auth,
            headers,
            fetch,
        } = options;
        let url = valid_destination(&destination).ok_or(HttpsJudgeSenderInvalid::Destination)?;
        if !valid_headers(&headers) {
            return Err(HttpsJudgeSenderInvalid::Headers);
        }
        let placement = match auth {
            HttpsJudgeAuth::Bearer => "bearer",
            HttpsJudgeAuth::XApiKey => "x-api-key",
        };
        let mut entries: Vec<_> = headers.iter().map(|(name, value)| [name, value]).collect();
        // `sort()` compares entries as the text `name,value`.
        entries.sort_by(|a, b| string::compare(&format!("{},{}", a[0], a[1]), &format!("{},{}", b[0], b[1])));
        let digest = sha256_text(&stringify(&json!([destination, placement, entries])));
        Ok(Self(Rc::new(Sender {
            version: format!("{HTTPS_JUDGE_SENDER_VERSION}:sha256:{digest}"),
            destination,
            url,
            auth,
            headers,
            fetch: fetch.unwrap_or_else(|| Rc::new(HttpFetch::new())),
        })))
    }

    pub fn version(&self) -> &str {
        &self.0.version
    }

    pub fn destination(&self) -> &str {
        &self.0.destination
    }

    /// The only code that sees the frame and the credential together. It fails with a
    /// [`JudgeSenderFailed`], at once when the delivery is cancelled.
    pub async fn send(&self, delivery: JudgeDelivery) -> Result<String> {
        let sender = &self.0;
        let signal = delivery.signal.clone();
        if signal.aborted() {
            return Err(OrreryError::foreign(JudgeSenderFailed::from(
                JudgeSenderFailure::Cancelled,
            )));
        }
        // Dropping the exchange closes its connection.
        match signal.race(sender.exchange(delivery)).await {
            Ok(answer) => answer.map_err(OrreryError::foreign),
            Err(_) => Err(OrreryError::foreign(JudgeSenderFailed::from(
                JudgeSenderFailure::Cancelled,
            ))),
        }
    }
}

impl Sender {
    async fn exchange(&self, delivery: JudgeDelivery) -> std::result::Result<String, JudgeSenderFailed> {
        let JudgeDelivery {
            frame,
            credential,
            signal,
            max_response_bytes,
        } = delivery;
        if max_response_bytes <= 0 {
            return Err(JudgeSenderFailure::RequestInvalid.into());
        }
        let key = leased_key(&credential, &self.destination)?;
        let mut request = Request::new("POST", self.url.clone())
            .exact_headers()
            .redirect(Redirect::Manual)
            .signal(signal)
            .body(string::to_utf8(&frame).into_owned());
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        request = request
            .header("accept", "application/json")
            .header("accept-encoding", "identity")
            .header("content-type", "application/json")
            // No pooled socket outlives the call.
            .header("connection", "close");
        request = match self.auth {
            HttpsJudgeAuth::Bearer => request.header("authorization", format!("Bearer {key}")),
            HttpsJudgeAuth::XApiKey => request.header("x-api-key", key),
        };
        let network = |_: OrreryError| JudgeSenderFailed::from(JudgeSenderFailure::Network);
        let mut answer = self.fetch.fetch(request).await.map_err(network)?;
        if answer.status != 200 {
            return Err(JudgeSenderFailed::new(
                JudgeSenderFailure::HttpStatus,
                Some(answer.status),
            ));
        }
        refused(&answer.headers, max_response_bytes).map_or(Ok(()), |code| Err(JudgeSenderFailed::from(code)))?;
        let mut body = Vec::new();
        while let Some(chunk) = answer.body.read().await.map_err(network)? {
            if (body.len() + chunk.len()) as i64 > max_response_bytes {
                return Err(JudgeSenderFailure::ResponseTooLarge.into());
            }
            body.extend_from_slice(&chunk);
        }
        // A byte order mark is dropped, as `TextDecoder` drops it.
        let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&body);
        String::from_utf8(body.to_vec()).map_err(|_| JudgeSenderFailure::MalformedUtf8.into())
    }
}

/// Why a 200 answer's headers rule its body out. Node keeps the first of a repeated content type or
/// length.
fn refused(headers: &Headers, max_response_bytes: i64) -> Option<JudgeSenderFailure> {
    let first = |name| headers.all(name).next();
    if !regexp!(r"^application\/json\s*(;|$)", "i").test(first("content-type").unwrap_or("")) {
        return Some(JudgeSenderFailure::ContentType);
    }
    if headers
        .get("content-encoding")
        .is_some_and(|encoding| encoding.to_lowercase() != "identity")
    {
        return Some(JudgeSenderFailure::ContentEncoding);
    }
    let within = |declared: &str| number::from_string(declared) <= max_response_bytes as f64;
    first("content-length")
        .is_some_and(|declared| !within(declared))
        .then_some(JudgeSenderFailure::ResponseTooLarge)
}
