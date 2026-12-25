//! A view's spec as the journal carries it (#1966): canonical JSON text, its sha256 digest and a
//! byte bound. Nothing here knows what a spec means. Its schema is the protocol's, and the daemon
//! validates a spec there before it seals one and again when it reads one back.
//!
//! Canonical form: object keys sorted by UTF-16 code unit, no whitespace, strings and numbers as
//! `JSON.stringify` writes them. One value has one text, so one digest names it and two revisions
//! with the same digest are the same spec.

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::{json, string};
use orrery_model::{UI_SPEC_MAX_DEPTH, UI_VIEW_LIMITS};

use super::UiViewRefusal;
use crate::util::hash::sha256;

/// Why a spec is not one the journal carries: over its byte bound (`Quota`), or not canonical with
/// its digest (`Spec`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiSpecProblem {
    pub reason: UiViewRefusal,
    pub message: String,
}

fn invalid(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::UiViewInvalid, format!("view spec: {message}"))
        .with_details(json!({ "reason": "spec" }))
}

fn write(out: &mut String, value: &Json, depth: i64) -> Result<()> {
    if matches!(value, Json::Array(_) | Json::Object(_)) && depth >= UI_SPEC_MAX_DEPTH {
        return Err(invalid(&format!("nested deeper than {UI_SPEC_MAX_DEPTH} levels")));
    }
    match value {
        Json::Null | Json::Bool(_) | Json::Number(_) | Json::String(_) => out.push_str(&json::stringify(value)),
        Json::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(out, item, depth + 1)?;
            }
            out.push(']');
        }
        Json::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by(|(a, _), (b, _)| string::compare(a, b));
            out.push('{');
            for (index, (key, value)) in fields.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&json::quote(key));
                out.push(':');
                write(out, value, depth + 1)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

/// `value` as canonical JSON text. One nested too deep is refused with `UI_VIEW_INVALID`.
pub fn canonical_ui_spec(value: &Json) -> Result<String> {
    let mut out = String::new();
    write(&mut out, value, 0)?;
    Ok(out)
}

/// The digest of a spec's canonical text: `sha256:` and 64 lower-case hex digits.
pub fn ui_spec_digest(spec: &str) -> String {
    format!("sha256:{}", sha256(spec))
}

/// What is wrong with `spec` as the text of a revision, or `None` when it is one: within the byte
/// bound, the canonical text of a JSON object, and hashing to `digest`.
pub fn check_ui_spec(spec: &str, digest: &str) -> Option<UiSpecProblem> {
    let problem = |message: &str| {
        Some(UiSpecProblem {
            reason: UiViewRefusal::Spec,
            message: message.to_owned(),
        })
    };
    let bytes = string::byte_len(spec) as i64;
    if bytes > UI_VIEW_LIMITS.spec_bytes {
        return Some(UiSpecProblem {
            reason: UiViewRefusal::Quota,
            message: format!(
                "the spec is {bytes} bytes, over the {} a view holds",
                UI_VIEW_LIMITS.spec_bytes
            ),
        });
    }
    if ui_spec_digest(spec) != digest {
        return problem("the digest is not the spec's sha256");
    }
    let Ok(parsed) = json::parse(spec) else {
        return problem("the spec is not JSON");
    };
    if !parsed.is_object() {
        return problem("a spec is a JSON object");
    }
    let Ok(canonical) = canonical_ui_spec(&parsed) else {
        return problem("the spec is not JSON");
    };
    // Also what refuses a duplicate key: parsing keeps one of the two, so the text no longer matches.
    if canonical != spec {
        return problem("the spec is not in canonical form");
    }
    None
}

/// A spec as the journal carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedUiSpec {
    pub spec: String,
    pub digest: String,
}

/// Seal a validated spec for the journal: its canonical text and digest. Refused with
/// `UI_VIEW_INVALID` when it is not a JSON object (reason `spec`) or is over the byte bound (reason
/// `quota`).
pub fn seal_ui_spec(value: &Json) -> Result<SealedUiSpec> {
    if !value.is_object() {
        return Err(invalid("a spec is a JSON object"));
    }
    let spec = canonical_ui_spec(value)?;
    let (bytes, limit) = (string::byte_len(&spec) as i64, UI_VIEW_LIMITS.spec_bytes);
    if bytes > limit {
        return Err(OrreryError::new(
            ErrorCode::UiViewInvalid,
            format!("view spec: {bytes} bytes, over the {limit} a view holds"),
        )
        .with_details(json!({ "reason": "quota", "bytes": bytes, "limit": limit })));
    }
    Ok(SealedUiSpec {
        digest: ui_spec_digest(&spec),
        spec,
    })
}
