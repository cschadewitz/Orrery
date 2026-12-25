//! What this crate takes from the crates below it that is not ported yet.

/// What the model is told when a person sends guidance into its turn (#1174): `personGuidance` of
/// packages/agents/src/codex-app-server-session.ts (CODEX).
pub(crate) fn person_guidance(text: &str) -> String {
    format!("A person sent you this guidance while you work: {text}")
}
