//! The `apns-direct` push provider (#475): the daemon signs its own provider token and calls
//! APNs over HTTP/2, for a host that holds its own APNs key. The relay adapter is the default
//! path; this one keeps the key on the daemon's host instead of in the relay Worker. It sends to
//! APNs only: an FCM address (#1848) is answered `provider-not-configured`, since FCM goes through
//! the relay.
//!
//! What goes on the wire is the one fixed payload from `render_push_payload`. The provider token is
//! an ES256 JWT (`kid` the key id, `iss` the team id, `iat` now), reused for fifty minutes:
//! Apple refuses one older than an hour and throttles one refreshed more often than every twenty.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use http::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use http::{Method, Request};
use http_body_util::{BodyExt, Full};
use orrery_base::{Clock, OrreryError, Result, json, system_clock};
use orrery_js::buffer::to_base64url;
use orrery_js::regexp;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::DecodePrivateKey;
use rustls::pki_types::PrivateKeyDer;
use rustls::pki_types::pem::PemObject;
use tokio::time::timeout;

use super::provider::{PushAddress, PushProvider, PushSend, PushSendResult, render_push_payload, retry_after_ms};
use crate::http_client::{Http2Session, Trust};
use orrery_protocol::{MobilePushEnvironment, MobilePushErrorClass};

/// `APNS_ORIGINS`.
pub fn apns_origin(environment: MobilePushEnvironment) -> &'static str {
    match environment {
        MobilePushEnvironment::Production => "https://api.push.apple.com",
        MobilePushEnvironment::Sandbox => "https://api.sandbox.push.apple.com",
    }
}

/// A provider token is reused this long, well inside APNs' one hour.
pub const APNS_TOKEN_TTL_MS: i64 = 50 * 60_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_ANSWER_BYTES: usize = 4096;

/// Whether an APNs reason says this device token will never work again. `DeviceTokenNotForTopic`
/// is not one: a wrong configured topic gives it for every token, so it keeps the address (#1848).
fn dead_token(reason: Option<&str>) -> bool {
    matches!(reason, Some("BadDeviceToken" | "Unregistered"))
}

/// Whether an APNs reason says the provider token itself was refused: sign a new one.
fn stale_jwt(reason: Option<&str>) -> bool {
    matches!(reason, Some("ExpiredProviderToken" | "InvalidProviderToken"))
}

pub struct ApnsDirectOptions {
    /// The `.p8` auth key's PEM (PKCS#8, P-256).
    pub key: String,
    pub key_id: String,
    pub team_id: String,
    /// The app's bundle id, sent as `apns-topic`.
    pub topic: String,
    /// Test seam: the origin per environment. Default [`apns_origin`].
    pub origins: HashMap<MobilePushEnvironment, String>,
    /// Test seam: the authorities the connection trusts. Default the machine's.
    pub trust: Trust,
    pub clock: Rc<dyn Clock>,
    pub timeout: Duration,
}

impl ApnsDirectOptions {
    pub fn new(key: &str, key_id: &str, team_id: &str, topic: &str) -> Self {
        ApnsDirectOptions {
            key: key.to_owned(),
            key_id: key_id.to_owned(),
            team_id: team_id.to_owned(),
            topic: topic.to_owned(),
            origins: HashMap::new(),
            trust: Trust::default_roots(),
            clock: system_clock(),
            timeout: REQUEST_TIMEOUT,
        }
    }
}

/// An ES256 provider token for APNs: header `{ alg, kid }`, claims `{ iss, iat }`.
pub fn apns_provider_token(key: &SigningKey, key_id: &str, team_id: &str, at_ms: i64) -> String {
    let part = |value| to_base64url(orrery_js::json::stringify(&value).as_bytes());
    let header = part(json!({ "alg": "ES256", "kid": key_id }));
    let claims = part(json!({ "iss": team_id, "iat": at_ms.div_euclid(1000) }));
    let input = format!("{header}.{claims}");
    // JWS wants the raw r||s signature, not DER.
    let signature: Signature = key.sign(input.as_bytes());
    format!("{input}.{}", to_base64url(&signature.to_bytes()))
}

/// The provider answer for an APNs status and `reason`.
pub fn apns_result(status: u16, reason: Option<&str>, retry_after_ms: Option<f64>) -> PushSendResult {
    match status {
        200 => PushSendResult::Accepted,
        410 => PushSendResult::Unregistered,
        400 if dead_token(reason) => PushSendResult::Unregistered,
        400 if reason == Some("DeviceTokenNotForTopic") => PushSendResult::rejected_config(retry_after_ms),
        429 => PushSendResult::retry(MobilePushErrorClass::RateLimited, retry_after_ms),
        // A 5xx, a refused provider token, or anything else: held back and tried again until the
        // alert expires, and reported in health as a server error.
        _ => PushSendResult::retry(MobilePushErrorClass::Server, retry_after_ms),
    }
}

/// `createPrivateKey` for a P-256 key: PKCS#8, or the older SEC1 form. As there, the file may hold other
/// things beside the key: a byte order mark, the curve's parameters, a remark.
fn parse_key(pem: &str) -> Option<SigningKey> {
    let pem = pem.trim_start_matches('\u{feff}');
    match PrivateKeyDer::from_pem_slice(pem.as_bytes()).ok()? {
        PrivateKeyDer::Pkcs8(key) => SigningKey::from_pkcs8_der(key.secret_pkcs8_der()).ok(),
        PrivateKeyDer::Sec1(key) => {
            let key = p256::SecretKey::from_sec1_der(key.secret_sec1_der()).ok()?;
            Some(SigningKey::from(key))
        }
        _ => None,
    }
}

struct Answer {
    status: u16,
    reason: Option<String>,
    retry_after_ms: Option<f64>,
}

struct ProviderToken {
    value: String,
    at: i64,
}

pub struct ApnsDirectProvider {
    key: SigningKey,
    options: ApnsDirectOptions,
    sessions: RefCell<HashMap<String, Http2Session>>,
    token: RefCell<Option<ProviderToken>>,
}

impl ApnsDirectProvider {
    pub fn new(mut options: ApnsDirectOptions) -> Result<Self> {
        let key = parse_key(&std::mem::take(&mut options.key))
            .ok_or_else(|| OrreryError::plain("an APNs key is a P-256 EC private key"))?;
        Ok(ApnsDirectProvider {
            key,
            options,
            sessions: RefCell::default(),
            token: RefCell::default(),
        })
    }

    /// The cached provider token, signed again once it is fifty minutes old.
    pub fn provider_token(&self) -> String {
        let now = self.options.clock.now();
        let mut held = self.token.borrow_mut();
        if let Some(token) = &*held
            && now - token.at < APNS_TOKEN_TTL_MS
            && now >= token.at
        {
            return token.value.clone();
        }
        let value = apns_provider_token(&self.key, &self.options.key_id, &self.options.team_id, now);
        *held = Some(ProviderToken {
            value: value.clone(),
            at: now,
        });
        value
    }

    async fn session(&self, origin: &str) -> Result<Http2Session> {
        if let Some(open) = self.sessions.borrow().get(origin)
            && open.is_open()
        {
            return Ok(open.clone());
        }
        let session = Http2Session::connect(origin, &self.options.trust).await?;
        self.sessions.borrow_mut().insert(origin.to_owned(), session.clone());
        Ok(session)
    }

    async fn post(&self, origin: &str, request: Request<Full<Bytes>>) -> Result<Answer> {
        let response = timeout(self.options.timeout, async {
            self.session(origin).await?.send(request).await
        });
        let late = |_| OrreryError::plain("APNs did not answer in time");
        let response = response.await.map_err(late)??;
        let (head, mut body) = response.into_parts();
        let after = head.headers.get(RETRY_AFTER).and_then(|value| value.to_str().ok());
        let (mut bytes, mut size) = (BytesMut::new(), 0);
        while let Some(frame) = timeout(self.options.timeout, body.frame()).await.map_err(late)? {
            let frame = frame.map_err(OrreryError::foreign)?;
            if let Some(chunk) = frame.data_ref() {
                size += chunk.len();
                if size <= MAX_ANSWER_BYTES {
                    bytes.extend_from_slice(chunk);
                }
            }
        }
        // A 200 has no body; anything unreadable carries no reason.
        let parsed = orrery_js::json::parse_slice(&bytes).ok();
        let reason = parsed.as_ref().and_then(|parsed| parsed.get("reason")?.as_str());
        Ok(Answer {
            status: head.status.as_u16(),
            reason: reason
                .filter(|reason| regexp!("^[A-Za-z]{1,64}$").test(reason))
                .map(str::to_owned),
            retry_after_ms: retry_after_ms(after),
        })
    }

    /// Close every open connection.
    pub fn close(&self) {
        self.sessions.borrow_mut().clear();
    }
}

#[async_trait(?Send)]
impl PushProvider for ApnsDirectProvider {
    fn name(&self) -> &'static str {
        "apns-direct"
    }

    async fn send(&self, request: &PushSend) -> Result<PushSendResult> {
        // An FCM address (#1848) never goes to APNs: this provider holds no Firebase key, so the
        // outbox hears that the device's service is not set up here and reports it in health.
        let PushAddress::Apns { token, environment, .. } = &request.address else {
            return Ok(PushSendResult::not_configured(None));
        };
        let payload = orrery_js::json::stringify(&render_push_payload(request)?);
        let own = self.options.origins.get(environment);
        let origin = own.map_or(apns_origin(*environment), String::as_str);
        // Never hand APNs an alert that has already expired.
        let expires = orrery_js::date::parse(&request.expires_at).filter(|at| *at > self.options.clock.now());
        let Some(expires) = expires else {
            return Ok(PushSendResult::Expired);
        };
        let network = PushSendResult::retry(MobilePushErrorClass::Network, None);
        if !regexp!("^[0-9a-fA-F]{64,200}$").test(token) {
            return Ok(network);
        }
        let post = Request::builder()
            .method(Method::POST)
            .uri(format!("/3/device/{token}"))
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, format!("bearer {}", self.provider_token()))
            .header("apns-topic", &self.options.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", expires.div_euclid(1000).max(0))
            .header(
                "apns-collapse-id",
                orrery_js::string::slice(&request.collapse_key, 0, Some(64)),
            )
            .body(Full::new(Bytes::from(payload)));
        let Ok(post) = post else { return Ok(network) };
        let Ok(answer) = self.post(origin, post).await else {
            return Ok(network);
        };
        if stale_jwt(answer.reason.as_deref()) {
            *self.token.borrow_mut() = None;
        }
        Ok(apns_result(
            answer.status,
            answer.reason.as_deref(),
            answer.retry_after_ms,
        ))
    }
}
