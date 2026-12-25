//! The core types the agent contracts name, under one path.
//!
//! Generated types come from `orrery-model`. Two things here are not generated and are written by
//! hand until their pieces land: `ElicitationAnswer` and `tool_call_body`.

use indexmap::IndexMap;
use orrery_js::{json, string};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use orrery_model::permission::{
    ConfiguredPermissionPolicy, JudgedDecision, JudgedKind, PermissionBasis, PermissionExplanation, PermissionPolicy,
    PermissionRuleLayer, PermissionRuleOrigin,
};
pub use orrery_model::{
    AgentDriver, AgentOwnMemoryMode, AgentOwnMemoryRecord, AgentSelector, AgentSelectorId, AgentSelectorRole,
    AgentSpec, AgentSpecNativeToolHook, AgentUpdateSummary, AgentUpdateSummaryCost, AgentUpdateSummaryPlanEntries,
    CapabilitiesConfig, ElicitationField, ElicitationForm, Env, EnvValue, HookTelemetryLine, HostSpec, LocalHost,
    McpServerConfig, PermissionDecision, ReportOmission, RunOverrides, RunOverridesModel, SecretDefinition, SecretRef,
    SecretSource, SecretSourceEnv, SecretSourceFile, SecretsConfig, SessionConfigOption, SessionConfigOptionBoolean,
    SessionConfigOptionSelect, SessionConfigOptionSelectOptions, SessionConfigSelectGroup, SessionConfigSelectOption,
    SshHost, TelemetryOmitted, ToolCallBody, ToolKind,
};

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
pub const TOOL_BODY_MAX_CHARS: usize = orrery_model::TOOL_BODY_MAX_CHARS as usize;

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
