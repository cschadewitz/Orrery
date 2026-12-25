//! What the schemas of packages/core/src/peers check beyond their shapes: a message's envelope, an
//! operator's cancel, a pair of wait limits, and a capability token's lifetime.

use std::collections::HashSet;

use orrery_js::{date, json::Value};
use orrery_schema::{Function, RefineCtx};

use crate::{PEER_LIMIT_CEILINGS, PEER_TOKEN_TTL_MS};

pub static FUNCTIONS: &[Function] = &[
    Function::issues(
        "core/src/peers/envelope.ts#PeerEnvelopeSchema",
        "6f691e0145571f1c",
        envelope,
    ),
    Function::issues(
        "core/src/peers/events.ts#PeerEventSchema",
        "6ceb8f36f25acff9",
        cancelled,
    ),
    Function::issues("core/src/peers/limits.ts#PeerLimitsSchema", "50c59e0283e9f384", limits),
    Function::issues(
        "core/src/peers/token.ts#PeerTokenClaimsSchema",
        "836d915ac689c3c2",
        token,
    ),
];

/// `Date.parse(value[key])`, `None` where it is `NaN`.
fn time(value: &Value, key: &str) -> Option<i64> {
    date::parse(value[key].as_str()?)
}

fn envelope(envelope: &Value, ctx: &mut RefineCtx) {
    let recipients = envelope["recipients"].as_array().map_or(&[][..], Vec::as_slice);
    if recipients.iter().collect::<HashSet<_>>().len() != recipients.len() {
        ctx.add_issue(["recipients"], "a recipient is listed twice");
    }
    if recipients.contains(&envelope["sender"]["participantId"]) {
        ctx.add_issue(["recipients"], "a participant cannot send to itself");
    }
    // A body's length is its UTF-8 bytes.
    if envelope["body"].as_str().map_or(0, str::len) as i64 > PEER_LIMIT_CEILINGS.max_body_bytes {
        ctx.add_issue(["body"], "the body is larger than any limit allows");
    }
    match (time(envelope, "createdAt"), time(envelope, "expiresAt")) {
        (Some(created), Some(expires)) if expires > created => {
            if expires - created > PEER_LIMIT_CEILINGS.ttl_ms {
                ctx.add_issue(["expiresAt"], "the time to live is longer than any limit allows");
            }
        }
        _ => ctx.add_issue(["expiresAt"], "expiresAt must be a time after createdAt"),
    }
    if envelope.get("inReplyTo") == envelope.get("messageId") {
        ctx.add_issue(["inReplyTo"], "a message cannot reply to itself");
    }
}

/// `message.cancelled`.
fn cancelled(event: &Value, ctx: &mut RefineCtx) {
    let named = event.get("principalId").is_some();
    if event["by"] == "operator" && !named {
        ctx.add_issue(["principalId"], "an operator's cancel names the operator");
    }
    if event["by"] == "sender" && named {
        ctx.add_issue(["principalId"], "a sender's cancel names no principal");
    }
}

/// Checked where both are stated; `resolve_peer_limits` checks the effective pair.
fn limits(limits: &Value, ctx: &mut RefineCtx) {
    let wait = |name: &str| limits.get(name).and_then(Value::as_f64);
    if let (Some(default), Some(max)) = (wait("inboxWaitDefaultMs"), wait("inboxWaitMaxMs"))
        && default > max
    {
        ctx.add_issue(
            ["inboxWaitDefaultMs"],
            "inboxWaitDefaultMs must not exceed inboxWaitMaxMs",
        );
    }
}

fn token(claims: &Value, ctx: &mut RefineCtx) {
    let lifetime = time(claims, "expiresAt").zip(time(claims, "issuedAt"));
    let lifetime = lifetime.map_or(0, |(expires, issued)| expires - issued);
    if lifetime <= 0 {
        ctx.add_issue(["expiresAt"], "expiresAt must be a time after issuedAt");
    } else if lifetime > PEER_TOKEN_TTL_MS {
        let message = format!("a token lives at most {PEER_TOKEN_TTL_MS} ms after issuedAt");
        ctx.add_issue(["expiresAt"], message);
    }
}
