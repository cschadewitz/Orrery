//! The `relay` push provider (#475): HTTPS to the push-only relay Worker
//! (`tools/deploy/push-relay`), which holds the APNs key and signs for the daemon. The daemon
//! holds only its relay credential, a bearer token the operator puts in a file.
//!
//! The request names a fixed template by id (`attention-waiting` or `attention-failed`) and carries
//! its numbers, never text: `{ token, environment, template, count, badge, collapseKey, expiresAt,
//! hint }`. The Worker renders the same fixed payload the daemon would and refuses anything else.
//! Its answer is an HTTP status the provider maps as `push_result_for_status` does: 2xx accepted,
//! 410 unregistered, 429 rate limited, anything else a server error to retry. A 503 whose body says
//! `provider-not-configured` (no key for that service) or `provider-rejected` (the service refused
//! the relay's own project or credentials, never the token) is that retry with the reason, for
//! health: the address is kept either way. A 422 whose body says `expired` (the alert expired
//! while the relay was rate limiting or minting its provider token, and was not sent) is
//! `expired`. The answer's body is read as a stream of at most 1 KiB; a longer one is cancelled
//! unread and retried as a server error, whatever its status.
//!
//! An FCM address (#1848) goes to the same relay, the same path and the same credential, with
//! `provider: "fcm"` and no `environment`; the Worker sends it to Firebase Cloud Messaging with
//! its own service account. An APNs request carries no `provider`, exactly as before, so a relay
//! that predates FCM serves an iPhone unchanged and refuses an FCM request with 400.

use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortSignal, OrreryError, Result};
use orrery_fetch::{Body, Fetch, HttpFetch, Redirect, Request, Url};
use orrery_js::regexp;
use serde::Serialize;

use super::provider::{
    PushAddress, PushProvider, PushSend, PushSendResult, push_result_for_status, render_push_payload, retry_after_ms,
};
use orrery_protocol::{MobilePushEnvironment, MobilePushErrorClass, MobilePushPayload};

/// The relay's one path.
pub const RELAY_PUSH_PATH: &str = "/v1/push";
/// The template id the relay renders as `ATTENTION_WAITING` with the count.
pub const RELAY_TEMPLATE_ATTENTION: &str = "attention-waiting";
/// The template id the relay renders as `ATTENTION_FAILED`, with no count and a badge of 0.
pub const RELAY_TEMPLATE_FAILED: &str = "attention-failed";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// The relay's typed answer, with 503, when it has no key for the request's push service.
pub const RELAY_PROVIDER_NOT_CONFIGURED: &str = "provider-not-configured";
/// The relay's typed answer, with 503, when the push service refused the relay's own setup.
pub const RELAY_PROVIDER_REJECTED: &str = "provider-rejected";
/// The relay's typed answer, with 422, when the alert expired before the provider call.
pub const RELAY_EXPIRED: &str = "expired";
/// The most of a relay answer's body that is read; a longer one is cancelled.
pub const RELAY_MAX_ANSWER_BYTES: usize = 1024;

/// `RELAY_CREDENTIAL`: what the Worker's token index accepts.
pub fn is_relay_credential(text: &str) -> bool {
    regexp!("^[A-Za-z0-9_-]{32,256}$").test(text)
}

/// What the daemon sends the relay for one alert. Exactly these members.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPushRequest {
    /// `fcm`, or absent for an APNs address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<&'static str>,
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<MobilePushEnvironment>,
    pub template: &'static str,
    /// The waiting count; 0 for `attention-failed`.
    pub count: i64,
    pub badge: i64,
    pub collapse_key: String,
    pub expires_at: String,
    pub hint: String,
}

pub struct RelayPushOptions {
    /// The relay's base URL; `https:` (plain `http:` only to a loopback address, for tests).
    pub url: String,
    /// This daemon's relay credential.
    pub credential: String,
    pub timeout: Duration,
    pub fetch: Rc<dyn Fetch>,
}

impl RelayPushOptions {
    pub fn new(url: &str, credential: &str) -> Self {
        RelayPushOptions {
            url: url.to_owned(),
            credential: credential.to_owned(),
            timeout: REQUEST_TIMEOUT,
            fetch: Rc::new(HttpFetch::new()),
        }
    }
}

fn loopback(host: &str) -> bool {
    host == "localhost" || host == "[::1]" || regexp!(r"^127\.\d+\.\d+\.\d+$").test(host)
}

/// The body for `request`, from the payload the daemon has already checked.
pub fn relay_push_request(request: &PushSend) -> Result<RelayPushRequest> {
    let payload = render_push_payload(request)?;
    let (template, count) = match &payload {
        MobilePushPayload::MobilePushWaitingPayload(payload) => (
            RELAY_TEMPLATE_ATTENTION,
            orrery_js::number::from_string(&payload.aps.alert.loc_args.0) as i64,
        ),
        MobilePushPayload::MobilePushFailedPayload(_) => (RELAY_TEMPLATE_FAILED, 0),
    };
    // The topic is never sent: the relay uses its own, so a daemon cannot aim at another app.
    let (provider, token, environment) = match &request.address {
        PushAddress::Fcm { token, .. } => (Some("fcm"), token, None),
        PushAddress::Apns { token, environment, .. } => (None, token, Some(*environment)),
    };
    Ok(RelayPushRequest {
        provider,
        token: token.clone(),
        environment,
        template,
        count,
        badge: payload.badge(),
        collapse_key: request.collapse_key.clone(),
        expires_at: request.expires_at.clone(),
        hint: payload.into_hint(),
    })
}

enum BoundedBody {
    TooLarge,
    /// The whole body, or none when it could not be read.
    Read(Option<Vec<u8>>),
}

/// A relay answer's body, read as a stream and never past `limit` bytes. Dropping the body
/// cancels the rest of it.
async fn read_bounded_body(declared: Option<&str>, mut body: Body, limit: usize) -> BoundedBody {
    let declared = declared.map_or(0.0, orrery_js::number::from_string);
    if declared.is_finite() && declared > limit as f64 {
        return BoundedBody::TooLarge;
    }
    let mut bytes = Vec::new();
    loop {
        match body.read().await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() > limit => return BoundedBody::TooLarge,
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
            Ok(None) => return BoundedBody::Read(Some(bytes)),
            Err(_) => return BoundedBody::Read(None),
        }
    }
}

/// The typed status in a relay answer's body, if it has one.
fn typed_status(body: Option<&Vec<u8>>) -> Option<String> {
    let text = orrery_js::buffer::decode_utf8(body.filter(|body| !body.is_empty())?);
    let parsed = orrery_js::json::parse(&text).ok()?;
    Some(parsed.get("status")?.as_str()?.to_owned())
}

pub struct RelayPushProvider {
    endpoint: Url,
    credential: String,
    timeout: Duration,
    fetch: Rc<dyn Fetch>,
}

impl RelayPushProvider {
    pub fn new(options: RelayPushOptions) -> Result<Self> {
        let base = Url::parse(&options.url).map_err(|_| OrreryError::plain("Invalid URL"))?;
        let plain_loopback = base.scheme() == "http" && base.host_str().is_some_and(loopback);
        if base.scheme() != "https" && !plain_loopback {
            return Err(OrreryError::plain("the push relay URL must be https"));
        }
        if !base.username().is_empty() || base.password().is_some_and(|password| !password.is_empty()) {
            return Err(OrreryError::plain(
                "the push relay URL must not hold a user or password",
            ));
        }
        if !is_relay_credential(&options.credential) {
            return Err(OrreryError::plain("the push relay credential is not a relay token"));
        }
        let endpoint = base
            .join(RELAY_PUSH_PATH)
            .map_err(|_| OrreryError::plain("Invalid URL"))?;
        Ok(RelayPushProvider {
            endpoint,
            credential: options.credential,
            timeout: options.timeout,
            fetch: options.fetch,
        })
    }

    async fn post(&self, body: String) -> Result<(u16, Option<f64>, BoundedBody)> {
        let request = Request::new("POST", self.endpoint.clone())
            .header("authorization", format!("Bearer {}", self.credential))
            .header("content-type", "application/json")
            .body(body)
            // The credential goes nowhere else.
            .redirect(Redirect::Error)
            .signal(AbortSignal::timeout(self.timeout));
        let response = self.fetch.fetch(request).await?;
        let after = retry_after_ms(response.headers.get("retry-after").as_deref());
        // Read for meaning only on a 503 or a 422, and only for the relay's typed answers. Nothing
        // in it is logged or kept. The status came, so a body that stops half way is only unread.
        let declared = response.headers.get("content-length");
        let body = read_bounded_body(declared.as_deref(), response.body, RELAY_MAX_ANSWER_BYTES).await;
        Ok((response.status, after, body))
    }
}

#[async_trait(?Send)]
impl PushProvider for RelayPushProvider {
    fn name(&self) -> &'static str {
        "relay"
    }

    async fn send(&self, request: &PushSend) -> Result<PushSendResult> {
        let body = orrery_js::json::stringify(&relay_push_request(request)?);
        let Ok((status, retry_after_ms, body)) = self.post(body).await else {
            return Ok(PushSendResult::retry(MobilePushErrorClass::Network, None));
        };
        let bytes = match body {
            // Not the relay's answer, whatever its status: never read as one, and never as unregistered.
            BoundedBody::TooLarge => return Ok(PushSendResult::retry(MobilePushErrorClass::Server, retry_after_ms)),
            BoundedBody::Read(bytes) => bytes,
        };
        let typed = || typed_status(bytes.as_ref());
        if status == 503 {
            match typed().as_deref() {
                Some(RELAY_PROVIDER_NOT_CONFIGURED) => return Ok(PushSendResult::not_configured(retry_after_ms)),
                Some(RELAY_PROVIDER_REJECTED) => return Ok(PushSendResult::rejected_config(retry_after_ms)),
                _ => {}
            }
        }
        if status == 422 && typed().as_deref() == Some(RELAY_EXPIRED) {
            return Ok(PushSendResult::Expired);
        }
        Ok(push_result_for_status(status, retry_after_ms))
    }
}
