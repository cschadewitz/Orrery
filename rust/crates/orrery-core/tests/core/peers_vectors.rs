//! The peer rules against what the TypeScript answers (rust/vectors/peers).

use orrery_base::{Json, json};
use orrery_core::peers::*;
use orrery_js::json::to_value;
use orrery_model::*;
use orrery_vectors::Answer;
use serde::Deserialize;

#[derive(Deserialize)]
struct Walk {
    limits: Option<PeerLimits>,
    events: Vec<Json>,
}

pub fn state_json(state: &PeerScopeState) -> Json {
    let mut out = json!({
        "nextSeq": state.next_seq,
        "participants": state.participants.iter().map(|(id, p)| (id.clone(), to_value(&**p))).collect::<serde_json::Map<_, _>>(),
        "messages": state.messages.iter().map(|(id, m)| (id.clone(), record_json(m))).collect::<serde_json::Map<_, _>>(),
        "nextRecipientSeq": to_value(&*state.next_recipient_seq),
        "idempotency": state.idempotency.iter().map(|(id, keys)| {
            let keys = keys.iter().map(|(key, held)| {
                let mut out = json!({
                    "messageId": held.message_id, "contentHash": held.content_hash, "retentionMs": held.retention_ms,
                });
                if let Some(at) = &held.forget_after {
                    out["forgetAfter"] = json!(at);
                }
                (key.clone(), out)
            });
            (id.clone(), Json::Object(keys.collect()))
        }).collect::<serde_json::Map<_, _>>(),
        "admittedCount": state.admitted_count,
    });
    if let Some(scope) = &state.scope {
        out["scope"] = to_value(scope);
    }
    if let Some(at) = &state.last_at {
        out["lastAt"] = json!(at);
    }
    out
}

fn record_json(record: &PeerMessageRecord) -> Json {
    let mut envelope = to_value(&*record.envelope);
    envelope["v"] = json!(1);
    let mut out = json!({ "envelope": envelope, "deliveries": to_value(&record.deliveries) });
    if let Some(at) = &record.admitted_at {
        out["admittedAt"] = json!(at);
    }
    if let Some(at) = &record.ended_at {
        out["endedAt"] = json!(at);
    }
    out
}

#[test]
fn the_reducer_answers_and_folds_as_typescript_does() {
    orrery_vectors::load("peers/reducer.walk").check_values(|case| {
        let walk: Walk = case.input();
        let mut state = PeerScopeState::default();
        let mut applied = Vec::new();
        let answers: Vec<Json> = walk
            .events
            .into_iter()
            .map(|mut event| {
                if event.get("seq").is_none() {
                    event["seq"] = json!(state.next_seq);
                }
                let event: PeerEvent = serde_json::from_value(event).unwrap();
                match apply_peer_event(&state, &event, walk.limits.as_ref()) {
                    Ok(next) => {
                        state = next;
                        applied.push(event);
                        Json::Null
                    }
                    Err(error) => {
                        json!({ "code": error.code().as_str(), "message": error.message(), "details": error.details() })
                    }
                }
            })
            .collect();
        let last = state.last_at.as_deref().and_then(orrery_js::date::parse).unwrap_or(0);
        let options = PeerQueryOptions {
            max_delivery_attempts: Some(3),
        };
        let sweep = due_peer_sweep(&state, last + 30_000, options);
        let scope = peer_run_scope_id("run_ROOT");
        let claimable: Vec<Vec<String>> = ["A", "B", "C", "D", "OUT"]
            .iter()
            .map(|name| {
                let id = peer_participant_id(&scope, &format!("step_{name}"));
                claimable_peer_deliveries(&state, &id, last + 5_000, options)
                    .into_iter()
                    .map(|queued| queued.message.envelope.message_id.clone())
                    .collect()
            })
            .collect();
        Answer::json(&json!({
            "answers": answers,
            "state": state_json(&state),
            "replayed": replay_peer_events(&applied, &PeerScopeState::default()).unwrap() == state,
            "claimable": claimable,
            "sweep": {
                "expired": sweep.expired,
                "lapsed": sweep.lapsed.iter().map(|c| json!({ "recipient": c.recipient, "claimId": c.claim_id })).collect::<Vec<_>>(),
                "failed": sweep.failed.iter().map(|d| json!({ "messageId": d.message_id, "recipient": d.recipient })).collect::<Vec<_>>(),
            },
            "next": next_peer_sweep_at(&state, last),
        }))
    });
}

#[test]
fn hashes_content_as_typescript_does() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Content {
        recipients: Vec<String>,
        kind: PeerMessageKind,
        priority: PeerPriority,
        intent: PeerIntent,
        body: String,
        in_reply_to: Option<String>,
        thread_id: Option<String>,
        artifact_refs: Vec<PeerArtifactRef>,
    }
    orrery_vectors::load("peers/reducer.content-hash").check(|case| {
        let content: Content = case.input();
        Answer::json(&peer_content_hash(&PeerContent {
            recipients: &content.recipients,
            kind: content.kind,
            priority: content.priority,
            intent: content.intent,
            body: &content.body,
            in_reply_to: content.in_reply_to.as_deref(),
            thread_id: content.thread_id.as_deref(),
            artifact_refs: &content.artifact_refs,
        }))
    });
}
