//! Stand-ins for the generated types the agent contracts name.
//!
//! SCHEMA generates these into `orrery-model`. When they land, this file becomes a list of
//! re-exports, so depend on the names and fields only.

use indexmap::IndexMap;
use orrery_js::{json, string};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use orrery_model::permission::{
    JudgedDecision, JudgedKind, PermissionBasis, PermissionExplanation, PermissionPolicy, PermissionRuleLayer,
    PermissionRuleOrigin,
};
pub use orrery_model::permission_types::{ConfiguredPermissionPolicy, PermissionDecision, ToolKind};

/// `AgentSpec`, with the fields every route reads.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AgentSpec {
    pub id: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: IndexMap<String, Value>,
    pub host_id: String,
    pub permissions: ConfiguredPermissionPolicy,
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    pub mcp_servers: Vec<Value>,
    pub cancel_grace_ms: i64,
    /// Everything else, by its TypeScript name.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

/// `HostSpec`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostSpec {
    pub id: String,
    /// `local` or `ssh`.
    pub r#type: String,
    /// Everything else, by its TypeScript name.
    #[serde(flatten)]
    pub rest: IndexMap<String, Value>,
}

/// `AgentSelector`: how a workflow node picks an agent, by id or by role (resolved from config).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentSelector {
    Name(String),
    Id { id: String },
    Role { role: String },
}

/// `RunOverrides`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_workflow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_pack: Option<String>,
}

/// One model id for the only agent in play, or agent id -> model id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModelOverride {
    One(String),
    ByAgent(IndexMap<String, String>),
}

/// `CapabilitiesConfig`; the default is `EMPTY_CAPABILITIES`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CapabilitiesConfig(pub IndexMap<String, Value>);

/// `SecretSource`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase")]
pub enum SecretSource {
    Env { name: String },
    File { path: String },
}

/// `SecretsConfig`.
pub type SecretsConfig = IndexMap<String, Value>;

/// `SessionConfigOption`: Orrery's own shape of an option an agent advertises.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SessionConfigOption {
    Select(SessionConfigOptionSelect),
    Boolean(SessionConfigOptionBoolean),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfigOptionSelect {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub current_value: String,
    pub options: SessionConfigSelectOptions,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfigOptionBoolean {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    pub current_value: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionConfigSelectOptions {
    Flat(Vec<SessionConfigSelectOption>),
    Grouped(Vec<SessionConfigSelectGroup>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigSelectOption {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigSelectGroup {
    pub group: String,
    pub name: String,
    pub options: Vec<SessionConfigSelectOption>,
}

/// `AgentOwnMemoryRecord`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentOwnMemoryRecord(pub Value);

/// `ElicitationForm`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ElicitationForm {
    pub message: String,
    pub fields: Vec<Value>,
}

/// `HookTelemetryLine`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HookTelemetryLine(pub Value);

/// `ToolCallBody`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallBody {
    pub text: String,
    pub length: i64,
}

/// `AgentUpdateSummary`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUpdateSummary {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<ToolCallBody>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ToolCallBody>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_entries: Option<Vec<AgentUpdateSummaryPlanEntry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<AgentUpdateSummaryCost>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentUpdateSummaryPlanEntry {
    pub content: String,
    pub status: String,
    pub priority: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentUpdateSummaryCost {
    pub amount: f64,
    pub currency: String,
}

/// `ReportOmission`: why reported content was left out at ingress, unprocessed (#1145).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportOmission {
    TooLarge,
    TooDeep,
    Busy,
}

/// `TelemetryOmitted`: content left out at ingress, neither redacted, hashed nor kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryOmitted {
    pub omitted: ReportOmission,
}

/// `ElicitationAnswer`, from packages/core/src/model/elicitation.ts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum ElicitationAnswer {
    /// Each value is a string, a number, a boolean or a list of strings.
    Accept {
        content: IndexMap<String, Value>,
    },
    Decline,
}

/// `TOOL_BODY_MAX_CHARS`.
pub const TOOL_BODY_MAX_CHARS: usize = 2_000;

/// `toolCallBody`, from packages/core/src/events/events.ts: a tool call body capped for the log.
/// Nothing to store is `None`.
pub fn tool_call_body(value: Option<&Value>, max: usize) -> Option<ToolCallBody> {
    let text = match value? {
        Value::Null => return None,
        Value::String(text) => text.clone(),
        value => json::stringify(value),
    };
    if text.is_empty() {
        return None;
    }
    let length = string::len(&text);
    Some(ToolCallBody {
        text: if length > max {
            string::slice(&text, 0, Some(max as isize))
        } else {
            text
        },
        length: length as i64,
    })
}
