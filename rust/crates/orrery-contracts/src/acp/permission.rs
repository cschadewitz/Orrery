//! `session/request_permission`.

use serde::{Deserialize, Serialize};

use super::{Meta, ToolCallUpdate, lossy};

/// An agent asks whether it may run one tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestPermissionRequest {
    pub session_id: String,
    pub tool_call: ToolCallUpdate,
    pub options: Vec<PermissionOption>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

impl RequestPermissionRequest {
    pub fn new(session_id: impl Into<String>, tool_call: ToolCallUpdate, options: Vec<PermissionOption>) -> Self {
        Self {
            session_id: session_id.into(),
            tool_call,
            options,
            meta: None,
        }
    }

    /// `{ ...self, toolCall }`.
    #[must_use]
    pub fn with_tool_call(self, tool_call: ToolCallUpdate) -> Self {
        Self { tool_call, ..self }
    }
}

/// One answer the agent offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

impl PermissionOption {
    pub fn new(option_id: impl Into<String>, name: impl Into<String>, kind: PermissionOptionKind) -> Self {
        Self {
            option_id: option_id.into(),
            name: name.into(),
            kind,
            meta: None,
        }
    }
}

/// What picking an option means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

impl PermissionOptionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowAlways => "allow_always",
            Self::RejectOnce => "reject_once",
            Self::RejectAlways => "reject_always",
        }
    }

    /// `kind === "reject_once" || kind === "reject_always"`.
    pub fn rejects(self) -> bool {
        matches!(self, Self::RejectOnce | Self::RejectAlways)
    }
}

/// Orrery's answer to a permission request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RequestPermissionResponse {
    pub outcome: RequestPermissionOutcome,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

impl RequestPermissionResponse {
    /// `{ outcome: { outcome: "selected", optionId } }`.
    pub fn selected(option_id: impl Into<String>) -> Self {
        Self {
            outcome: RequestPermissionOutcome::Selected {
                option_id: option_id.into(),
                meta: None,
            },
            meta: None,
        }
    }

    /// `{ outcome: { outcome: "cancelled" } }`.
    pub fn cancelled() -> Self {
        Self {
            outcome: RequestPermissionOutcome::Cancelled,
            meta: None,
        }
    }

    /// The option selected, if one was.
    pub fn option_id(&self) -> Option<&str> {
        match &self.outcome {
            RequestPermissionOutcome::Selected { option_id, .. } => Some(option_id),
            RequestPermissionOutcome::Cancelled => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RequestPermissionOutcome {
    /// The turn was cancelled, or nobody may answer.
    Cancelled,
    #[serde(rename_all = "camelCase")]
    Selected {
        option_id: String,
        #[serde(
            rename = "_meta",
            default,
            deserialize_with = "lossy::opt",
            skip_serializing_if = "Option::is_none"
        )]
        meta: Option<Meta>,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_request_reads_and_writes_as_the_sdk_has_it() {
        let wire = json!({
            "sessionId": "s1",
            "toolCall": { "toolCallId": "c1", "title": "Run x", "content": null, "rawInput": { "command": "x" } },
            "options": [{ "optionId": "a", "name": "Allow", "kind": "allow_once" }],
        });
        let request: RequestPermissionRequest = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(request.tool_call.title(), Some("Run x"));
        assert_eq!(request.options[0].kind, PermissionOptionKind::AllowOnce);
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
    }

    #[test]
    fn answers_have_the_wire_shape() {
        assert_eq!(
            serde_json::to_value(RequestPermissionResponse::selected("a")).unwrap(),
            json!({ "outcome": { "outcome": "selected", "optionId": "a" } })
        );
        assert_eq!(
            serde_json::to_value(RequestPermissionResponse::cancelled()).unwrap(),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }
}
