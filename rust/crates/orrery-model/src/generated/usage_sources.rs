//! Generated from packages/core/src/usage/sources.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

orrery_schema::string_enum! {
    /// - `reported`: the provider's or agent's own figure.
    /// - `estimated`: the agent works it out from token counts and list prices.
    /// - `if-sent`: only where this agent chooses to send it, so it is known once a turn has a figure.
    /// - `at-limit`: said only as a sign-in nears or reaches its limit.
    /// - `unavailable`: Orrery has no way to know it on this route.
    pub enum UsageAvailability {
        Reported = "reported",
        Estimated = "estimated",
        IfSent = "if-sent",
        AtLimit = "at-limit",
        Unavailable = "unavailable",
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSource {
    pub tokens: UsageAvailability,
    pub cost: UsageAvailability,
    /// Money or credit left on the account.
    pub balance: UsageAvailability,
    /// How much of a plan's allowance is used.
    pub quota: UsageAvailability,
    /// When that allowance starts again.
    pub reset_time: UsageAvailability,
}

/// `UsageAvailabilitySchema`
pub static USAGE_AVAILABILITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 2454);
/// `UsageSourceSchema`
pub static USAGE_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 2455);
orrery_schema::parsed!(UsageSource, USAGE_SOURCE_SCHEMA);
