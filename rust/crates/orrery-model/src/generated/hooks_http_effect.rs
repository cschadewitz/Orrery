//! Generated from packages/core/src/hooks/http-effect.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;

use super::hooks_events::HookEventName;

/// The kind of every hook effect.
pub const HOOK_HTTP_EFFECT_KIND: &str = "hook.http";

/// Why an `http` hook failed, by fixed code (the runner's `HookHttpFailure`):
/// - `refused`: it could not be sent as given (a timeout outside its bounds, an envelope that is not
/// deliverable or not this delivery's, a header Node refuses).
/// - `url-not-allowed`: the URL is not allowed now (`hookHttpUrlRefusal`), or a plain-http
/// connection's peer was not a loopback address.
/// - `secret`: a secret it names in a header or as its signing key could not be delivered.
/// - `intent-unrecorded`: the durable intent could not be written, so nothing was sent.
/// - `untrusted`: the hook's trust record, read again as the last thing before the request, is not
/// the one its trust check saw (revoked, re-trusted, or gone), so nothing was sent.
/// - `connect`: no connection was made; nothing was sent.
/// - `tls`: the TLS handshake failed (an untrusted or mismatched certificate included); nothing was
/// sent. Never retried over plain http.
/// - `timeout`, `cancelled`: no whole answer in time, or the daemon stopping.
/// - `connection-lost`: the connection failed after it was made, before a whole answer.
/// - `redirect`: a 3xx answer. Redirects are never followed.
/// - `http-status`: any other status this hook's event does not take.
/// - `response-over-bound`: a body over 64 KiB.
/// - `response-invalid`: a gate's 200 body that is not empty or one JSON object.
/// - `decision-invalid`: one JSON object the event's decision schema refuses.
pub const HOOK_HTTP_FAILURES: &[&str] = &[
    "refused",
    "url-not-allowed",
    "secret",
    "intent-unrecorded",
    "untrusted",
    "connect",
    "tls",
    "timeout",
    "cancelled",
    "connection-lost",
    "redirect",
    "http-status",
    "response-over-bound",
    "response-invalid",
    "decision-invalid",
];

/// The intent: which delivery, which attempt, which hook and event, and the body's digest and size.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookHttpEffectIntent {
    pub effect_id: String,
    pub delivery_id: String,
    pub attempt: i64,
    pub hook_ref: String,
    pub event: HookEventName,
    /// `sha256:` of the exact body sent.
    pub body_digest: String,
    pub body_bytes: i64,
    pub created_at: String,
}

impl Serialize for HookHttpEffectIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("kind", "hook.http")?;
        map.serialize_entry("deliveryId", &self.delivery_id)?;
        map.serialize_entry("attempt", &self.attempt)?;
        map.serialize_entry("hookRef", &self.hook_ref)?;
        map.serialize_entry("event", &self.event)?;
        map.serialize_entry("bodyDigest", &self.body_digest)?;
        map.serialize_entry("bodyBytes", &self.body_bytes)?;
        map.serialize_entry("createdAt", &self.created_at)?;
        map.end()
    }
}

impl HookHttpEffectIntent {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "hook.http";
}

/// The outcome of one attempt:
/// - `success`: a whole answer the event takes.
/// - `failed`: a whole answer it does not take, or nothing was sent after all (`connect`, `tls`, a
/// plain-http peer that was not loopback, a timeout before connecting).
/// - `uncertain`: the request may have reached the receiver and no whole answer came back (a lost
/// connection, a timeout after connecting, or the daemon stopped between the intent and its
/// outcome, recorded by recovery as `interrupted`). Never success; the delivery's next attempt,
/// under the same `Orrery-Delivery` id, is its only reconciliation.
/// - `held`: kept for the outbox's shape; hooks never write it. Every refusal that can come before
/// the request (the URL, a secret) is made before the intent, so it leaves no effect at all.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookHttpEffectOutcome {
    pub effect_id: String,
    pub outcome: HookHttpEffectOutcomeOutcome,
    pub reason: Option<HookHttpEffectOutcomeReason>,
    /// The answer's status, when a whole one came.
    pub http_status: Option<i64>,
    /// The answer body's size in bytes, as read (at most one byte past the bound).
    pub response_bytes: Option<i64>,
    pub at: String,
}

impl Serialize for HookHttpEffectOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("v", &1)?;
        map.serialize_entry("effectId", &self.effect_id)?;
        map.serialize_entry("kind", "hook.http")?;
        map.serialize_entry("outcome", &self.outcome)?;
        if let Some(value) = &self.reason {
            map.serialize_entry("reason", value)?;
        }
        if let Some(value) = &self.http_status {
            map.serialize_entry("httpStatus", value)?;
        }
        if let Some(value) = &self.response_bytes {
            map.serialize_entry("responseBytes", value)?;
        }
        map.serialize_entry("at", &self.at)?;
        map.end()
    }
}

impl HookHttpEffectOutcome {
    pub const V: i64 = 1;
    pub const KIND: &'static str = "hook.http";
}

impl HookHttpEffectOutcome {
    /// The fields without a default. The others have theirs.
    pub fn new(effect_id: String, outcome: HookHttpEffectOutcomeOutcome, at: String) -> Self {
        Self {
            effect_id,
            outcome,
            reason: None,
            http_status: None,
            response_bytes: None,
            at,
        }
    }
}

orrery_schema::string_enum! {
    pub enum HookHttpEffectOutcomeOutcome {
        Success = "success",
        Failed = "failed",
        Uncertain = "uncertain",
        Held = "held",
    }
}

orrery_schema::string_enum! {
    pub enum HookHttpEffectOutcomeReason {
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
        Interrupted = "interrupted",
    }
}

/// `DeliveryId`
pub static DELIVERY_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1953);
/// `Attempt`
pub static ATTEMPT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1954);
/// `Iso`
pub static ISO_SCHEMA: Schema = Schema::at(&super::GRAPH, 1955);
/// `HookHttpEffectIntentSchema`
pub static HOOK_HTTP_EFFECT_INTENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1960);
/// `HookHttpEffectOutcomeSchema`
pub static HOOK_HTTP_EFFECT_OUTCOME_SCHEMA: Schema = Schema::at(&super::GRAPH, 1967);
orrery_schema::parsed!(HookHttpEffectIntent, HOOK_HTTP_EFFECT_INTENT_SCHEMA);
orrery_schema::parsed!(HookHttpEffectOutcome, HOOK_HTTP_EFFECT_OUTCOME_SCHEMA);
