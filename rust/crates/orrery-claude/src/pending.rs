//! Stand-ins for what other pieces have not handed over yet. Each says whose it is; this file goes
//! once they are all there.

use orrery_contracts::agents::AgentSpec;
use serde_json::Value;

/// SCHEMA: `CLAUDE_SDK_DEFAULT_COMMAND`, from packages/core/src/model/agent.ts.
pub(crate) const CLAUDE_SDK_DEFAULT_COMMAND: &str = "claude";

/// SCHEMA: `ELICITATION_LIMITS`, from packages/core/src/model/elicitation.ts.
pub(crate) mod elicitation_limits {
    pub(crate) const LABEL: usize = 2_000;
    pub(crate) const MESSAGE: usize = 8_000;
}

/// CORE: `featureWarning("claude-agent-sdk")`, from packages/core/src/features.ts.
pub(crate) const CLAUDE_SDK_WARNING: &str =
    "The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk.";

/// SCHEMA: `isSecretRef`, from packages/core/src/model/secrets.ts.
pub(crate) fn is_secret_ref(value: &Value) -> bool {
    value.get("secret").is_some_and(Value::is_string)
}

/// SCHEMA: `literalEnv`.
pub(crate) fn literal_env(agent: &AgentSpec) -> impl Iterator<Item = (&String, &str)> {
    agent
        .env
        .iter()
        .filter_map(|(name, value)| Some((name, value.as_str()?)))
}
