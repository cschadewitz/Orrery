//! Generated from packages/protocol/src/mobile-push.ts by rust/schema-export. Do not edit.

use orrery_js::regexp::RegExp;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;
use std::sync::LazyLock;

pub const MOBILE_PUSH_REGISTER_METHOD: &str = "mobile.pushRegister";

pub const MOBILE_PUSH_UNREGISTER_METHOD: &str = "mobile.pushUnregister";

/// The device-audience methods that change something: they write the push address file only.
pub const MOBILE_PUSH_METHODS: &[&str] = &["mobile.pushRegister", "mobile.pushUnregister"];

/// The localization key of an alert that something waits on an answer; its one argument is the
/// count. The phone's strings file words it; the daemon sends no words.
pub const MOBILE_PUSH_LOC_KEY: &str = "ATTENTION_WAITING";

/// The localization key of an alert for a failed run when nothing waits on an answer. It takes no
/// argument: there is no count to announce.
pub const MOBILE_PUSH_FAILED_LOC_KEY: &str = "ATTENTION_FAILED";

/// The notification category. It declares no actions, so nothing on a lock screen or Watch can act.
pub const MOBILE_PUSH_CATEGORY: &str = "ORRERY_ATTENTION";

/// Every alert is in one notification thread.
pub const MOBILE_PUSH_THREAD_ID: &str = "attention";

/// Every alert replaces the one before it on the device.
pub const MOBILE_PUSH_COLLAPSE_KEY: &str = "orrery-attention";

/// An APNs device token: hex, as the platform hands it to the app.
pub static APNS_DEVICE_TOKEN: LazyLock<&RegExp> = LazyLock::new(|| orrery_js::regexp!(r"^[0-9a-fA-F]{64,200}$", ""));

/// A Firebase Cloud Messaging registration token (#1848). Firebase documents no fixed length or
/// alphabet, so this is deliberately narrow around what tokens are: an instance id, a colon, and
/// a base64url body, about 150 to 200 characters today. Base64url and `:` only (no whitespace,
/// quotes, slashes or anything that could change a URL or a JSON string), 100 to 1024 characters.
/// A longer token than Firebase hands out today still fits; anything else is refused.
pub static FCM_REGISTRATION_TOKEN: LazyLock<&RegExp> =
    LazyLock::new(|| orrery_js::regexp!(r"^[A-Za-z0-9_:-]{100,1024}$", ""));

orrery_schema::string_enum! {
    pub enum MobilePushEnvironment {
        Sandbox = "sandbox",
        Production = "production",
    }
}

orrery_schema::string_enum! {
    /// Which push service an address belongs to (#1848): `apns` for an iPhone, `fcm` (Firebase Cloud
    /// Messaging) for an Android phone. Both go through the same outbox and the same relay.
    pub enum MobilePushProvider {
        Apns = "apns",
        Fcm = "fcm",
    }
}

/// An APNs address. `provider` may be left out: a register without it is APNs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePushApnsRegisterParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<MobilePushApnsRegisterParamsProvider>,
    pub token: String,
    pub environment: MobilePushEnvironment,
    pub topic: String,
}

impl MobilePushApnsRegisterParams {
    /// The fields without a default. The others have theirs.
    pub fn new(token: String, environment: MobilePushEnvironment, topic: String) -> Self {
        Self {
            provider: None,
            token,
            environment,
            topic,
        }
    }
}

/// An FCM address: the registration token and the app's application id. FCM has no sandbox, so
/// there is no `environment`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobilePushFcmRegisterParams {
    pub token: String,
    pub topic: String,
}

impl Serialize for MobilePushFcmRegisterParams {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "fcm")?;
        map.serialize_entry("token", &self.token)?;
        map.serialize_entry("topic", &self.topic)?;
        map.end()
    }
}

impl MobilePushFcmRegisterParams {
    pub const PROVIDER: &'static str = "fcm";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobilePushRegisterParams {
    MobilePushApnsRegisterParams(MobilePushApnsRegisterParams),
    MobilePushFcmRegisterParams(MobilePushFcmRegisterParams),
}

impl<'de> Deserialize<'de> for MobilePushRegisterParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["provider", "token", "environment", "topic"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MobilePushApnsRegisterParams(inner));
        }
        if types::only(&value, &["provider", "token", "topic"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MobilePushFcmRegisterParams(inner));
        }
        Err(types::no_variant("MobilePushRegisterParams"))
    }
}

impl From<MobilePushApnsRegisterParams> for MobilePushRegisterParams {
    fn from(value: MobilePushApnsRegisterParams) -> Self {
        Self::MobilePushApnsRegisterParams(value)
    }
}

impl From<MobilePushFcmRegisterParams> for MobilePushRegisterParams {
    fn from(value: MobilePushFcmRegisterParams) -> Self {
        Self::MobilePushFcmRegisterParams(value)
    }
}

/// The token is not repeated back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct MobilePushRegisterResult {}

impl Serialize for MobilePushRegisterResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("registered", &true)?;
        map.end()
    }
}

impl MobilePushRegisterResult {
    pub const REGISTERED: bool = true;
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePushUnregisterParams {}

/// `unregistered` is false when there was no address to remove.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePushUnregisterResult {
    pub unregistered: bool,
}

/// `ATTENTION_WAITING`: one or more things wait on an answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePushWaitingPayload {
    pub aps: MobilePushWaitingPayloadAps,
    pub h: String,
}

/// `ATTENTION_FAILED`: a run failed and nothing waits on an answer. No count, badge cleared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MobilePushFailedPayload {
    pub aps: MobilePushFailedPayloadAps,
    pub h: String,
}

/// The only payloads an alert may carry. Strict at every level: a payload with any other member
/// is refused before it is sent, so a field added by mistake cannot leave the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobilePushPayload {
    MobilePushWaitingPayload(MobilePushWaitingPayload),
    MobilePushFailedPayload(MobilePushFailedPayload),
}

impl<'de> Deserialize<'de> for MobilePushPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["aps", "h"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MobilePushWaitingPayload(inner));
        }
        if types::only(&value, &["aps", "h"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::MobilePushFailedPayload(inner));
        }
        Err(types::no_variant("MobilePushPayload"))
    }
}

impl From<MobilePushWaitingPayload> for MobilePushPayload {
    fn from(value: MobilePushWaitingPayload) -> Self {
        Self::MobilePushWaitingPayload(value)
    }
}

impl From<MobilePushFailedPayload> for MobilePushPayload {
    fn from(value: MobilePushFailedPayload) -> Self {
        Self::MobilePushFailedPayload(value)
    }
}

/// The data of an FCM message (#1848): the fixed payload's fields, flattened to the string map FCM
/// data messages carry. Nothing else: no `notification` block (the Android app renders the fixed
/// text itself from `locKey`), no host, run or question. `count` is present only for
/// `ATTENTION_WAITING`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobilePushFcmWaitingData {
    pub count: String,
    pub badge: String,
    pub h: String,
}

impl Serialize for MobilePushFcmWaitingData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("locKey", "ATTENTION_WAITING")?;
        map.serialize_entry("count", &self.count)?;
        map.serialize_entry("badge", &self.badge)?;
        map.serialize_entry("threadId", "attention")?;
        map.serialize_entry("category", "ORRERY_ATTENTION")?;
        map.serialize_entry("h", &self.h)?;
        map.end()
    }
}

impl MobilePushFcmWaitingData {
    pub const LOC_KEY: &'static str = "ATTENTION_WAITING";
    pub const THREAD_ID: &'static str = "attention";
    pub const CATEGORY: &'static str = "ORRERY_ATTENTION";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobilePushFcmFailedData {
    pub h: String,
}

impl Serialize for MobilePushFcmFailedData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("locKey", "ATTENTION_FAILED")?;
        map.serialize_entry("badge", "0")?;
        map.serialize_entry("threadId", "attention")?;
        map.serialize_entry("category", "ORRERY_ATTENTION")?;
        map.serialize_entry("h", &self.h)?;
        map.end()
    }
}

impl MobilePushFcmFailedData {
    pub const LOC_KEY: &'static str = "ATTENTION_FAILED";
    pub const BADGE: &'static str = "0";
    pub const THREAD_ID: &'static str = "attention";
    pub const CATEGORY: &'static str = "ORRERY_ATTENTION";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MobilePushFcmData {
    AttentionWaiting(MobilePushFcmWaitingData),
    AttentionFailed(MobilePushFcmFailedData),
}

impl<'de> Deserialize<'de> for MobilePushFcmData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("locKey").and_then(Value::as_str) {
            Some("ATTENTION_WAITING") => types::read(value).map(Self::AttentionWaiting),
            Some("ATTENTION_FAILED") => types::read(value).map(Self::AttentionFailed),
            _ => Err(types::unknown_tag("MobilePushFcmData", "locKey", &value)),
        }
    }
}

impl MobilePushFcmData {
    pub fn loc_key(&self) -> &'static str {
        match self {
            Self::AttentionWaiting(_) => "ATTENTION_WAITING",
            Self::AttentionFailed(_) => "ATTENTION_FAILED",
        }
    }

    pub fn h(&self) -> &str {
        match self {
            Self::AttentionWaiting(inner) => &inner.h,
            Self::AttentionFailed(inner) => &inner.h,
        }
    }
}

impl From<MobilePushFcmWaitingData> for MobilePushFcmData {
    fn from(value: MobilePushFcmWaitingData) -> Self {
        Self::AttentionWaiting(value)
    }
}

impl From<MobilePushFcmFailedData> for MobilePushFcmData {
    fn from(value: MobilePushFcmFailedData) -> Self {
        Self::AttentionFailed(value)
    }
}

orrery_schema::string_enum! {
    /// Why the last send to a device did not succeed: the provider asked to slow down
    /// (`rate-limited`), failed on its side (`server`), could not be reached (`network`), or said
    /// the address is no longer valid (`unregistered`, after which the address is deleted).
    pub enum MobilePushErrorClass {
        RateLimited = "rate-limited",
        Server = "server",
        Network = "network",
        Unregistered = "unregistered",
    }
}

orrery_schema::string_enum! {
    /// More about the last error, when there is more to say (#1848): `provider-not-configured` when the
    /// relay (or the daemon's direct provider) has no key for this device's push service, so nothing
    /// can be sent to it until the operator sets one up; `provider-rejected-config` when the push
    /// service refused the sender's own setup (FCM: wrong project, sender id mismatch, credentials or
    /// permission refused; APNs: the device token is not for the configured topic), so the address is
    /// kept and retried on the backoff until the operator fixes it. Both are reported with
    /// `lastErrorClass` `server`; neither deletes the address.
    pub enum MobilePushErrorReason {
        ProviderNotConfigured = "provider-not-configured",
        ProviderRejectedConfig = "provider-rejected-config",
    }
}

/// Push health in `devices.list`. `lastAcceptedAt` is when the push provider last accepted an
/// alert for this device: accepted by the provider, which is not delivered to the phone, not
/// displayed, not seen and not answered. `provider` is the push service of the registered address
/// and `acceptedBy` the one that accepted at `lastAcceptedAt` (#1848), so "accepted by FCM" is
/// never read as "accepted by APNs", and neither as delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DevicePushHealth {
    pub registered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<MobilePushProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<MobilePushEnvironment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_accepted_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted_by: Option<MobilePushProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_class: Option<MobilePushErrorClass>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_reason: Option<MobilePushErrorReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_at: Option<String>,
}

impl DevicePushHealth {
    /// The fields without a default. The others have theirs.
    pub fn new(registered: bool) -> Self {
        Self {
            registered,
            provider: None,
            environment: None,
            last_accepted_at: None,
            accepted_by: None,
            last_error_class: None,
            last_error_reason: None,
            last_error_at: None,
        }
    }
}

orrery_schema::string_enum! {
    pub enum MobilePushApnsRegisterParamsProvider {
        Apns = "apns",
    }
}

/// A random hint id: 128 bits, base64url.
pub type MobilePushHint = String;

orrery_schema::string_enum! {
    pub enum Thread {
        Attention = "attention",
    }
}

orrery_schema::string_enum! {
    pub enum Category {
        OrreryAttention = "ORRERY_ATTENTION",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobilePushWaitingPayloadAps {
    pub alert: MobilePushWaitingPayloadApsAlert,
    pub badge: i64,
}

impl Serialize for MobilePushWaitingPayloadAps {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("alert", &self.alert)?;
        map.serialize_entry("badge", &self.badge)?;
        map.serialize_entry("thread-id", "attention")?;
        map.serialize_entry("category", "ORRERY_ATTENTION")?;
        map.end()
    }
}

impl MobilePushWaitingPayloadAps {
    pub const THREAD_ID: &'static str = "attention";
    pub const CATEGORY: &'static str = "ORRERY_ATTENTION";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobilePushWaitingPayloadApsAlert {
    #[serde(rename = "loc-args")]
    pub loc_args: (String,),
}

impl Serialize for MobilePushWaitingPayloadApsAlert {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("loc-key", "ATTENTION_WAITING")?;
        map.serialize_entry("loc-args", &self.loc_args)?;
        map.end()
    }
}

impl MobilePushWaitingPayloadApsAlert {
    pub const LOC_KEY: &'static str = "ATTENTION_WAITING";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MobilePushFailedPayloadAps {
    pub alert: MobilePushFailedPayloadApsAlert,
}

impl Serialize for MobilePushFailedPayloadAps {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("alert", &self.alert)?;
        map.serialize_entry("badge", &0)?;
        map.serialize_entry("thread-id", "attention")?;
        map.serialize_entry("category", "ORRERY_ATTENTION")?;
        map.end()
    }
}

impl MobilePushFailedPayloadAps {
    pub const BADGE: i64 = 0;
    pub const THREAD_ID: &'static str = "attention";
    pub const CATEGORY: &'static str = "ORRERY_ATTENTION";
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct MobilePushFailedPayloadApsAlert {}

impl Serialize for MobilePushFailedPayloadApsAlert {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("loc-key", "ATTENTION_FAILED")?;
        map.end()
    }
}

impl MobilePushFailedPayloadApsAlert {
    pub const LOC_KEY: &'static str = "ATTENTION_FAILED";
}

/// `PushToken`
pub static PUSH_TOKEN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1556);
/// `FcmToken`
pub static FCM_TOKEN_SCHEMA: Schema = Schema::at(&super::GRAPH, 1557);
/// `Topic`
pub static TOPIC_SCHEMA: Schema = Schema::at(&super::GRAPH, 1558);
/// `AndroidApplicationId`
pub static ANDROID_APPLICATION_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1559);
/// `MobilePushEnvironmentSchema`
pub static MOBILE_PUSH_ENVIRONMENT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1560);
/// `MobilePushProviderSchema`
pub static MOBILE_PUSH_PROVIDER_SCHEMA: Schema = Schema::at(&super::GRAPH, 1561);
/// `MobilePushApnsRegisterParamsSchema`
pub static MOBILE_PUSH_APNS_REGISTER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1564);
/// `MobilePushFcmRegisterParamsSchema`
pub static MOBILE_PUSH_FCM_REGISTER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1566);
/// `MobilePushRegisterParamsSchema`
pub static MOBILE_PUSH_REGISTER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1567);
/// `MobilePushRegisterResultSchema`
pub static MOBILE_PUSH_REGISTER_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1568);
/// `MobilePushUnregisterParamsSchema`
pub static MOBILE_PUSH_UNREGISTER_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1569);
/// `MobilePushUnregisterResultSchema`
pub static MOBILE_PUSH_UNREGISTER_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1570);
/// `MobilePushHintSchema`
pub static MOBILE_PUSH_HINT_SCHEMA: Schema = Schema::at(&super::GRAPH, 1571);
/// `Thread`
pub static THREAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1572);
/// `Category`
pub static CATEGORY_SCHEMA: Schema = Schema::at(&super::GRAPH, 1573);
/// `MobilePushWaitingPayloadSchema`
pub static MOBILE_PUSH_WAITING_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1580);
/// `MobilePushFailedPayloadSchema`
pub static MOBILE_PUSH_FAILED_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1585);
/// `MobilePushPayloadSchema`
pub static MOBILE_PUSH_PAYLOAD_SCHEMA: Schema = Schema::at(&super::GRAPH, 1586);
/// `MobilePushFcmWaitingDataSchema`
pub static MOBILE_PUSH_FCM_WAITING_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1588);
/// `MobilePushFcmFailedDataSchema`
pub static MOBILE_PUSH_FCM_FAILED_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1590);
/// `MobilePushFcmDataSchema`
pub static MOBILE_PUSH_FCM_DATA_SCHEMA: Schema = Schema::at(&super::GRAPH, 1591);
/// `MobilePushErrorClassSchema`
pub static MOBILE_PUSH_ERROR_CLASS_SCHEMA: Schema = Schema::at(&super::GRAPH, 1592);
/// `MobilePushErrorReasonSchema`
pub static MOBILE_PUSH_ERROR_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 1593);
/// `DevicePushHealthSchema`
pub static DEVICE_PUSH_HEALTH_SCHEMA: Schema = Schema::at(&super::GRAPH, 1598);
orrery_schema::parsed!(MobilePushApnsRegisterParams, MOBILE_PUSH_APNS_REGISTER_PARAMS_SCHEMA);
orrery_schema::parsed!(MobilePushFcmRegisterParams, MOBILE_PUSH_FCM_REGISTER_PARAMS_SCHEMA);
orrery_schema::parsed!(MobilePushRegisterParams, MOBILE_PUSH_REGISTER_PARAMS_SCHEMA);
orrery_schema::parsed!(MobilePushRegisterResult, MOBILE_PUSH_REGISTER_RESULT_SCHEMA);
orrery_schema::parsed!(MobilePushUnregisterParams, MOBILE_PUSH_UNREGISTER_PARAMS_SCHEMA);
orrery_schema::parsed!(MobilePushUnregisterResult, MOBILE_PUSH_UNREGISTER_RESULT_SCHEMA);
orrery_schema::parsed!(MobilePushWaitingPayload, MOBILE_PUSH_WAITING_PAYLOAD_SCHEMA);
orrery_schema::parsed!(MobilePushFailedPayload, MOBILE_PUSH_FAILED_PAYLOAD_SCHEMA);
orrery_schema::parsed!(MobilePushPayload, MOBILE_PUSH_PAYLOAD_SCHEMA);
orrery_schema::parsed!(MobilePushFcmWaitingData, MOBILE_PUSH_FCM_WAITING_DATA_SCHEMA);
orrery_schema::parsed!(MobilePushFcmFailedData, MOBILE_PUSH_FCM_FAILED_DATA_SCHEMA);
orrery_schema::parsed!(MobilePushFcmData, MOBILE_PUSH_FCM_DATA_SCHEMA);
orrery_schema::parsed!(DevicePushHealth, DEVICE_PUSH_HEALTH_SCHEMA);
