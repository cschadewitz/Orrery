//! Stand-ins for what other pieces have not handed over yet. Each says whose it is; this file goes
//! once they are all there.

use orrery_contracts::agents::{AgentSpec, EnvValue};

/// CORE: `featureWarning("claude-agent-sdk")`, from packages/core/src/features.ts.
pub(crate) const CLAUDE_SDK_WARNING: &str =
    "The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk.";

/// CODEX: `literalEnv`, from packages/core/src/model/secrets.ts.
pub(crate) fn literal_env(agent: &AgentSpec) -> impl Iterator<Item = (&String, &str)> {
    agent.env.iter().filter_map(|(name, value)| match value {
        EnvValue::String(text) => Some((name, text.as_str())),
        EnvValue::SecretRef(_) => None,
    })
}
