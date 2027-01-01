//! What the peer schemas call, from packages/core/src/peers.

use orrery_js::json::Value;
use orrery_js::string;
use orrery_schema::fields::{all_differ, has, items, number, text, time};
use orrery_schema::{Function, RefineCtx, path};

use crate::{PEER_LIMIT_CEILINGS, PEER_TOKEN_TTL_MS};

pub(super) static FUNCTIONS: &[Function] = &[
    Function::issues(
        "core/src/peers/envelope.ts#PeerEnvelopeSchema",
        "6f691e0145571f1c",
        check_envelope,
    ),
    Function::issues(
        "core/src/peers/events.ts#PeerEventSchema",
        "6ceb8f36f25acff9",
        |event, ctx| {
            let by = text(event, "by");
            if by == "operator" && !has(event, "principalId") {
                ctx.add_issue(path!["principalId"], "an operator's cancel names the operator");
            }
            if by == "sender" && has(event, "principalId") {
                ctx.add_issue(path!["principalId"], "a sender's cancel names no principal");
            }
        },
    ),
    Function::issues(
        "core/src/peers/limits.ts#PeerLimitsSchema",
        "50c59e0283e9f384",
        |limits, ctx| {
            if number(limits, "inboxWaitDefaultMs") > number(limits, "inboxWaitMaxMs") {
                ctx.add_issue(
                    path!["inboxWaitDefaultMs"],
                    "inboxWaitDefaultMs must not exceed inboxWaitMaxMs",
                );
            }
        },
    ),
    Function::issues(
        "core/src/peers/token.ts#PeerTokenClaimsSchema",
        "836d915ac689c3c2",
        |claims, ctx| {
            let lifetime = time(claims, "expiresAt") - time(claims, "issuedAt");
            if lifetime.is_nan() || lifetime <= 0.0 {
                ctx.add_issue(path!["expiresAt"], "expiresAt must be a time after issuedAt");
            } else if lifetime > PEER_TOKEN_TTL_MS as f64 {
                ctx.add_issue(
                    path!["expiresAt"],
                    format!("a token lives at most {PEER_TOKEN_TTL_MS} ms after issuedAt"),
                );
            }
        },
    ),
];

fn check_envelope(envelope: &Value, ctx: &mut RefineCtx) {
    let recipients = items(envelope, "recipients");
    if !all_differ(recipients) {
        ctx.add_issue(path!["recipients"], "a recipient is listed twice");
    }
    let sender = envelope.pointer("/sender/participantId");
    if sender.is_some_and(|sender| recipients.contains(sender)) {
        ctx.add_issue(path!["recipients"], "a participant cannot send to itself");
    }
    if string::byte_len(text(envelope, "body")) as i64 > PEER_LIMIT_CEILINGS.max_body_bytes {
        ctx.add_issue(path!["body"], "the body is larger than any limit allows");
    }
    let life = time(envelope, "expiresAt") - time(envelope, "createdAt");
    if life.is_nan() || life <= 0.0 {
        ctx.add_issue(path!["expiresAt"], "expiresAt must be a time after createdAt");
    } else if life > PEER_LIMIT_CEILINGS.ttl_ms as f64 {
        ctx.add_issue(path!["expiresAt"], "the time to live is longer than any limit allows");
    }
    if has(envelope, "inReplyTo") && text(envelope, "inReplyTo") == text(envelope, "messageId") {
        ctx.add_issue(path!["inReplyTo"], "a message cannot reply to itself");
    }
}
