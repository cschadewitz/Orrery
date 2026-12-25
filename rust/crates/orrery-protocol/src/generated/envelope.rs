//! Generated from packages/protocol/src/envelope.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

use super::errors::ProtocolError;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RequestId {
    String(String),
    Number(i64),
}

impl<'de> Deserialize<'de> for RequestId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.is_string() {
            return types::read(value).map(Self::String);
        }
        if value.is_number() {
            return types::read(value).map(Self::Number);
        }
        Err(types::no_variant("RequestId"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct RequestMessage {
    pub id: RequestId,
    pub method: String,
    #[serde(default, deserialize_with = "orrery_schema::types::present")]
    pub params: Option<Value>,
}

impl Serialize for RequestMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "request")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("method", &self.method)?;
        if let Some(value) = &self.params {
            map.serialize_entry("params", value)?;
        }
        map.end()
    }
}

impl RequestMessage {
    pub const KIND: &'static str = "request";
}

impl RequestMessage {
    /// The fields without a default. The others have theirs.
    pub fn new(id: RequestId, method: String) -> Self {
        Self {
            id,
            method,
            params: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ResponseMessage {
    Ok(ResponseMessageOk),
    NotOk(ResponseMessageNotOk),
}

impl<'de> Deserialize<'de> for ResponseMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("ok").and_then(Value::as_bool) {
            Some(true) => types::read(value).map(Self::Ok),
            Some(false) => types::read(value).map(Self::NotOk),
            _ => Err(types::unknown_tag("ResponseMessage", "ok", &value)),
        }
    }
}

impl ResponseMessage {
    pub fn id(&self) -> &RequestId {
        match self {
            Self::Ok(inner) => &inner.id,
            Self::NotOk(inner) => &inner.id,
        }
    }
}

impl From<ResponseMessageOk> for ResponseMessage {
    fn from(value: ResponseMessageOk) -> Self {
        Self::Ok(value)
    }
}

impl From<ResponseMessageNotOk> for ResponseMessage {
    fn from(value: ResponseMessageNotOk) -> Self {
        Self::NotOk(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct NotificationMessage {
    pub method: String,
    #[serde(default, deserialize_with = "orrery_schema::types::present")]
    pub params: Option<Value>,
}

impl Serialize for NotificationMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "notification")?;
        map.serialize_entry("method", &self.method)?;
        if let Some(value) = &self.params {
            map.serialize_entry("params", value)?;
        }
        map.end()
    }
}

impl NotificationMessage {
    pub const KIND: &'static str = "notification";
}

impl NotificationMessage {
    /// The fields without a default. The others have theirs.
    pub fn new(method: String) -> Self {
        Self { method, params: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Message {
    Request(RequestMessage),
    Response(ResponseMessage),
    Notification(NotificationMessage),
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("kind").and_then(Value::as_str) {
            Some("request") => types::read(value).map(Self::Request),
            Some("response") => types::read(value).map(Self::Response),
            Some("notification") => types::read(value).map(Self::Notification),
            _ => Err(types::unknown_tag("Message", "kind", &value)),
        }
    }
}

impl Message {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Request(_) => "request",
            Self::Response(_) => "response",
            Self::Notification(_) => "notification",
        }
    }
}

impl From<RequestMessage> for Message {
    fn from(value: RequestMessage) -> Self {
        Self::Request(value)
    }
}

impl From<ResponseMessage> for Message {
    fn from(value: ResponseMessage) -> Self {
        Self::Response(value)
    }
}

impl From<NotificationMessage> for Message {
    fn from(value: NotificationMessage) -> Self {
        Self::Notification(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ResponseMessageOk {
    pub id: RequestId,
    pub result: Value,
}

impl Serialize for ResponseMessageOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "response")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("ok", &true)?;
        map.serialize_entry("result", &self.result)?;
        map.end()
    }
}

impl ResponseMessageOk {
    pub const KIND: &'static str = "response";
    pub const OK: bool = true;
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ResponseMessageNotOk {
    pub id: RequestId,
    pub error: ProtocolError,
}

impl Serialize for ResponseMessageNotOk {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("kind", "response")?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("ok", &false)?;
        map.serialize_entry("error", &self.error)?;
        map.end()
    }
}

impl ResponseMessageNotOk {
    pub const KIND: &'static str = "response";
    pub const OK: bool = false;
}

/// `RequestIdSchema`
pub static REQUEST_ID_SCHEMA: Schema = Schema::at(&super::GRAPH, 1670);
/// `RequestMessageSchema`
pub static REQUEST_MESSAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1672);
/// `ResponseMessageSchema`
pub static RESPONSE_MESSAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1676);
/// `NotificationMessageSchema`
pub static NOTIFICATION_MESSAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1678);
/// `MessageSchema`
pub static MESSAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 1679);
orrery_schema::parsed!(RequestId, REQUEST_ID_SCHEMA);
orrery_schema::parsed!(RequestMessage, REQUEST_MESSAGE_SCHEMA);
orrery_schema::parsed!(ResponseMessage, RESPONSE_MESSAGE_SCHEMA);
orrery_schema::parsed!(NotificationMessage, NOTIFICATION_MESSAGE_SCHEMA);
orrery_schema::parsed!(Message, MESSAGE_SCHEMA);
