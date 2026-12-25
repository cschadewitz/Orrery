//! An agent login's usage limits, from packages/agents/src/hosts/registry.ts.
//!
//! Piece: HOSTS. Written by CODEX, whose driver reports them.

use serde::{Deserialize, Serialize};

/// One usage window of an agent's login (#1179): how much of it is used, and when it starts over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageWindow {
    /// What a person calls it: "5-hour window", "weekly window", with the limit's name when it has one.
    pub name: String,
    pub used_percent: f64,
    pub window_duration_mins: Option<f64>,
    /// ISO time the window resets; null when the agent did not say.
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

/// The windows of `limits` that have less than `percent_left` percent left and have not reset by
/// `now` (ms), lowest first: what a usage hold is about (#1179). A window whose reset time has
/// passed is known to have started over, so it holds nothing.
pub fn usage_windows_below(limits: Option<&AgentUsageLimits>, percent_left: f64, now: i64) -> Vec<AgentUsageWindow> {
    let Some(limits) = limits else {
        return Vec::new();
    };
    let reset = |window: &AgentUsageWindow| {
        window
            .resets_at
            .as_deref()
            .and_then(orrery_js::date::parse)
            .is_some_and(|at| at <= now)
    };
    let mut below: Vec<AgentUsageWindow> = limits
        .windows
        .iter()
        .filter(|window| !reset(window) && 100.0 - window.used_percent < percent_left)
        .cloned()
        .collect();
    below.sort_by(|a, b| {
        b.used_percent
            .partial_cmp(&a.used_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    below
}
