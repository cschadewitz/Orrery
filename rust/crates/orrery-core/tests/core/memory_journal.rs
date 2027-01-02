//! The memory journal's fold against the TypeScript (rust/vectors/memory/journal.rec.mjs): what
//! packages/core/test/memory-*.test.ts gives it, and walks over made-up events.

use orrery_base::{Json, OrreryError, Result, json};
use orrery_core::memory::*;
use orrery_js::json::to_value;
use orrery_model::*;
use orrery_vectors::{Answer, load};

use super::captured::{arg, error, need, optional, refusal_json};

pub fn state_json(state: &MemoryState) -> Json {
    fn object<'a, T: 'a>(items: impl IntoIterator<Item = (&'a String, &'a T)>, json: impl Fn(&'a T) -> Json) -> Json {
        Json::Object(items.into_iter().map(|(id, item)| (id.clone(), json(item))).collect())
    }
    json!({
        "nextSeq": state.next_seq,
        "entries": object(&*state.entries, |entry| to_value(&**entry)),
        "forgotten": object(&*state.forgotten, |gone| {
            json!({ "id": gone.id, "at": gone.at, "origin": to_value(&gone.origin) })
        }),
        "placeholders": object(&*state.placeholders, |held| {
            let mut out = to_value(&held.entry);
            out["copies"] = json!(held.copies);
            if let Some(by) = &held.superseded_by {
                out["supersededBy"] = json!(by);
            }
            out
        }),
        "consolidated": object(&*state.consolidated, |at| json!(at)),
        "held": object(&*state.held, |hold| {
            let mut out = json!({ "at": hold.at, "gate": hold.gate, "failed": hold.failed });
            if let Some(failure) = &hold.failure {
                out["failure"] = json!(failure);
            }
            out
        }),
    })
}

/// A state as the TypeScript wrote it.
pub fn state_from(state: Json) -> MemoryState {
    use std::sync::Arc;
    fn all<T>(state: &Json, key: &str, read: impl Fn(Json) -> T) -> Arc<indexmap::IndexMap<String, T>> {
        let items = state[key].as_object().unwrap().iter();
        Arc::new(items.map(|(id, item)| (id.clone(), read(item.clone()))).collect())
    }
    fn text(item: &Json, key: &str) -> Option<String> {
        item.get(key).and_then(Json::as_str).map(str::to_owned)
    }
    MemoryState {
        next_seq: state["nextSeq"].as_i64().unwrap(),
        entries: all(&state, "entries", |entry| {
            Arc::new(serde_json::from_value(entry).unwrap())
        }),
        forgotten: all(&state, "forgotten", |gone| {
            Arc::new(MemoryTombstone {
                id: text(&gone, "id").unwrap(),
                at: text(&gone, "at").unwrap(),
                origin: serde_json::from_value(gone["origin"].clone()).unwrap(),
            })
        }),
        placeholders: all(&state, "placeholders", |held| {
            Arc::new(MemoryPlaceholder {
                copies: serde_json::from_value(held["copies"].clone()).unwrap(),
                superseded_by: text(&held, "supersededBy"),
                entry: serde_json::from_value(held).unwrap(),
            })
        }),
        consolidated: all(&state, "consolidated", |at| at.as_str().unwrap().to_owned()),
        held: all(&state, "held", |hold| {
            Arc::new(MemoryHold {
                at: text(&hold, "at").unwrap(),
                gate: text(&hold, "gate").unwrap(),
                failed: hold["failed"].as_bool().unwrap(),
                failure: text(&hold, "failure"),
            })
        }),
    }
}

fn folded(result: Result<MemoryState>) -> Answer {
    match result {
        Ok(state) => Answer::json(&state_json(&state)),
        Err(e) => error(&e),
    }
}

#[test]
fn folds_every_journal_the_typescript_tests_fold() {
    load("memory/journal.reduce").check_values(|case| {
        let events: Vec<MemoryEvent> = need(case, 0);
        let state = arg(case, 1).map(state_from).unwrap_or_default();
        folded(reduce_memory(&events, &state))
    });
    load("memory/journal.apply").check_values(|case| {
        let state = state_from(need(case, 0));
        let before = state.clone();
        let answer = folded(apply_memory_event(&state, &need(case, 1)));
        assert_eq!(state, before, "{}: the state it was given changed", case.name);
        answer
    });
    load("memory/journal.entries").check_values(|case| {
        let entries = memory_entries(&state_from(need(case, 0)));
        Answer::json(&entries.iter().map(|entry| to_value(&**entry)).collect::<Vec<_>>())
    });
}

#[test]
fn redacts_as_the_typescript_does() {
    load("memory/journal.redact").check(|case| {
        let event: MemoryEvent = need(case, 0);
        optional(redact_memory_event(
            &event,
            &need::<String>(case, 1),
            &need::<String>(case, 2),
        ))
    });
}

fn move_json(made: &MemoryMove) -> Json {
    let mut out = match &made.kind {
        MemoryMoveKind::Written {
            status,
            level,
            replaced,
        } => json!({ "kind": "written", "status": status, "level": level, "replaced": replaced }),
        MemoryMoveKind::Held {
            gate,
            failed,
            failure: Some(failure),
        } => json!({ "kind": "held", "gate": gate, "failed": failed, "failure": failure }),
        MemoryMoveKind::Held { gate, failed, .. } => json!({ "kind": "held", "gate": gate, "failed": failed }),
        MemoryMoveKind::Activated { replaced } => json!({ "kind": "activated", "replaced": replaced }),
        MemoryMoveKind::Confirmed => json!({ "kind": "confirmed" }),
        MemoryMoveKind::Stale { reason } => json!({ "kind": "stale", "reason": reason }),
        MemoryMoveKind::Level { from, to, reason } => {
            json!({ "kind": "level", "from": from, "to": to, "reason": reason })
        }
        MemoryMoveKind::Superseded { by } => json!({ "kind": "superseded", "by": by }),
        MemoryMoveKind::Replaced { replaced } => json!({ "kind": "replaced", "replaced": replaced }),
    };
    out["at"] = json!(made.at);
    out["origin"] = to_value(&made.origin);
    out
}

fn purge(events: Vec<MemoryEvent>, state: &MemoryState) -> Vec<MemoryEvent> {
    state.forgotten.keys().fold(events, |events, id| {
        let purged = events
            .into_iter()
            .map(|event| redact_memory_event(&event, id, "2026-12-20T00:00:00.000Z").unwrap_or(event));
        purged.collect()
    })
}

#[test]
fn walks_as_the_typescript_does_with_every_refusal_and_purge() {
    load("memory/journal.walk").check_values(|case| {
        let drafts: Vec<Json> = case.input();
        let mut state = MemoryState::default();
        let mut applied: Vec<MemoryEvent> = Vec::new();
        let answers: Vec<Json> = (drafts.into_iter().enumerate())
            .map(|(step, mut event)| {
                event["id"] = json!(format!("mev_{step}"));
                event["at"] = json!(orrery_base::iso_from_ms(1_796_083_200_000 + step as i64 * 60_000));
                if event.get("seq").is_none() {
                    event["seq"] = json!(state.next_seq);
                }
                let event: MemoryEvent = serde_json::from_value(event).unwrap();
                match apply_memory_event(&state, &event) {
                    Ok(next) => {
                        state = next;
                        applied.push(event);
                        Json::Null
                    }
                    Err(error) => refusal_json(&error),
                }
            })
            .collect();
        let purged = purge(applied.clone(), &state);

        // However it is batched, whole or purged, a journal gives one state, and no fold changes the
        // state it was given.
        for (journal, size) in [(&applied, 1), (&applied, 7), (&purged, 1), (&purged, 5)] {
            let mut batched = MemoryState::default();
            for batch in journal.chunks(size) {
                let before = batched.clone();
                let copy = to_value(&state_json(&batched));
                batched = reduce_memory(batch, &batched).unwrap();
                assert_eq!(copy, state_json(&before));
            }
            assert_eq!(batched, state, "{} in batches of {size}", case.name);
        }

        let half = reduce_memory(&purged[..purged.len() / 2], &MemoryState::default()).unwrap();
        // The moves of each note that is left are the same whether or not the forgotten ones are purged.
        let moves = |entry: &std::sync::Arc<MemoryEntry>| {
            let moves = memory_moves(&purged, &entry.id);
            assert_eq!(moves, memory_moves(&applied, &entry.id), "{} {}", case.name, entry.id);
            moves.iter().map(move_json).collect::<Vec<_>>()
        };
        // A forgotten note has none, from its tombstone on.
        let forgotten = state.forgotten.keys().flat_map(|id| {
            [&applied, &purged].map(|events| memory_moves(events, id).iter().map(move_json).collect::<Vec<_>>())
        });
        Answer::json(&json!({
            "moves": {
                "kept": memory_entries(&state).iter().map(moves).collect::<Vec<_>>(),
                "forgotten": forgotten.collect::<Vec<_>>(),
            },
            "answers": answers,
            "state": state_json(&state),
            "purged": to_value(&purged),
            "half": state_json(&half),
            "order": memory_entries(&state).iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(),
        }))
    });
}

#[test]
fn a_purged_event_holds_nothing_the_entry_said() {
    let refused: OrreryError = apply_memory_event(
        &MemoryState::default(),
        &MemoryEventInput::new(
            MemoryOrigin::new(MemoryOriginKind::System),
            MemoryEventMemoryForgotten {
                entry_id: "mem_1".into(),
            },
        )
        .into_event("mev_0", 0, "2026-12-01T00:00:00.000Z"),
    )
    .unwrap_err();
    assert!(refused.is(orrery_base::ErrorCode::MemoryInvalid));

    let mut purges = 0;
    for case in load("memory/journal.walk").cases() {
        let answer: Json = case.answer.output();
        let state = state_from(answer["state"].clone());
        for event in answer["purged"].as_array().unwrap() {
            let text = event.to_string();
            for id in state.forgotten.keys() {
                assert!(!text.contains(&format!("\"text of {id}\"")), "{text}");
            }
            if event["type"] == "memory.redacted" {
                purges += 1;
                assert!(!text.contains("\"reason\""), "{text}");
                if event["payload"]["was"] != "memory.consolidated" {
                    for key in ["text", "sources", "topic", "place", "kind\":\"convention"] {
                        assert!(!text.contains(&format!("\"{key}\"")), "{key}: {text}");
                    }
                }
            }
        }
    }
    assert!(purges > 0);
}
