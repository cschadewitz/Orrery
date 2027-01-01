//! What each way of running an agent can say about its use (#345). There is no usage API that every
//! provider has, so each route declares its own, and a reader says "not available" instead of zero.

use orrery_model::{AgentDriver, AgentSpec, AgentType, UsageAvailability as Availability, UsageSource};

const NOTHING: UsageSource = UsageSource {
    tokens: Availability::Unavailable,
    cost: Availability::Unavailable,
    balance: Availability::Unavailable,
    quota: Availability::Unavailable,
    reset_time: Availability::Unavailable,
};

/// What `agent`'s route can say. A delegated agent's use is in the ledger of the daemon that ran it.
pub fn usage_source_of(agent: &AgentSpec) -> UsageSource {
    if agent.r#type == AgentType::OrreryDaemon {
        return NOTHING;
    }
    match agent.driver.unwrap_or(AgentDriver::Acp) {
        // Claude Code's result message has both; its limit events come with a claude.ai sign-in only.
        AgentDriver::ClaudeAgentSdk => UsageSource {
            tokens: Availability::Reported,
            cost: Availability::Estimated,
            quota: Availability::AtLimit,
            reset_time: Availability::AtLimit,
            ..NOTHING
        },
        // `thread/tokenUsage/updated`, and `account/rateLimits/read` for a ChatGPT sign-in. No cost.
        AgentDriver::CodexAppServer => UsageSource {
            tokens: Availability::Reported,
            quota: Availability::Reported,
            reset_time: Availability::Reported,
            ..NOTHING
        },
        // ACP's `usage_update` has an optional cost and no token totals.
        AgentDriver::Acp => UsageSource {
            cost: Availability::IfSent,
            ..NOTHING
        },
    }
}
