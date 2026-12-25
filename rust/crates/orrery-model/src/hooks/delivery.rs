//! Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the delivery-ready boundary, the last
//! check an envelope passes before it leaves Orrery. The envelope's schema says what an envelope may
//! hold; this says whether one may be sent:
//!
//! - **Redacted**: `limits.redacted` is `true`, the literal. An envelope whose strings have not all
//!   passed the run's secret redaction is never deliverable.
//! - **Mode**: a `summary` envelope carries no content text and no absolute path; only
//!   `payloadMode: full` may.
//! - **Bounded**: its canonical JSON ([`canonical_hook_json`]) is at most
//!   [`hook_envelope_byte_limit`] UTF-8 bytes.
//! - **Exact bytes**: given bytes, they must be one UTF-8 JSON document that is already the
//!   canonical JSON of what it parses to, so the bytes measured are the bytes sent.
//!
//! Every sender (the envelope builder, the command runner, the HTTP sender) runs it last and sends
//! only the bytes it returns. Pure: no clock, no file, no environment.

use orrery_base::Json;
use orrery_js::json;
use orrery_schema::Segment;

use super::canonical::canonical_hook_json;
use super::limits::HOOK_LIMITS;
use crate::{HOOK_DELIVERY_ENVELOPE_SCHEMA, HookPayloadMode};

/// An envelope's most UTF-8 bytes, as canonical JSON, in each payload mode.
pub fn hook_envelope_byte_limit(mode: HookPayloadMode) -> usize {
    match mode {
        HookPayloadMode::Full => HOOK_LIMITS.envelope_full_bytes,
        HookPayloadMode::Summary => HOOK_LIMITS.envelope_bytes,
    }
}

/// An envelope's bytes: its canonical JSON in UTF-8.
pub fn serialize_hook_envelope(envelope: &Json) -> Vec<u8> {
    orrery_js::string::to_utf8(&canonical_hook_json(envelope))
        .into_owned()
        .into_bytes()
}

/// A deliverable envelope and the exact bytes to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliverableHookEnvelope {
    pub envelope: Json,
    pub bytes: Vec<u8>,
}

/// Check an envelope's bytes at the delivery boundary: the bytes are what to send, or every problem.
/// Each problem names a field by its path, never its value.
pub fn check_deliverable_hook_bytes(bytes: Vec<u8>) -> Result<DeliverableHookEnvelope, Vec<String>> {
    let given = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| Some((text, json::parse(text).ok()?)));
    let Some((given, value)) = given else {
        return Err(vec![
            "the envelope's bytes are not one JSON document in UTF-8".to_owned(),
        ]);
    };
    let envelope = check(&value)?;
    if given != canonical_hook_json(&envelope) {
        return Err(vec![
            "the envelope's bytes are not its canonical JSON (sorted keys, no whitespace)".to_owned(),
        ]);
    }
    Ok(DeliverableHookEnvelope { envelope, bytes })
}

/// Check the envelope itself at the delivery boundary. The bytes to send are its canonical JSON.
pub fn check_deliverable_hook_envelope(envelope: &Json) -> Result<DeliverableHookEnvelope, Vec<String>> {
    let envelope = check(envelope)?;
    let bytes = serialize_hook_envelope(&envelope);
    Ok(DeliverableHookEnvelope { envelope, bytes })
}

/// `issue.path.map(String).join(".")`: `payload.paths.0`.
pub fn joined_issue_path(path: &[Segment]) -> String {
    path.iter().map(ToString::to_string).collect::<Vec<_>>().join(".")
}

/// `HookDeliveryEnvelopeSchema.safeParse(value)`: the envelope, or its problems.
fn check(value: &Json) -> Result<Json, Vec<String>> {
    HOOK_DELIVERY_ENVELOPE_SCHEMA.safe_parse(value).map_err(|error| {
        let issues = error.issues.iter();
        issues
            .map(|issue| {
                let path = joined_issue_path(&issue.path);
                let at = if path.is_empty() { "(envelope)" } else { &path };
                format!("{at}: {}", issue.message)
            })
            .collect()
    })
}
