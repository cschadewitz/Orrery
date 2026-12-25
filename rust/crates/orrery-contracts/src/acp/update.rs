//! `session/update`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{ContentBlock, Meta, SessionConfigOption, ToolCallUpdate, lossy};

/// `SessionNotification`: one update of one session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionNotification {
    pub session_id: String,
    pub update: SessionUpdate,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `SessionUpdate`, told apart by its `sessionUpdate` field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    UserMessageChunk(ContentChunk),
    AgentMessageChunk(ContentChunk),
    AgentThoughtChunk(ContentChunk),
    ToolCall(ToolCallUpdate),
    ToolCallUpdate(ToolCallUpdate),
    Plan(Plan),
    AvailableCommandsUpdate(AvailableCommandsUpdate),
    CurrentModeUpdate(CurrentModeUpdate),
    ConfigOptionUpdate(ConfigOptionUpdate),
    SessionInfoUpdate(SessionInfoUpdate),
    UsageUpdate(UsageUpdate),
    Notice(Notice),
    CompactionUpdate(CompactionUpdate),
    CompactionSummaryChunk(CompactionSummaryChunk),
}

impl SessionUpdate {
    /// `{ sessionUpdate: "agent_message_chunk", content: { type: "text", text } }`.
    pub fn agent_message(text: impl Into<String>) -> Self {
        Self::AgentMessageChunk(ContentChunk::text(text))
    }

    /// `{ sessionUpdate: "agent_thought_chunk", content: { type: "text", text } }`.
    pub fn agent_thought(text: impl Into<String>) -> Self {
        Self::AgentThoughtChunk(ContentChunk::text(text))
    }

    /// `{ sessionUpdate: "user_message_chunk", content: { type: "text", text } }`.
    pub fn user_message(text: impl Into<String>) -> Self {
        Self::UserMessageChunk(ContentChunk::text(text))
    }

    /// The `sessionUpdate` word.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UserMessageChunk(_) => "user_message_chunk",
            Self::AgentMessageChunk(_) => "agent_message_chunk",
            Self::AgentThoughtChunk(_) => "agent_thought_chunk",
            Self::ToolCall(_) => "tool_call",
            Self::ToolCallUpdate(_) => "tool_call_update",
            Self::Plan(_) => "plan",
            Self::AvailableCommandsUpdate(_) => "available_commands_update",
            Self::CurrentModeUpdate(_) => "current_mode_update",
            Self::ConfigOptionUpdate(_) => "config_option_update",
            Self::SessionInfoUpdate(_) => "session_info_update",
            Self::UsageUpdate(_) => "usage_update",
            Self::Notice(_) => "notice",
            Self::CompactionUpdate(_) => "compaction_update",
            Self::CompactionSummaryChunk(_) => "compaction_summary_chunk",
        }
    }

    /// The text of an agent message chunk, which is what every caller that reads an answer wants.
    pub fn agent_text(&self) -> Option<&str> {
        match self {
            Self::AgentMessageChunk(chunk) => chunk.content.as_text(),
            _ => None,
        }
    }

    /// The update's `_meta`.
    pub fn meta(&self) -> Option<&Meta> {
        match self {
            Self::UserMessageChunk(u) | Self::AgentMessageChunk(u) | Self::AgentThoughtChunk(u) => u.meta.as_ref(),
            Self::ToolCall(u) | Self::ToolCallUpdate(u) => u.meta(),
            Self::Plan(u) => u.meta.as_ref(),
            Self::AvailableCommandsUpdate(u) => u.meta.as_ref(),
            Self::CurrentModeUpdate(u) => u.meta.as_ref(),
            Self::ConfigOptionUpdate(u) => u.meta.as_ref(),
            Self::SessionInfoUpdate(u) => u.meta.as_ref(),
            Self::UsageUpdate(u) => u.meta.as_ref(),
            Self::Notice(u) => u.meta.as_ref(),
            Self::CompactionUpdate(u) => u.meta.as_ref(),
            Self::CompactionSummaryChunk(u) => u.meta.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentChunk {
    pub content: ContentBlock,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

impl ContentChunk {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: ContentBlock::text(text),
            message_id: None,
            meta: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default, deserialize_with = "lossy::vec")]
    pub entries: Vec<PlanEntry>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanEntry {
    pub content: String,
    pub priority: PlanEntryPriority,
    pub status: PlanEntryStatus,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanEntryPriority {
    High,
    Medium,
    Low,
}

impl PlanEntryPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanEntryStatus {
    Pending,
    InProgress,
    Completed,
}

impl PlanEntryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableCommandsUpdate {
    #[serde(default, deserialize_with = "lossy::vec")]
    pub available_commands: Vec<AvailableCommand>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailableCommand {
    pub name: String,
    pub description: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub input: Option<AvailableCommandInput>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AvailableCommandInput {
    pub hint: String,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentModeUpdate {
    pub current_mode_id: String,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigOptionUpdate {
    #[serde(default, deserialize_with = "lossy::vec")]
    pub config_options: Vec<SessionConfigOption>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// `null` clears a field and an absent one leaves it, so both are kept apart here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<Value>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageUpdate {
    /// Tokens in the context now.
    pub used: f64,
    /// The context window's size.
    pub size: f64,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

/// What the session has cost so far, as the agent estimates it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    pub amount: f64,
    pub currency: String,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    /// `info`, `warning`, `error`, or a word of the agent's own.
    pub severity: String,
    pub title: String,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

impl Notice {
    pub fn new(severity: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            severity: severity.into(),
            title: title.into(),
            description: None,
            meta: None,
        }
    }

    #[must_use]
    pub fn with_description(self, description: impl Into<String>) -> Self {
        Self {
            description: Some(description.into()),
            ..self
        }
    }

    #[must_use]
    pub fn with_meta(self, meta: Map<String, Value>) -> Self {
        Self {
            meta: Some(meta),
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionUpdate {
    pub compaction_id: String,
    /// `in_progress`, `completed`, `failed`, `cancelled`, or a word of the agent's own.
    pub status: String,
    #[serde(
        default,
        deserialize_with = "lossy::opt_vec",
        skip_serializing_if = "Option::is_none"
    )]
    pub summary: Option<Vec<ContentBlock>>,
    #[serde(default, deserialize_with = "lossy::opt", skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummaryChunk {
    pub compaction_id: String,
    pub content: ContentBlock,
    #[serde(
        rename = "_meta",
        default,
        deserialize_with = "lossy::opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub meta: Option<Meta>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_kind_reads_back_as_itself() {
        for update in [
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hi" } }),
            json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "title": "t", "rawInput": null }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed" }),
            json!({ "sessionUpdate": "plan", "entries": [{ "content": "a", "priority": "low", "status": "pending" }] }),
            json!({ "sessionUpdate": "config_option_update", "configOptions": [
                { "type": "select", "currentValue": "a", "options": [{ "value": "a", "name": "A" }], "id": "m", "name": "M" },
                { "type": "select", "currentValue": "a", "id": "g", "name": "G",
                  "options": [{ "group": "x", "name": "X", "options": [{ "value": "a", "name": "A" }] }] },
                { "type": "boolean", "currentValue": true, "id": "b", "name": "B" },
            ] }),
            json!({ "sessionUpdate": "usage_update", "used": 1.0, "size": 2.0, "cost": { "amount": 0.5, "currency": "USD" } }),
            json!({ "sessionUpdate": "notice", "severity": "info", "title": "t" }),
        ] {
            let read: SessionUpdate = serde_json::from_value(update.clone()).unwrap();
            assert_eq!(serde_json::to_value(&read).unwrap(), update);
            assert_eq!(update["sessionUpdate"], read.kind());
        }
    }

    #[test]
    fn malformed_optional_parts_read_as_absent() {
        let read: SessionUpdate = serde_json::from_value(json!({
            "sessionUpdate": "plan",
            "entries": [{ "content": "a", "priority": "low", "status": "pending" }, { "content": 3 }],
            "_meta": 7,
        }))
        .unwrap();
        let SessionUpdate::Plan(plan) = read else {
            panic!("a plan")
        };
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.meta, None);
    }
}
