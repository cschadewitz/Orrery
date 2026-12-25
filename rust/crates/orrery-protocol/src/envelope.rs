//! Message envelope. Three kinds travel over a connection: a client `request`, the daemon's
//! `response` to it, and daemon-initiated `notification`s.

use orrery_js::json::{self, Value};

use crate::generated::errors::ProtocolError;

pub use crate::generated::envelope::*;

/// Parse one JSON text frame into a message, or `None` when it is not one.
pub fn parse_message(text: &str) -> Option<Message> {
    let value = json::parse(text).ok()?;
    let object = value.as_object()?;
    let filled = |key: &str| Some(object.get(key)?.as_str().filter(|text| !text.is_empty())?.to_owned());
    let params = || object.get("params").cloned();
    match object.get("kind")?.as_str()? {
        "request" => Some(Message::Request(RequestMessage {
            id: request_id(object.get("id")?)?,
            method: filled("method")?,
            params: params(),
        })),
        "notification" => Some(Message::Notification(NotificationMessage {
            method: filled("method")?,
            params: params(),
        })),
        "response" => {
            let id = request_id(object.get("id")?)?;
            Some(Message::Response(match object.get("ok")?.as_bool()? {
                true => ResponseMessage::Ok(ResponseMessageOk {
                    id,
                    result: object.get("result")?.clone(),
                }),
                false => ResponseMessage::NotOk(ResponseMessageNotOk {
                    id,
                    error: protocol_error(object.get("error")?)?,
                }),
            }))
        }
        _ => None,
    }
}

/// A non-empty string, or an integer that JavaScript holds exactly.
fn request_id(value: &Value) -> Option<RequestId> {
    const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
    match value {
        Value::String(text) if !text.is_empty() => Some(RequestId::String(text.clone())),
        Value::Number(number) => number
            .as_i64()
            .filter(|number| (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(number))
            .map(RequestId::Number),
        _ => None,
    }
}

fn protocol_error(value: &Value) -> Option<ProtocolError> {
    let object = value.as_object()?;
    Some(ProtocolError {
        code: object.get("code")?.as_str()?.to_owned(),
        message: object.get("message")?.as_str()?.to_owned(),
        details: match object.get("details") {
            None => None,
            Some(details) => Some(details.as_object()?.clone().into_iter().collect()),
        },
    })
}
