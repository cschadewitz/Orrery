//! Generated from packages/protocol/src/usage.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use orrery_model::generated::usage_sources::UsageAvailability;

pub const USAGE_SUMMARY_METHOD: &str = "usage.summary";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSummaryParams {
    /// Turns that started at or after this time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// And before this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<UsageSummaryParamsBy>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageTotalsView {
    pub turns: i64,
    pub tokens: UsageTotalsViewTokens,
    pub cost: UsageTotalsViewCost,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryResult {
    pub as_of: String,
    pub total: UsageTotalsView,
    /// With `by` only. A group without a `key` is of the turns that do not say.
    pub groups: Vec<UsageSummaryResultGroups>,
    /// What each configured agent that has a turn here can say about its use.
    pub sources: Vec<UsageSummaryResultSources>,
    /// Runs that may have used more than the sums say: not recorded yet, or their log cannot be read or is not
    /// the one they were recorded from. A caller limited to some runs gets nothing of these in the sums.
    pub missing_runs: i64,
}

orrery_schema::string_enum! {
    pub enum UsageSummaryParamsBy {
        Agent = "agent",
        Model = "model",
        Project = "project",
        Account = "account",
        Workflow = "workflow",
        Step = "step",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostsItem {
    pub currency: String,
    pub amount: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotalsViewTokens {
    /// Cached input included.
    pub input: i64,
    pub cached_input: i64,
    /// Of the turns that said. Absent when none did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<i64>,
    pub output: i64,
    /// Turns whose tokens are in the sums, and those of them that are a lower bound.
    pub reported: i64,
    pub partial: i64,
    /// Turns whose tokens are in a later turn's figure, which another window or group may hold.
    pub carried: i64,
    pub unknown: i64,
}

impl UsageTotalsViewTokens {
    /// The fields without a default. The others have theirs.
    pub fn new(
        input: i64,
        cached_input: i64,
        output: i64,
        reported: i64,
        partial: i64,
        carried: i64,
        unknown: i64,
    ) -> Self {
        Self {
            input,
            cached_input,
            cache_write: None,
            output,
            reported,
            partial,
            carried,
            unknown,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotalsViewCost {
    /// What providers said they charged.
    pub actual: Vec<CostsItem>,
    /// What was only worked out from token counts and list prices.
    pub estimated: Vec<CostsItem>,
    pub actual_turns: i64,
    pub estimated_turns: i64,
    /// As for tokens.
    pub carried: i64,
    pub unknown: i64,
}

/// With `by` only. A group without a `key` is of the turns that do not say.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageSummaryResultGroups {
    pub turns: i64,
    pub tokens: UsageTotalsViewTokens,
    pub cost: UsageTotalsViewCost,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

impl UsageSummaryResultGroups {
    /// The fields without a default. The others have theirs.
    pub fn new(turns: i64, tokens: UsageTotalsViewTokens, cost: UsageTotalsViewCost) -> Self {
        Self {
            turns,
            tokens,
            cost,
            key: None,
        }
    }
}

/// What each configured agent that has a turn here can say about its use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryResultSources {
    pub tokens: UsageAvailability,
    pub cost: UsageAvailability,
    /// Money or credit left on the account.
    pub balance: UsageAvailability,
    /// How much of a plan's allowance is used.
    pub quota: UsageAvailability,
    /// When that allowance starts again.
    pub reset_time: UsageAvailability,
    pub agent_id: String,
}

/// `UsageSummaryParamsSchema`
pub static USAGE_SUMMARY_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2200);
/// `Count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2201);
/// `Costs`
pub static COSTS_SCHEMA: Schema = Schema::at(&super::GRAPH, 2202);
/// `UsageTotalsViewSchema`
pub static USAGE_TOTALS_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 2206);
/// `UsageSummaryResultSchema`
pub static USAGE_SUMMARY_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 2211);
orrery_schema::parsed!(UsageSummaryParams, USAGE_SUMMARY_PARAMS_SCHEMA);
orrery_schema::parsed!(UsageTotalsView, USAGE_TOTALS_VIEW_SCHEMA);
orrery_schema::parsed!(UsageSummaryResult, USAGE_SUMMARY_RESULT_SCHEMA);
