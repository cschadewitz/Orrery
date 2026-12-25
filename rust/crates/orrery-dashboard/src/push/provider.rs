//! The push provider seam (#475): what the attention outbox hands a provider, and the three
//! answers a provider may give. The outbox never builds a provider's wire format and a provider
//! never chooses what an alert says: it receives the one fixed payload, already rendered and
//! validated, and an address.
//!
//! Adapters: `fake` (tests), `relay` and `apns-direct`, picked by the config's `mobile.push`. The
//! interface is also the seam another platform arrives through: an address names its push service
//! (`apns` or `fcm`, #1848), and a provider sends each address to its own service or answers that
//! it cannot (`provider-not-configured`).

use async_trait::async_trait;
use orrery_base::{OrreryError, Result};

use crate::wire::mobile_push::{
    MobilePushEnvironment, MobilePushErrorClass, MobilePushErrorReason, MobilePushFcmData, MobilePushPayload,
    MobilePushProvider, MobilePushTemplate, mobile_push_fcm_data, mobile_push_payload,
};

/// Where an alert goes: an enrollment's registered address, as `device-push.json` holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushAddress {
    Apns {
        token: String,
        environment: MobilePushEnvironment,
        topic: String,
    },
    Fcm {
        token: String,
        topic: String,
    },
}

/// The push service `address` belongs to.
pub fn push_provider_of(address: &PushAddress) -> MobilePushProvider {
    match address {
        PushAddress::Fcm { .. } => MobilePushProvider::Fcm,
        PushAddress::Apns { .. } => MobilePushProvider::Apns,
    }
}

/// What an alert says: `attention-waiting` with how many things wait (one or more), or
/// `attention-failed` when the alert is only for a failed run and nothing waits on an answer.
/// Both carry the random hint id of this alert and nothing else.
pub type AttentionTemplate = MobilePushTemplate;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushSend {
    pub address: PushAddress,
    pub template: AttentionTemplate,
    /// The waiting count for `attention-waiting`, 0 for `attention-failed`; must match the template.
    pub badge: i64,
    /// The same for every alert, so a later alert replaces an earlier one on the device.
    pub collapse_key: String,
    /// After this the provider should drop the alert rather than deliver it late (ISO).
    pub expires_at: String,
}

/// A provider's answer.
#[derive(Clone, Debug, PartialEq)]
pub enum PushSendResult {
    Accepted,
    /// The error class (never `unregistered`) and, for a provider that said when, how long to wait.
    Retry {
        error_class: MobilePushErrorClass,
        retry_after_ms: Option<f64>,
        /// `provider-not-configured`: nothing can reach this address's service until it is set up.
        /// `provider-rejected-config`: the service refused the sender's own setup, not the address.
        reason: Option<MobilePushErrorReason>,
    },
    /// The address will never work again: the outbox deletes it.
    Unregistered,
    /// The alert's `expires_at` passed before it could be handed to the push service, so nothing
    /// was sent: the address is kept, nothing counts as a failure, and the entries whose expiry
    /// the alert carried end as expired.
    Expired,
}

impl PushSendResult {
    pub(crate) fn retry(error_class: MobilePushErrorClass, retry_after_ms: Option<f64>) -> Self {
        PushSendResult::Retry {
            error_class,
            retry_after_ms,
            reason: None,
        }
    }

    /// `PUSH_PROVIDER_NOT_CONFIGURED`: the address's push service has no key at this provider.
    pub fn not_configured(retry_after_ms: Option<f64>) -> Self {
        PushSendResult::Retry {
            error_class: MobilePushErrorClass::Server,
            retry_after_ms,
            reason: Some(MobilePushErrorReason::ProviderNotConfigured),
        }
    }

    /// `PUSH_PROVIDER_REJECTED_CONFIG`: the push service refused the sender's own project,
    /// credentials or topic. The address may be fine, so it is kept and retried on the backoff
    /// until the operator fixes it.
    pub fn rejected_config(retry_after_ms: Option<f64>) -> Self {
        PushSendResult::Retry {
            error_class: MobilePushErrorClass::Server,
            retry_after_ms,
            reason: Some(MobilePushErrorReason::ProviderRejectedConfig),
        }
    }
}

#[async_trait(?Send)]
pub trait PushProvider {
    /// A short name for logs and health: `fake`, `relay`, `apns-direct`.
    fn name(&self) -> &'static str;
    /// Send one alert. An error is read as `retry` with the class `network`.
    async fn send(&self, request: &PushSend) -> Result<PushSendResult>;
}

/// The payload an adapter puts on the wire for `request`: the fixed template, checked once more
/// against the strict schema here, so no adapter can send anything else. A badge that does not
/// match the template is refused.
pub fn render_push_payload(request: &PushSend) -> Result<MobilePushPayload> {
    let payload = mobile_push_payload(&request.template)?;
    if payload.aps.badge != request.badge {
        return Err(OrreryError::plain("push badge does not match the alert template"));
    }
    Ok(payload)
}

/// What an FCM message carries for `request` (#1848): the same fixed payload, checked the same
/// way, flattened to FCM's string map and checked again against its own strict schema.
pub fn render_fcm_data(request: &PushSend) -> Result<MobilePushFcmData> {
    mobile_push_fcm_data(&render_push_payload(request)?)
}

/// The answer a provider should give for an HTTP status from its upstream.
pub fn push_result_for_status(status: u16, retry_after_ms: Option<f64>) -> PushSendResult {
    match status {
        200..300 => PushSendResult::Accepted,
        410 => PushSendResult::Unregistered,
        429 => PushSendResult::retry(MobilePushErrorClass::RateLimited, retry_after_ms),
        _ => PushSendResult::retry(MobilePushErrorClass::Server, retry_after_ms),
    }
}

/// `Retry-After` in seconds, as milliseconds and at most an hour. A date or a nonsense value is none.
pub(crate) fn retry_after_ms(header: Option<&str>) -> Option<f64> {
    let seconds = orrery_js::number::from_string(header?);
    (seconds.is_finite() && seconds > 0.0).then(|| seconds.min(3600.0) * 1000.0)
}
