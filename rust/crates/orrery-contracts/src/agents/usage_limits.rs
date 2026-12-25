//! An agent login's usage limits, from packages/agents/src/hosts/registry.ts.

use serde::{Deserialize, Serialize};

/// One usage window of an agent's login (#1179): how much of it is used, and when it starts over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageWindow {
    /// What a person calls it: "5-hour window", "weekly window", with the limit's name when it has one.
    pub name: String,
    pub used_percent: f64,
    pub window_duration_mins: Option<f64>,
    /// ISO time the window resets; `None` when the agent did not say.
    pub resets_at: Option<String>,
}

/// An agent login's usage limits as last reported (#1179).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageLimits {
    /// When the agent reported them.
    pub observed_at: String,
    /// The login's plan, when the agent names one (`pro`, `plus`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    pub windows: Vec<AgentUsageWindow>,
}
