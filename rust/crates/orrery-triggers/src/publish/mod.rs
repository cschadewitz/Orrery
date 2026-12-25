//! What a feedback-triggered run may write to the provider, and the gates before it (#1852).

pub mod comment_publisher;
pub mod effect_tag;
pub mod evidence;
pub mod gates;
pub mod git_publisher;
pub mod publication;
pub mod publishing_sweep;

use orrery_base::{ErrorCode, OrreryError, json};

/// A refusal that says why in its details.
fn refused(code: ErrorCode, message: impl AsRef<str>, reason: &str) -> OrreryError {
    OrreryError::new(code, message).with_details(json!({ "reason": reason }))
}

fn no_intent(effect_id: &str) -> OrreryError {
    let message = format!("no intent for effect {effect_id}");
    refused(ErrorCode::InboxInvalid, message, "effect-unknown")
}

fn may_have_been_sent(effect_id: &str) -> OrreryError {
    let message = format!("effect {effect_id} may have been sent; reconcile it");
    refused(ErrorCode::RevisionStale, message, "effect-unsettled")
}
