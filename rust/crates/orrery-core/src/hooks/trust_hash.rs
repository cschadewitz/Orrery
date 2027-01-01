//! Hooks (#1933, experimental flag `hooks`; docs/hooks.md): the trust hash, which the trust store
//! (#1934) records and every later load compares. It is the SHA-256 of the canonical JSON
//! (`canonical_hook_json`) of the hook's scope and source, its whole definition as written, the
//! SHA-256 of its program's bytes and the absolute path its interpreter or shell resolved to; for an
//! `mcp` hook (#1943), the digest of its catalog server's definition as well, since that is what runs.
//! Key order in the file changes nothing; any change to the definition, to where it is declared,
//! to the program's bytes or to the interpreter changes the hash, and so ends trust.
//!
//! The definition is hashed whole, literal `env` values and `http` headers included, rather than
//! only the fields that decide what runs: a hook whose behaviour depends on a value it is given
//! is a different hook when that value changes.

use orrery_base::{OrreryError, Result, json};
use orrery_js::json::to_value;
use orrery_model::hooks::{HookDefinition, HookOrigin, canonical_hook_json, hook_source_id};
use sha2::{Digest, Sha256};

/// Whether `text` is a `sha256:` digest of 64 lowercase hex digits.
pub fn is_hook_digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

/// `bytes` as a `sha256:` digest.
pub fn hook_digest(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{}", orrery_js::buffer::to_hex(&Sha256::digest(bytes.as_ref())))
}

/// What a trust hash covers.
#[derive(Debug, Clone, Copy)]
pub struct HookTrustSubject<'a> {
    pub origin: &'a HookOrigin,
    pub definition: &'a HookDefinition,
    /// `hook_digest` of the program's bytes; absent for a hook with no program (`http`).
    pub program_digest: Option<&'a str>,
    /// The absolute path the interpreter or shell resolved to when trusted; absent when there is none.
    pub interpreter_path: Option<&'a str>,
    /// An `mcp` hook's server as the catalog defines it (`mcp_server_definition_digest`); absent for any other.
    pub server_definition: Option<&'a str>,
}

/// The canonical document a trust hash is computed over, version 1.
pub fn hook_trust_document(subject: HookTrustSubject<'_>) -> Result<String> {
    if subject.program_digest.is_some_and(|digest| !is_hook_digest(digest)) {
        return Err(OrreryError::plain(
            "a program digest is sha256:<64 lowercase hex digits>",
        ));
    }
    if subject.definition.command.is_some() != subject.program_digest.is_some() {
        return Err(OrreryError::plain(
            "a command hook's trust covers its program digest, and only a command hook has one",
        ));
    }
    if subject.definition.mcp.is_some() != subject.server_definition.is_some() {
        return Err(OrreryError::plain(
            "an mcp hook's trust covers its server's definition, and only an mcp hook has one",
        ));
    }
    let mut document = json!({
        "version": 1,
        "scope": subject.origin.scope(),
        "sourceId": hook_source_id(subject.origin),
        "definition": to_value(subject.definition),
        "programDigest": subject.program_digest,
        "interpreterPath": subject.interpreter_path,
    });
    if let Some(definition) = subject.server_definition {
        document["serverDefinition"] = definition.into();
    }
    Ok(canonical_hook_json(&document))
}

/// The trust hash of `subject`, as `sha256:<hex>`.
pub fn hook_trust_hash(subject: HookTrustSubject<'_>) -> Result<String> {
    Ok(hook_digest(hook_trust_document(subject)?))
}
