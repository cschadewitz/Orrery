//! What the memory and view schemas accept and refuse: the rest of packages/core/test's
//! memory-reduce, memory-held-1941, agent-own-memory-1399 and ui-view-reduce tests.

use orrery_base::{Json, json};
use orrery_core::ui_view::ui_spec_digest;
use orrery_model::*;
use orrery_schema::{Parse as _, Schema};
use pretty_assertions::assert_eq;

const AT: &str = "2026-12-10T00:00:00.000Z";

fn entry(sources: Json) -> Json {
    json!({
        "id": "mem_1",
        "kind": "convention",
        "owner": { "kind": "user", "principal": "casey" },
        "place": { "kind": "project", "workspace": "ws" },
        "text": "Use pnpm.",
        "sources": sources,
        "trust": "inferred",
        "validFrom": AT,
        "origin": { "kind": "agent", "actor": "keeper", "runId": "run_1" },
        "createdAt": AT,
        "updatedAt": AT,
    })
}

#[test]
fn refuses_an_entry_without_sources() {
    let error = MEMORY_ENTRY_SCHEMA.safe_parse(&entry(json!([]))).unwrap_err();
    assert!(error.to_string().contains("at least one source"), "{error}");
}

#[test]
fn an_entry_defaults_to_a_private_proposed_l1_note() {
    let entry = MemoryEntry::parse(&entry(json!([{ "kind": "event", "ref": "ev_1" }]))).unwrap();
    assert_eq!(
        (entry.visibility, entry.status, entry.level),
        (MemoryVisibility::Private, MemoryStatus::Proposed, MemoryLevel::L1)
    );
}

/// As `memory.held` was to a reader from before it (#1941).
#[test]
fn a_record_the_reader_does_not_know_is_refused_rather_than_skipped() {
    let later = json!({
        "id": "mev_0", "seq": 0, "at": AT, "type": "memory.later",
        "origin": { "kind": "system", "runId": "run_1" },
        "payload": { "entryId": "mem_1", "gate": "review", "failed": false },
    });
    assert_eq!(
        MEMORY_EVENT_SCHEMA.safe_parse(&later).unwrap_err().issues[0].dotted(),
        "type"
    );
}

#[test]
fn a_hold_carries_no_text() {
    let held = |payload: Json| {
        MEMORY_EVENT_SCHEMA.safe_parse(&json!({
            "id": "mev_0", "seq": 0, "at": AT, "type": "memory.held",
            "origin": { "kind": "system", "runId": "run_1" }, "payload": payload,
        }))
    };
    let said = json!({ "entryId": "mem_1", "gate": "review", "failed": false, "reason": "the hook said so" });
    let kept = json!({ "entryId": "mem_1", "gate": "review", "failed": false });
    assert_eq!(held(said).unwrap()["payload"], kept);
    assert!(held(json!({ "entryId": "mem_1", "gate": "g".repeat(65), "failed": false })).is_err());
}

fn sent() -> Json {
    json!({
        "asked": "off",
        "switch": "claude-code-settings",
        "sent": "off",
        "effect": "unknown",
        "acceptanceCoveredAdapter": true,
        "agentInfo": { "name": "@agentclientprotocol/claude-agent-acp", "version": "0.109.1" },
    })
}
fn none() -> Json {
    json!({ "asked": "off", "switch": "none", "effect": "assumed-on", "acceptanceCoveredAdapter": false })
}

#[test]
fn the_own_memory_record_is_carried_on_agent_session_opened_and_the_event_is_valid_without_it() {
    let opened = |own_memory: Option<Json>| {
        let mut event = json!({
            "id": "evt_1", "seq": 1, "runId": "run_1", "at": AT, "type": "agent.session.opened",
            "payload": {
                "stepRunId": "step_1", "sessionId": "sess_1", "agentId": "claude", "hostId": "local", "cwd": "/w",
            },
        });
        if let Some(own_memory) = own_memory {
            event["payload"]["ownMemory"] = own_memory;
        }
        ORRERY_EVENT_SCHEMA.safe_parse(&event).unwrap()["payload"].clone()
    };
    assert_eq!(opened(Some(sent()))["ownMemory"], sent());
    assert_eq!(opened(Some(none()))["ownMemory"], none());
    assert!(opened(None).get("ownMemory").is_none());
}

fn changed(mut record: Json, key: &str, value: Json) -> bool {
    record[key] = value;
    AGENT_OWN_MEMORY_RECORD_SCHEMA.accepts(&record)
}

#[test]
fn never_records_a_sent_switch_as_having_taken_effect() {
    for effect in ["assumed-on", "off", "on"] {
        assert!(!changed(sent(), "effect", json!(effect)), "{effect}");
    }
    // The earlier shape, which read as an observation, is refused.
    assert!(!changed(sent(), "state", json!("off")));
}

#[test]
fn assumes_memory_on_where_no_switch_was_set_with_no_value_sent_and_no_coverage_claimed() {
    assert!(!changed(none(), "effect", json!("unknown")));
    assert!(!changed(none(), "sent", json!("off")));
    assert!(!changed(none(), "acceptanceCoveredAdapter", json!(true)));
    let mut unsent = sent();
    unsent.as_object_mut().unwrap().remove("sent");
    let error = AGENT_OWN_MEMORY_RECORD_SCHEMA.safe_parse(&unsent).unwrap_err();
    assert_eq!(error.issues[0].dotted(), "sent");
    assert_eq!(
        error.issues[0].message,
        "sent is the value of the switch Orrery set, and only that"
    );
}

#[test]
fn a_view_id_has_one_spelling() {
    let view = "view_01JEXAMP1E0000000000000000";
    let accepts = |id: &str| UI_VIEW_ID_SCHEMA.accepts(&json!(id));
    assert!(accepts(view));
    for id in [
        &view.to_lowercase(),
        "view_01jEXAMP1E0000000000000000",
        "con",
        "nul",
        "com1",
        "lpt9",
        "aux",
        "",
        "view_",
        &format!("{view}0"),
        &format!("../{view}"),
        &format!("{view}/x"),
        "VIEW_01JEXAMP1E0000000000000000",
        "run_01JEXAMP1E0000000000000000",
        // Crockford base32 has no I, L, O or U: a look-alike is not an id either.
        "view_01JEXAMPLE0000000000000000",
    ] {
        assert!(!accepts(id), "{id}");
    }
}

#[test]
fn a_credential_id_is_one_bounded_token() {
    let author = |id: &str| json!({ "kind": "person", "principal": "casey", "credentialId": id });
    assert!(UI_VIEW_AUTHOR_SCHEMA.accepts(&author("cred_owner001")));
    assert!(!UI_VIEW_AUTHOR_SCHEMA.accepts(&author("two words")));
}

#[test]
fn text_past_its_bounds_never_parses_as_an_event_of_a_view() {
    let schema: &Schema = &UI_VIEW_EVENT_SCHEMA;
    let parse = |payload: Json, kind: &str| {
        let author = json!({ "kind": "person", "principal": "casey" });
        schema
            .accepts(&json!({ "id": "vev_x", "seq": 0, "at": AT, "type": kind, "author": author, "payload": payload }))
    };
    let limits = UI_VIEW_LIMITS;
    let long = |max: i64, over: i64| "x".repeat((max + over) as usize);
    let digest = ui_spec_digest("x");
    let revised = |key: &str, value: Json| {
        let mut payload = json!({ "number": 2, "spec": "{}", "digest": digest });
        payload[key] = value;
        parse(payload, "view.revised")
    };
    assert!(parse(json!({ "title": long(limits.title_chars, 0) }), "view.renamed"));
    for title in [&long(limits.title_chars, 1), "two\nlines", ""] {
        assert!(!parse(json!({ "title": title }), "view.renamed"));
    }
    let said = |over| json!({ "revision": 1, "text": long(limits.feedback_chars, over) });
    assert!(parse(said(0), "view.feedback.added"));
    assert!(!parse(said(1), "view.feedback.added"));
    assert!(revised("note", json!(long(limits.note_chars, 0))));
    assert!(!revised("note", json!(long(limits.note_chars, 1))));
    let addresses = |count: i64| json!((0..count).map(|i| format!("f{i}")).collect::<Vec<_>>());
    assert!(revised("addresses", addresses(limits.addresses)));
    assert!(!revised("addresses", addresses(limits.addresses + 1)));
    assert!(!revised("spec", json!(long(limits.spec_bytes, 1))));
}
