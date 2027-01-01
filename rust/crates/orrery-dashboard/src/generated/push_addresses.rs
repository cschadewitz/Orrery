//! Generated from packages/daemon/src/push/addresses.ts by rust/schema-export. Do not edit.

use indexmap::IndexMap;
use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use orrery_protocol::generated::mobile_push::MobilePushEnvironment;

/// An APNs address. One written before #1848 has no `provider`; it reads as `apns`, so an
/// existing iPhone's address keeps working with no migration.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApnsRecord {
    pub token: String,
    pub environment: MobilePushEnvironment,
    pub topic: String,
    pub registered_at: String,
    /// Which `register` wrote this record; 0 for one written before generations.
    pub generation: i64,
}

impl Serialize for ApnsRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "apns")?;
        map.serialize_entry("token", &self.token)?;
        map.serialize_entry("environment", &self.environment)?;
        map.serialize_entry("topic", &self.topic)?;
        map.serialize_entry("registeredAt", &self.registered_at)?;
        map.serialize_entry("generation", &self.generation)?;
        map.end()
    }
}

impl ApnsRecord {
    pub const PROVIDER: &'static str = "apns";
}

impl ApnsRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(token: String, environment: MobilePushEnvironment, topic: String, registered_at: String) -> Self {
        Self {
            token,
            environment,
            topic,
            registered_at,
            generation: 0,
        }
    }
}

/// An FCM address (#1848). An older daemon reads it as no address: its token is not hex.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FcmRecord {
    pub token: String,
    pub topic: String,
    pub registered_at: String,
    pub generation: i64,
}

impl Serialize for FcmRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("provider", "fcm")?;
        map.serialize_entry("token", &self.token)?;
        map.serialize_entry("topic", &self.topic)?;
        map.serialize_entry("registeredAt", &self.registered_at)?;
        map.serialize_entry("generation", &self.generation)?;
        map.end()
    }
}

impl FcmRecord {
    pub const PROVIDER: &'static str = "fcm";
}

impl FcmRecord {
    /// The fields without a default. The others have theirs.
    pub fn new(token: String, topic: String, registered_at: String) -> Self {
        Self {
            token,
            topic,
            registered_at,
            generation: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum PushAddressRecord {
    FcmRecord(FcmRecord),
    ApnsRecord(ApnsRecord),
}

impl<'de> Deserialize<'de> for PushAddressRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if types::only(&value, &["provider", "token", "topic", "registeredAt", "generation"])
            && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::FcmRecord(inner));
        }
        if types::only(
            &value,
            &[
                "provider",
                "token",
                "environment",
                "topic",
                "registeredAt",
                "generation",
            ],
        ) && let Ok(inner) = types::attempt(&value)
        {
            return Ok(Self::ApnsRecord(inner));
        }
        Err(types::no_variant("PushAddressRecord"))
    }
}

impl From<FcmRecord> for PushAddressRecord {
    fn from(value: FcmRecord) -> Self {
        Self::FcmRecord(value)
    }
}

impl From<ApnsRecord> for PushAddressRecord {
    fn from(value: ApnsRecord) -> Self {
        Self::ApnsRecord(value)
    }
}

/// The file: `generation` is the highest generation any `register` has written, kept so that a
/// new registration is newer than every one before it, even one since removed. A file without it
/// (or rewritten by an older daemon) falls back to the highest generation among its records.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct AddressFile {
    pub generation: Option<i64>,
    pub addresses: IndexMap<String, Value>,
}

impl Serialize for AddressFile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        if let Some(value) = &self.generation {
            map.serialize_entry("generation", value)?;
        }
        map.serialize_entry("addresses", &self.addresses)?;
        map.end()
    }
}

impl AddressFile {
    pub const VERSION: i64 = 1;
}

impl AddressFile {
    /// The fields without a default. The others have theirs.
    pub fn new(addresses: IndexMap<String, Value>) -> Self {
        Self {
            generation: None,
            addresses,
        }
    }
}

/// `ApnsRecordSchema`
pub static APNS_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 45);
/// `FcmRecordSchema`
pub static FCM_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 48);
/// `PushAddressRecordSchema`
pub static PUSH_ADDRESS_RECORD_SCHEMA: Schema = Schema::at(&super::GRAPH, 49);
/// `FileSchema`
pub static FILE_SCHEMA: Schema = Schema::at(&super::GRAPH, 54);
orrery_schema::parsed!(ApnsRecord, APNS_RECORD_SCHEMA);
orrery_schema::parsed!(FcmRecord, FCM_RECORD_SCHEMA);
orrery_schema::parsed!(PushAddressRecord, PUSH_ADDRESS_RECORD_SCHEMA);
orrery_schema::parsed!(AddressFile, FILE_SCHEMA);
