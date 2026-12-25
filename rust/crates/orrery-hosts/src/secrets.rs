//! What hosts use of packages/agents/src/secrets.ts. CODEX writes that file as
//! `orrery_guards::secrets`; these go when it lands.

use indexmap::IndexMap;
use orrery_base::{ErrorCode, OrreryError, json};
use orrery_contracts::agents::model::{Env, EnvValue, SecretSource, SecretSourceEnv, SecretSourceFile};

/// The literal half of an env map.
pub fn literal_env(env: &Env) -> IndexMap<String, String> {
    env.iter()
        .filter_map(|(name, value)| match value {
            EnvValue::String(text) => Some((name.clone(), text.clone())),
            EnvValue::SecretRef(_) => None,
        })
        .collect()
}

fn secret_unavailable(secret: &str, reason: &str, detail: String, host_id: &str) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("secret '{secret}' is unavailable: {detail}"),
    )
    .with_details(json!({ "secret": secret, "reason": reason, "hostId": host_id }))
}

/// The text contract for a secret value: it is UTF-8 text, and redaction works on that text. `None`
/// when the value cannot be represented losslessly, so a host refuses it rather than redacting a
/// different string from the one the agent receives.
pub fn secret_text(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes).ok()
}

/// For hosts: a value that is not UTF-8 text, in words that never include it.
pub fn source_not_text(id: &str, source: &SecretSource, host_id: &str) -> OrreryError {
    let place = match source {
        SecretSource::Env(SecretSourceEnv { name }) => format!("environment variable {name}"),
        SecretSource::File(SecretSourceFile { path }) => format!("file {path}"),
    };
    secret_unavailable(
        id,
        "unsupported",
        format!("{place} on host '{host_id}' is not UTF-8 text"),
        host_id,
    )
}

/// For hosts: the error for a source that is not there, in words that never include a value.
pub fn source_missing(id: &str, source: &SecretSource, host_id: &str) -> OrreryError {
    let detail = match source {
        SecretSource::Env(SecretSourceEnv { name }) => {
            format!("environment variable {name} is not set on host '{host_id}'")
        }
        SecretSource::File(SecretSourceFile { path }) => {
            format!("file {path} does not exist or cannot be read on host '{host_id}'")
        }
    };
    secret_unavailable(id, "missing", detail, host_id)
}

/// Drop one trailing newline, which an editor or `echo` leaves at the end of a secret file.
pub fn trim_secret(value: &str) -> &str {
    let value_without = value.strip_suffix("\r\n").or_else(|| value.strip_suffix('\n'));
    value_without.unwrap_or(value)
}

/// `env` without the withheld names: what an agent process inherits.
pub fn without_withheld(env: Vec<(String, String)>, withheld: &[String]) -> Vec<(String, String)> {
    // Windows environment names are case-insensitive.
    let key = |name: &str| {
        if cfg!(windows) {
            name.to_uppercase()
        } else {
            name.to_owned()
        }
    };
    let drop: Vec<String> = withheld.iter().map(|name| key(name)).collect();
    env.into_iter().filter(|(name, _)| !drop.contains(&key(name))).collect()
}
