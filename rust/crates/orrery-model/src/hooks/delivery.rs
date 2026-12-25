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
use orrery_js::{json, regexp};

use super::canonical::canonical_hook_json;
use super::limits::HOOK_LIMITS;
use crate::{HookDeliveryEnvelope, HookPayloadMode};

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

/// Whether `path` is absolute on POSIX or Windows: a `summary` payload names no such path.
pub fn is_absolute_hook_path(path: &str) -> bool {
    regexp!(r"^(?:[\\/]|[A-Za-z]:[\\/])").test(path)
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
    let problems = envelope_problems(&value);
    if !problems.is_empty() {
        return Err(problems);
    }
    if given != canonical_hook_json(&value) {
        return Err(vec![
            "the envelope's bytes are not its canonical JSON (sorted keys, no whitespace)".to_owned(),
        ]);
    }
    Ok(DeliverableHookEnvelope { envelope: value, bytes })
}

/// Check the envelope itself at the delivery boundary. The bytes to send are its canonical JSON.
pub fn check_deliverable_hook_envelope(envelope: Json) -> Result<DeliverableHookEnvelope, Vec<String>> {
    let problems = envelope_problems(&envelope);
    if problems.is_empty() {
        let bytes = serialize_hook_envelope(&envelope);
        Ok(DeliverableHookEnvelope { envelope, bytes })
    } else {
        Err(problems)
    }
}

/// `HookDeliveryEnvelopeSchema.safeParse(value)`, as its problems.
///
/// HOOKS: this reads the generated type until the schema itself is generated. It refuses whatever the
/// schema refuses for a missing, misspelt or unknown field, an unredacted envelope, an absolute path in
/// a summary and the byte bound, but in fewer words, and it does not yet hold a string to its own rules.
fn envelope_problems(value: &Json) -> Vec<String> {
    let envelope: HookDeliveryEnvelope = match json::from_value(value.clone()) {
        Ok(envelope) => envelope,
        Err(error) => return vec![format!("(envelope): {error}")],
    };
    if value["limits"]["redacted"] != Json::Bool(true) {
        return vec![
            "limits.redacted: an envelope leaves Orrery only once every string from the run has been redacted"
                .to_owned(),
        ];
    }
    let canonical = canonical_hook_json(value);
    // What the type has no field for is lost on the way through it.
    if canonical_hook_json(&json::to_value(&envelope)) != canonical {
        return vec!["(envelope): it holds a field that its event and payload mode do not take".to_owned()];
    }
    let mode = match value["payloadMode"].as_str().and_then(HookPayloadMode::parse) {
        Some(mode) => mode,
        None => return vec!["payloadMode: Invalid input".to_owned()],
    };
    if mode == HookPayloadMode::Summary {
        let paths = value["payload"]["paths"].as_array().into_iter().flatten().enumerate();
        let absolute: Vec<String> = paths
            .filter(|(_, path)| path.as_str().is_some_and(is_absolute_hook_path))
            .map(|(at, _)| {
                format!("payload.paths.{at}: a summary payload's paths are workspace-relative or <outside>; absolute paths need payload: full")
            })
            .collect();
        if !absolute.is_empty() {
            return absolute;
        }
    }
    let (bytes, bound) = (canonical.len(), hook_envelope_byte_limit(mode));
    if bytes > bound {
        return vec![format!(
            "(envelope): the envelope is {bytes} bytes as canonical JSON; a {mode} envelope is at most {bound}"
        )];
    }
    Vec::new()
}
