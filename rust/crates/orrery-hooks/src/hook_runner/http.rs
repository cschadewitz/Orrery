//! Hooks (#1942, experimental flag `hooks`; docs/hooks.md "The `http` handler's contract"): post one
//! delivery's envelope to one `http` hook, once, and say what it answered.
//!
//! In order, every step inside the hook's timeout:
//!
//! 1. Refuse what cannot be sent as given: the flag off (an error), a timeout outside the event's
//!    bounds, an envelope that fails the delivery-ready check or is for another hook, event or
//!    delivery.
//! 2. The URL, now: `hook_http_url_refusal` against `allowed_urls` as the caller holds them at this
//!    send (https unless loopback, no credentials, on the allow-list).
//! 3. Secrets: every `{ secret: <id> }` in `headers` and the `signing_key`, put to the caller's use
//!    check in one call before anything is read (`resolve_hook_secret_env`), which decides and audits
//!    each as `secret.use`. Without a use check none is read and the hook fails `secret`.
//! 4. The request: `Content-Type: application/json`, `Orrery-Delivery: <delivery id>`, with a
//!    signing key `Orrery-Signature: sha256=<hex HMAC-SHA256 of the exact body>`, and the hook's own
//!    headers. A value that no header can hold (a line break) is `refused`, and the error is not kept.
//! 5. `before_send`, awaited: where a durable delivery records its intent. If it fails nothing is
//!    sent (`intent-unrecorded`).
//! 6. `confirm_trust`, called as the last thing before the connection is opened, with no await between
//!    it and the request: the caller's check that the hook's trust is still the one its trust check
//!    saw. Anything but a yes sends nothing and is `untrusted` with `sent: no`, after `before_send`
//!    too. A request that already left is not affected by a later revocation.
//! 7. One request over a fresh connection (no proxy, no keep-alive). TLS verifies the peer against the
//!    roots Node trusts (or `tls_ca` when the caller names some); a handshake that fails is `tls`, never
//!    a retry over plain http. A plain-http connection whose peer is not a loopback address is cut
//!    before a byte is written (`url-not-allowed`). Redirects are never followed: a 3xx is `redirect`.
//! 8. The answer: at most 64 KiB of body is read (`Content-Length` over it, or more bytes arriving,
//!    is `response-over-bound`). At a gate, `200` with an empty body or one decision object the
//!    event's schema takes (the command hook's parse), or `204`, is the hook's answer; on an observe
//!    event any `2xx` is. Anything else is a failure. An answer that Node's parser refuses is none
//!    (`connection-lost`; `http_watch`).
//!
//! `sent` says what the receiver may have seen: `no` (nothing left this process), `unknown` (a
//! connection was made and no whole answer came back) or `answered`. A durable caller records
//! `unknown` as an uncertain outcome and redelivers under the same `Orrery-Delivery` id.
//!
//! The result holds fixed codes, a status and sizes. Never the URL, a header, a secret value or the
//! body the receiver sent, except the decision's own `reason`, `context` and `note`, redacted of
//! every secret value read here, which a gate keeps only as the contract allows.

use std::cell::Cell;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hmac::{Hmac, KeyInit as _, Mac as _};
use http::header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HOST, USER_AGENT};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use http_body_util::{BodyExt as _, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Result, finish};
use orrery_core::features::feature_enabled;
use orrery_core::hooks::check_deliverable_hook_bytes;
use orrery_fetch::EndsAsClosed;
use orrery_model::HookEventName;
use orrery_model::hooks::{
    EnvValue, HOOK_LIMITS, HOOKS_FLAG, HOOKS_OFF_MESSAGE, HookDecisionObject, HookDecisionValue, HookOnFailure,
    SecretRef, hook_failure_decision, hook_http_url_message, hook_http_url_refusal, hook_timeout_seconds,
    is_hook_gate_event, is_hook_loopback_address,
};
use orrery_model::redact::SecretNeedles;
use rustls::pki_types::{CertificateDer, ServerName};
use sha2::Sha256;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::TlsConnector;
use url::{Position, Url};

use super::command::HookCommandOutcome;
use super::http_watch::{Watched, only_line_ends, waiting};
use super::outcome::{HookCommandFailure, parse_hook_stdout};
use super::secret_env::{HookSecrets, resolve_hook_secret_env};

/// The request headers Orrery sets.
pub const HOOK_HTTP_DELIVERY_HEADER: &str = "Orrery-Delivery";
pub const HOOK_HTTP_SIGNATURE_HEADER: &str = "Orrery-Signature";

/// How long one address has to answer before the next is tried, where a name has several: Node's
/// `autoSelectFamilyAttemptTimeout`.
const NEXT_ADDRESS_AFTER: Duration = Duration::from_millis(250);

/// The most bytes of an answer's head, as Node reads it.
const HEAD_BYTES: usize = 16 * 1024;
const SHORTEST_HEADER: &str = "a:\r\n";

orrery_schema::string_enum! {
    /// Why an `http` hook failed, by fixed code: `HOOK_HTTP_FAILURES`, where each is explained.
    pub enum HookHttpFailure {
        Refused = "refused",
        UrlNotAllowed = "url-not-allowed",
        Secret = "secret",
        IntentUnrecorded = "intent-unrecorded",
        Untrusted = "untrusted",
        Connect = "connect",
        Tls = "tls",
        Timeout = "timeout",
        Cancelled = "cancelled",
        ConnectionLost = "connection-lost",
        Redirect = "redirect",
        HttpStatus = "http-status",
        ResponseOverBound = "response-over-bound",
        ResponseInvalid = "response-invalid",
        DecisionInvalid = "decision-invalid",
    }
}

/// One delivery of one `http` hook, resolved by its caller.
#[derive(Debug, Clone)]
pub struct HookHttpRequest {
    pub hook_id: String,
    pub event: HookEventName,
    pub delivery_id: String,
    /// The definition's `onFailure`; only gates other than `tool.pre` and `permission.request` read it.
    pub on_failure: Option<HookOnFailure>,
    /// The definition's `url`, as trusted.
    pub url: String,
    /// The definition's `headers`: literals and secret references.
    pub headers: IndexMap<String, EnvValue>,
    /// The definition's `signingKey`.
    pub signing_key: Option<SecretRef>,
    /// `hooks.http.allowedUrls` as the daemon's configuration holds them now.
    pub allowed_urls: Option<Vec<String>>,
    /// The envelope as the builder serialized it: the body, sent as is.
    pub envelope: Vec<u8>,
    /// Whole seconds, within the event's bound.
    pub timeout_seconds: i64,
}

/// `confirm_trust`'s answer: a yes, or why the hook is not trusted now, by fixed code.
pub type HookHttpTrustConfirmation = std::result::Result<(), String>;

#[derive(Clone, Default)]
pub struct HookHttpOptions {
    /// How secret references are checked and read. Without it none is delivered.
    pub secrets: Option<HookSecrets>,
    /// Values to redact from the decision's text, beside the secrets read here.
    pub redact: Vec<String>,
    /// Stops the request (the daemon stopping); counts as a failure.
    pub signal: Option<AbortSignal>,
    /// Awaited once everything before the request has passed, immediately before it is made: a
    /// durable caller records its intent here. An error sends nothing.
    pub before_send: Option<Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>,
    /// Called as the last thing before the connection is opened: after the secrets are read and
    /// `before_send` has returned, with no await between it and the request. Anything but a yes sends
    /// nothing: the result is `untrusted`, `sent: no`. A caller that posts a trusted hook binds the
    /// send to the trust its check saw here (#1942).
    pub confirm_trust: Option<Rc<dyn Fn() -> HookHttpTrustConfirmation>>,
    /// Trust anchors for https in place of the system's (a private CA). Daemon configuration, never a
    /// hook's; there is no way to turn verification off.
    pub tls_ca: Option<Vec<CertificateDer<'static>>>,
}

orrery_schema::string_enum! {
    /// What the receiver may have seen.
    pub enum HookHttpSent {
        No = "no",
        Unknown = "unknown",
        Answered = "answered",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookHttpResult {
    /// As a command hook's: `ok` and `blocked` are its own answer; `failed` and `timeout` count as the
    /// failure decision.
    pub outcome: HookCommandOutcome,
    pub decision: HookDecisionValue,
    pub reason: Option<String>,
    pub context: Option<String>,
    pub note: Option<String>,
    pub failure: Option<HookHttpFailure>,
    /// Why it failed, in Orrery's fixed words; never the URL, a header or the body.
    pub message: Option<String>,
    pub sent: HookHttpSent,
    /// The answer's status, when a whole answer came.
    pub http_status: Option<u16>,
    /// The answer body's bytes as read; one past the bound when it was over.
    pub response_bytes: Option<usize>,
    pub duration_ms: i64,
}

/// `sha256=<hex>`: the HMAC-SHA256 of `body` under `key`.
pub fn hook_http_signature(key: &str, body: &[u8]) -> String {
    let mut mac = match Hmac::<Sha256>::new_from_slice(key.as_bytes()) {
        Ok(mac) => mac,
        Err(_) => unreachable!("HMAC takes a key of any length"),
    };
    mac.update(body);
    format!("sha256={}", orrery_js::buffer::to_hex(&mac.finalize().into_bytes()))
}

/// The key the signing secret is resolved under: not a header name, so it cannot collide with one.
const SIGNING: &str = " signing-key";

type Failed = (HookHttpFailure, String);
type Outcome = std::result::Result<HookDecisionObject, Failed>;

fn failed<T>(failure: HookHttpFailure, message: impl Into<String>) -> std::result::Result<T, Failed> {
    Err((failure, message.into()))
}

/// Post `request` once. An error only when the `hooks` flag is off; every other problem is a result. The
/// request goes on to its end if the caller stops waiting: `options.signal` is what stops it.
pub async fn run_hook_http(request: HookHttpRequest, options: HookHttpOptions) -> Result<HookHttpResult> {
    if !feature_enabled(HOOKS_FLAG) {
        return Err(OrreryError::new(ErrorCode::NotSupported, HOOKS_OFF_MESSAGE));
    }
    Ok(finish(async move {
        let started = Instant::now();
        let mut post = Post::new(request, options);
        let outcome = post.run().await;
        post.finish(outcome, started)
    })
    .await)
}

/// What the receiver may have seen, and what came of it.
struct Seen {
    sent: Cell<HookHttpSent>,
    connected: Cell<bool>,
    http_status: Cell<Option<u16>>,
    response_bytes: Cell<Option<usize>>,
}

struct Post {
    needles: Vec<String>,
    seen: Seen,
    request: HookHttpRequest,
    options: HookHttpOptions,
}

impl Post {
    fn new(request: HookHttpRequest, options: HookHttpOptions) -> Self {
        Post {
            needles: options.redact.clone(),
            seen: Seen {
                sent: Cell::new(HookHttpSent::No),
                connected: Cell::new(false),
                http_status: Cell::new(None),
                response_bytes: Cell::new(None),
            },
            request,
            options,
        }
    }

    fn finish(self, outcome: Outcome, started: Instant) -> HookHttpResult {
        let common = HookHttpResult {
            outcome: HookCommandOutcome::Failed,
            decision: hook_failure_decision(self.request.event, self.request.on_failure),
            reason: None,
            context: None,
            note: None,
            failure: None,
            message: None,
            sent: self.seen.sent.get(),
            http_status: self.seen.http_status.get(),
            response_bytes: self.seen.response_bytes.get(),
            duration_ms: (started.elapsed().as_secs_f64() * 1000.0).round() as i64,
        };
        match outcome {
            Err((failure, message)) => HookHttpResult {
                outcome: match failure {
                    HookHttpFailure::Timeout => HookCommandOutcome::Timeout,
                    _ => HookCommandOutcome::Failed,
                },
                failure: Some(failure),
                message: Some(message),
                ..common
            },
            Ok(object) => {
                let needles = SecretNeedles::new(&self.needles);
                let redacted = |text: Option<String>| text.map(|text| needles.text(&text).into_owned());
                let decision = object.decision.unwrap_or(HookDecisionValue::Continue);
                HookHttpResult {
                    outcome: match decision {
                        HookDecisionValue::Continue => HookCommandOutcome::Ok,
                        _ => HookCommandOutcome::Blocked,
                    },
                    decision,
                    reason: redacted(object.reason),
                    context: redacted(object.context),
                    note: redacted(object.note),
                    ..common
                }
            }
        }
    }

    async fn run(&mut self) -> Outcome {
        let request = &self.request;
        // 1. What cannot be sent as given.
        let max = hook_timeout_seconds(request.event).max;
        if request.timeout_seconds < 1 || request.timeout_seconds > max {
            return failed(
                HookHttpFailure::Refused,
                format!("the timeout is whole seconds from 1 to {max} for {}", request.event),
            );
        }
        let Ok(deliverable) = check_deliverable_hook_bytes(request.envelope.clone()) else {
            return failed(HookHttpFailure::Refused, "the envelope is not deliverable");
        };
        let envelope = &deliverable.envelope;
        if envelope["hookId"] != request.hook_id.as_str()
            || envelope["event"] != request.event.as_str()
            || envelope["deliveryId"] != request.delivery_id.as_str()
        {
            return failed(
                HookHttpFailure::Refused,
                "the envelope is for another hook, event or delivery",
            );
        }

        // 2. The URL, now.
        if let Some(refusal) = hook_http_url_refusal(&request.url, request.allowed_urls.as_deref()) {
            return failed(HookHttpFailure::UrlNotAllowed, hook_http_url_message(refusal));
        }
        let Ok(url) = Url::parse(&request.url) else {
            return failed(HookHttpFailure::Refused, NOT_AS_GIVEN);
        };

        let deadline = AbortSignal::timeout(Duration::from_secs(request.timeout_seconds.unsigned_abs()));
        let stopped = AbortSignal::any(std::iter::once(&deadline).chain(&self.options.signal));
        // 3. Secrets: one use check, then the reads.
        let mut references = request.headers.clone();
        if let Some(key) = &request.signing_key {
            references.insert(SIGNING.to_owned(), key.clone().into());
        }
        let secrets = self.options.secrets.as_ref();
        let read = resolve_hook_secret_env(&references, &request.hook_id, &request.delivery_id, secrets).await;
        let resolved = match read {
            Ok(resolved) => resolved,
            Err(unavailable) => return failed(HookHttpFailure::Secret, unavailable.to_string()),
        };
        self.needles.extend(resolved.values);
        if stopped.aborted() {
            return self.stopped("before sending");
        }

        // 4. The request.
        let request = &self.request;
        let mut headers = resolved.env;
        let key = headers.shift_remove(SIGNING);
        let signature = key.map(|key| hook_http_signature(&key, &request.envelope));

        // 5. The intent.
        if let Some(before_send) = &self.options.before_send
            && before_send().await.is_err()
        {
            return failed(
                HookHttpFailure::IntentUnrecorded,
                "the delivery's intent could not be recorded; nothing was sent",
            );
        }
        if stopped.aborted() {
            return self.stopped("before sending");
        }

        // 6. Trust, now: the last thing before the connection is opened, and again (plain http) the last
        // thing before the first request byte is handed over.
        if !self.trusted_now() {
            return failed(
                HookHttpFailure::Untrusted,
                "the hook is not trusted at the send; nothing was sent",
            );
        }
        // The error of a header that cannot be sent names it, and is not kept.
        let Some(message) = message(&url, request, &headers, signature.as_deref()) else {
            return failed(HookHttpFailure::Refused, NOT_AS_GIVEN);
        };
        // 7 and 8.
        match stopped.race(self.exchange(&url, message)).await {
            Ok(outcome) => outcome,
            Err(_) if self.seen.connected.get() => self.stopped("after connecting"),
            Err(_) => self.stopped("before connecting"),
        }
    }

    fn stopped(&self, place: &str) -> Outcome {
        if self.options.signal.as_ref().is_some_and(AbortSignal::aborted) {
            return failed(HookHttpFailure::Cancelled, format!("cancelled {place}"));
        }
        failed(
            HookHttpFailure::Timeout,
            format!("no whole answer within {} s ({place})", self.request.timeout_seconds),
        )
    }

    fn trusted_now(&self) -> bool {
        self.options
            .confirm_trust
            .as_ref()
            .is_none_or(|confirm| confirm().is_ok())
    }

    async fn exchange(&self, url: &Url, message: Message) -> Outcome {
        let not_connected = || failed(HookHttpFailure::Connect, "no connection was made; nothing was sent");
        let Ok(socket) = connect(url).await else {
            return not_connected();
        };
        if url.scheme() == "https" {
            let Ok(tls) = tls(self.options.tls_ca.as_deref()).await else {
                return not_connected();
            };
            let Some(name) = server_name(url) else {
                return not_connected();
            };
            return match tls.connect(name, socket).await {
                Ok(secured) => {
                    self.seen.connected.set(true);
                    self.seen.sent.set(HookHttpSent::Unknown);
                    self.talk(secured, message, || true).await
                }
                Err(error) if error.get_ref().is_some_and(|error| error.is::<rustls::Error>()) => {
                    failed(HookHttpFailure::Tls, "the TLS handshake failed; nothing was sent")
                }
                Err(_) => not_connected(),
            };
        }
        let peer = socket.peer_addr().ok().map(|peer| peer.ip().to_string());
        if !is_hook_loopback_address(peer.as_deref()) {
            return failed(
                HookHttpFailure::UrlNotAllowed,
                "a plain-http hook's peer was not a loopback address; nothing was sent",
            );
        }
        self.seen.connected.set(true);
        self.talk(socket, message, || {
            let trusted = self.trusted_now();
            if trusted {
                self.seen.sent.set(HookHttpSent::Unknown);
            }
            trusted
        })
        .await
    }

    /// Send `message` on `socket`, unless `leave` (asked as the last thing before the first byte) says no.
    async fn talk(
        &self,
        socket: impl AsyncRead + AsyncWrite + Unpin,
        message: Message,
        leave: impl FnOnce() -> bool,
    ) -> Outcome {
        let connection = http1::Builder::new()
            .title_case_headers(true)
            .max_buf_size(HEAD_BYTES)
            // As many as fit: Node bounds a head by its size alone.
            .max_headers(HEAD_BYTES / SHORTEST_HEADER.len())
            .handshake(EndsAsClosed(TokioIo::new(Watched::new(socket))))
            .await;
        let Ok((mut sender, mut connection)) = connection else {
            return self.lost();
        };
        let exchange = async {
            if sender.ready().await.is_err() {
                return Err(self.lost());
            }
            // A connection is open but no request byte has been handed over: a grant revoked or changed
            // meanwhile sends nothing, and the attempt is recorded as not sent.
            if !leave() {
                return Err(failed(
                    HookHttpFailure::Untrusted,
                    "the hook is not trusted at the send; a connection was opened but nothing was sent",
                ));
            }
            match sender.send_request(message).await {
                // Node, asked for no other protocol, gives nobody a connection that switches to one, and the
                // attempt runs into its timeout. No answer comes either way: say so at once.
                Ok(answer) if answer.status() == StatusCode::SWITCHING_PROTOCOLS => Err(self.lost()),
                Ok(answer) => self.read(answer).await,
                Err(_) => Err(self.lost()),
            }
        };
        // The connection's own end says nothing that the answer does not.
        let served = async {
            let _ = std::future::poll_fn(|cx| connection.poll_without_shutdown(cx)).await;
            std::future::pending().await
        };
        let answer = tokio::select! {
            biased;
            answer = exchange => answer,
            answer = served => answer,
        };
        let (status, body) = match answer {
            Ok(whole) => whole,
            Err(outcome) => return outcome,
        };
        // The socket is closed when this returns.
        let http1::Parts { io, read_buf, .. } = connection.into_parts();
        if !only_line_ends(&read_buf) || !only_line_ends(&waiting(io.0.into_inner()).await) {
            return self.lost();
        }
        self.answered(status, body.len());
        self.judge(status, &body)
    }

    fn lost(&self) -> Outcome {
        if self.seen.sent.get() == HookHttpSent::No {
            return failed(
                HookHttpFailure::Connect,
                "the connection failed before the request was sent; nothing was sent",
            );
        }
        failed(
            HookHttpFailure::ConnectionLost,
            "the connection failed before a whole answer",
        )
    }

    fn answered(&self, status: u16, size: usize) {
        self.seen.sent.set(HookHttpSent::Answered);
        self.seen
            .http_status
            .set((100..=599).contains(&status).then_some(status));
        self.seen.response_bytes.set(Some(size));
    }

    /// The whole answer's status and body, or how the attempt ended without one.
    async fn read(
        &self,
        answer: http::Response<hyper::body::Incoming>,
    ) -> std::result::Result<(u16, Vec<u8>), Outcome> {
        let status = answer.status().as_u16();
        let over = || {
            self.answered(status, HOOK_LIMITS.response_bytes + 1);
            Err(failed(
                HookHttpFailure::ResponseOverBound,
                "the answer's body is over 64 KiB",
            ))
        };
        if let Some(length) = answer.headers().get(CONTENT_LENGTH) {
            // One number and no list of them ("2, 2"), which hyper takes.
            let Some(length) = length.to_str().ok().and_then(|length| length.parse::<u64>().ok()) else {
                return Err(self.lost());
            };
            if length > HOOK_LIMITS.response_bytes as u64 {
                return over();
            }
        }
        let (mut arriving, mut body) = (answer.into_body(), Vec::new());
        while let Some(frame) = arriving.frame().await {
            let Ok(frame) = frame else {
                return Err(failed(HookHttpFailure::ConnectionLost, "the answer was cut off"));
            };
            // Trailers are no part of the body.
            let Ok(chunk) = frame.into_data() else {
                continue;
            };
            if body.len() + chunk.len() > HOOK_LIMITS.response_bytes {
                return over();
            }
            body.extend_from_slice(&chunk);
        }
        Ok((status, body))
    }

    fn judge(&self, status: u16, body: &[u8]) -> Outcome {
        let event = self.request.event;
        if (300..400).contains(&status) {
            return failed(
                HookHttpFailure::Redirect,
                format!("a {status} redirect; redirects are never followed"),
            );
        }
        if !is_hook_gate_event(event) {
            if (200..300).contains(&status) {
                return Ok(HookDecisionObject::default());
            }
            return failed(HookHttpFailure::HttpStatus, format!("status {status}"));
        }
        if status == 204 {
            return Ok(HookDecisionObject::default());
        }
        if status != 200 {
            return failed(
                HookHttpFailure::HttpStatus,
                format!("status {status}; a gate takes 200 or 204"),
            );
        }
        parse_hook_stdout(event, body).or_else(|unusable| match unusable.failure {
            HookCommandFailure::DecisionInvalid => {
                failed(HookHttpFailure::DecisionInvalid, format!("not a {event} decision"))
            }
            HookCommandFailure::StdoutOverBound => {
                failed(HookHttpFailure::ResponseOverBound, "the answer's body is over 64 KiB")
            }
            _ => failed(
                HookHttpFailure::ResponseInvalid,
                "the answer's body is not empty or one JSON object",
            ),
        })
    }
}

const NOT_AS_GIVEN: &str = "the request could not be made as given (a header Node refuses)";

type Message = http::Request<Full<Bytes>>;

/// The request, or `None` when it cannot be made: a header's name or value that HTTP does not take.
fn message(
    url: &Url,
    request: &HookHttpRequest,
    headers: &IndexMap<String, String>,
    signature: Option<&str>,
) -> Option<Message> {
    let mut fields = HeaderMap::new();
    let mut set = |name: &str, value: &str| {
        // Each character is one byte on the wire.
        let bytes: Option<Vec<u8>> = value.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect();
        let name = HeaderName::from_bytes(name.as_bytes()).ok()?;
        fields.insert(name, HeaderValue::from_bytes(&bytes?).ok()?);
        Some(())
    };
    for (name, value) in headers {
        set(name, value)?;
    }
    set(CONTENT_TYPE.as_str(), "application/json")?;
    set(CONTENT_LENGTH.as_str(), &request.envelope.len().to_string())?;
    set(USER_AGENT.as_str(), "Orrery-Hooks/1")?;
    set(HOOK_HTTP_DELIVERY_HEADER, &request.delivery_id)?;
    if let Some(signature) = signature {
        set(HOOK_HTTP_SIGNATURE_HEADER, signature)?;
    }
    set(HOST.as_str(), &url[Position::BeforeHost..Position::AfterPort])?;
    set(CONNECTION.as_str(), "close")?;
    let mut message = http::Request::post(Uri::try_from(&url[Position::BeforePath..Position::AfterQuery]).ok()?)
        .body(Full::new(request.envelope.clone().into()))
        .ok()?;
    *message.headers_mut() = fields;
    Some(message)
}

/// The URL's host, without the brackets of an IPv6 address.
fn host(url: &Url) -> &str {
    let host = url.host_str().unwrap_or_default();
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

fn server_name(url: &Url) -> Option<ServerName<'static>> {
    ServerName::try_from(host(url).to_owned()).ok()
}

/// Connect as Node does: each of a name's addresses in turn, one family after the other, each but the
/// last with [`NEXT_ADDRESS_AFTER`] to answer.
async fn connect(url: &Url) -> io::Result<TcpStream> {
    let port = url.port_or_known_default().unwrap_or_default();
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host(url), port)).await?.collect();
    let addresses = in_turn(found);
    let mut failed = io::Error::from(io::ErrorKind::NotFound);
    for (at, address) in addresses.iter().enumerate() {
        let attempt = TcpStream::connect(address);
        let connected = if at + 1 == addresses.len() {
            attempt.await
        } else {
            match tokio::time::timeout(NEXT_ADDRESS_AFTER, attempt).await {
                Ok(connected) => connected,
                Err(_) => Err(io::ErrorKind::TimedOut.into()),
            }
        };
        match connected {
            Ok(socket) => {
                let _ = socket.set_nodelay(true);
                return Ok(socket);
            }
            Err(error) => failed = error,
        }
    }
    Err(failed)
}

fn in_turn(found: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first = found.first().is_some_and(SocketAddr::is_ipv6);
    let (mut same, mut other) = (Vec::new(), Vec::new());
    for address in found {
        if address.is_ipv6() == first {
            same.push(address);
        } else {
            other.push(address);
        }
    }
    let (mut same, mut other) = (same.into_iter(), other.into_iter());
    let mut turns = Vec::new();
    loop {
        let pair = [same.next(), other.next()];
        if pair == [None, None] {
            return turns;
        }
        turns.extend(pair.into_iter().flatten());
    }
}

/// TLS 1.2 or later, the peer always verified.
async fn tls(ca: Option<&[CertificateDer<'static>]>) -> std::result::Result<TlsConnector, rustls::Error> {
    let roots = match ca {
        Some(ca) => {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(ca.iter().cloned());
            Arc::new(roots)
        }
        None => tokio::task::spawn_blocking(orrery_fetch::trusted_roots)
            .await
            .map_err(|_| rustls::Error::General("the trusted roots could not be read".to_owned()))?,
    };
    #[allow(deprecated, reason = "the workspace is on ring; its successor needs a C toolchain")]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_the_hmac_of_the_body() {
        // RFC 4231, test case 2.
        assert_eq!(
            hook_http_signature("Jefe", b"what do ya want for nothing?"),
            "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn addresses_are_tried_one_family_after_the_other() {
        let parse = |list: &[&str]| -> Vec<SocketAddr> { list.iter().map(|text| text.parse().unwrap()).collect() };
        let found = parse(&["[::1]:1", "[::2]:1", "[::3]:1", "127.0.0.1:1", "127.0.0.2:1"]);
        let turns = parse(&["[::1]:1", "127.0.0.1:1", "[::2]:1", "127.0.0.2:1", "[::3]:1"]);
        assert_eq!(in_turn(found), turns);
        assert_eq!(in_turn(Vec::new()), Vec::new());
    }

    fn request(url: &str) -> HookHttpRequest {
        HookHttpRequest {
            hook_id: "notify".to_owned(),
            event: HookEventName::DaemonStarted,
            delivery_id: "hd_1".to_owned(),
            on_failure: None,
            url: url.to_owned(),
            headers: IndexMap::new(),
            signing_key: None,
            allowed_urls: None,
            envelope: b"{}".to_vec(),
            timeout_seconds: 5,
        }
    }

    fn head(url: &str, headers: &[(&str, &str)]) -> Option<Message> {
        let headers = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        message(&Url::parse(url).unwrap(), &request(url), &headers, None)
    }

    #[test]
    fn the_request_names_the_host_the_path_and_the_query_but_no_fragment() {
        let message = head("https://[::1]:8443/a%20b?c=d#e", &[]).unwrap();
        assert_eq!(message.uri(), "/a%20b?c=d");
        assert_eq!(message.headers()[HOST], "[::1]:8443");
        assert_eq!(
            head("https://hooks.example/", &[]).unwrap().headers()[HOST],
            "hooks.example"
        );
    }

    #[test]
    fn a_header_that_http_does_not_take_is_refused_and_orrerys_own_win() {
        let url = "http://127.0.0.1/";
        assert!(head(url, &[("X-Token", "one\r\ntwo")]).is_none());
        assert!(head(url, &[("X-Token", "snow \u{2603}")]).is_none());
        assert!(head(url, &[("X Token", "a")]).is_none());
        let sent = head(url, &[("X-Token", "caf\u{e9}"), ("orrery-delivery", "hd_2")]).unwrap();
        assert_eq!(sent.headers()["x-token"].as_bytes(), b"caf\xe9");
        assert_eq!(sent.headers()["orrery-delivery"], "hd_1");
    }

    #[test]
    fn a_connection_lost_before_the_send_says_that_nothing_was_sent() {
        let post = Post::new(request("http://127.0.0.1/"), HookHttpOptions::default());
        let (failure, message) = post.lost().unwrap_err();
        assert_eq!(failure, HookHttpFailure::Connect);
        assert_eq!(
            message,
            "the connection failed before the request was sent; nothing was sent"
        );
        post.seen.sent.set(HookHttpSent::Unknown);
        let (failure, message) = post.lost().unwrap_err();
        assert_eq!(failure, HookHttpFailure::ConnectionLost);
        assert_eq!(message, "the connection failed before a whole answer");
    }
}
