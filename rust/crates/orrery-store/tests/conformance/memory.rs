//! The memory journal seam.

use futures_util::future::join_all;
use futures_util::join;
use orrery_model::{MemoryEvent, MemoryEventInput, MemoryEventPayload};
use orrery_store::{MemoryAppendOptions, MemoryJournal};
use pretty_assertions::assert_eq;

use super::*;

fn journal(backend: &impl Backend) -> Rc<dyn MemoryJournal> {
    backend.stores().memory.unwrap()
}

fn agent() -> Json {
    json!({ "kind": "agent" })
}

fn person() -> Json {
    json!({ "kind": "person", "actor": "casey" })
}

fn input(kind: &str, origin: Json, payload: Json) -> MemoryEventInput {
    typed(json!({ "type": kind, "origin": origin, "payload": payload }))
}

/// An entry as an agent proposes it, with some fields changed.
fn entry(id: &str, over: Json) -> Json {
    let mut entry = json!({
        "id": id,
        "kind": "convention",
        "owner": { "kind": "shared" },
        "place": { "kind": "everywhere" },
        "text": format!("text of {id}"),
        "sources": [{ "kind": "run", "ref": "run_1" }],
        "trust": "inferred",
        "level": "L1",
        "status": "proposed",
        "visibility": "private",
        "validFrom": "2026-12-01T00:00:00Z",
        "supersedes": [],
        "copies": [],
        "origin": agent(),
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z",
    });
    let fields = over.as_object().unwrap().clone();
    entry.as_object_mut().unwrap().extend(fields);
    entry
}

fn added_with(id: &str, over: Json) -> MemoryEventInput {
    input("memory.added", agent(), json!({ "entry": entry(id, over) }))
}

fn added(id: &str) -> MemoryEventInput {
    added_with(id, json!({}))
}

fn activated(entry_id: &str, origin: Json) -> MemoryEventInput {
    input("memory.activated", origin, json!({ "entryId": entry_id }))
}

fn forgotten(entry_id: &str, origin: Json) -> MemoryEventInput {
    input("memory.forgotten", origin, json!({ "entryId": entry_id }))
}

async fn append(journal: &dyn MemoryJournal, journal_id: &str, input: MemoryEventInput) -> Result<MemoryEvent> {
    journal.append(journal_id, input, MemoryAppendOptions::default()).await
}

async fn read(backend: &impl Backend, journal_id: &str) -> Vec<MemoryEvent> {
    journal(backend).read(journal_id).await.unwrap()
}

async fn seqs(backend: &impl Backend, journal_id: &str) -> Vec<i64> {
    read(backend, journal_id).await.iter().map(|event| event.seq).collect()
}

fn types(events: &[MemoryEvent]) -> Vec<&'static str> {
    events.iter().map(|event| event.payload.event_type().as_str()).collect()
}

/// The ids of the journal's entries.
async fn entries(backend: &impl Backend, journal_id: &str) -> Vec<String> {
    let state = journal(backend).state(journal_id).await.unwrap();
    sorted(state.entries.iter().map(|(id, _)| id.to_string()).collect())
}

/// Nothing the backend keeps, in the events or on disk, holds `secret`.
async fn assert_gone(backend: &impl Backend, secret: &str) {
    let events = read(backend, "ws").await;
    let text: String = events.iter().map(|event| orrery_js::json::stringify(event)).collect();
    assert!(!text.contains(secret), "{secret} is in {text}");
    if let Some(dir) = backend.dir() {
        assert!(!on_disk(dir, secret), "{secret} is on disk");
    }
}

pub async fn sequences_each_journal_gap_free_under_concurrent_appends_from_several_handles<B: Backend>() {
    let backend = B::create();
    let handles = [journal(&backend), journal(&backend)];
    let appends = (0..8).map(|i| {
        let handle = &handles[i % 2];
        async move { append(&**handle, &format!("ws-{}", i % 2), added(&format!("mem_{i}"))).await }
    });
    all(join_all(appends).await);
    for id in ["ws-0", "ws-1"] {
        assert_eq!(seqs(&backend, id).await, [0, 1, 2, 3]);
    }
    assert_eq!(sorted(journal(&backend).list().await.unwrap()), ["ws-0", "ws-1"]);
    assert_eq!(read(&backend, "ws-none").await, []);
    assert_eq!(entries(&backend, "ws-0").await, ["mem_0", "mem_2", "mem_4", "mem_6"]);
}

/// Under concurrency too.
pub async fn checks_every_append_against_the_entries_it_follows_and_writes_nothing_it_refuses<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    append(&*own, "ws", added("mem_1")).await.unwrap();
    // Two handles race to activate the same proposed entry: exactly one may win.
    let (one, two) = (journal(&backend), journal(&backend));
    let (first, second) = join!(
        append(&*one, "ws", activated("mem_1", agent())),
        append(&*two, "ws", activated("mem_1", agent())),
    );
    let mut lost: Vec<_> = [first, second].into_iter().filter(Result::is_err).collect();
    assert_eq!(lost.len(), 1);
    refused(lost.remove(0), ErrorCode::MemoryInvalid);
    refused(append(&*own, "ws", added("mem_1")).await, ErrorCode::MemoryInvalid);
    assert_eq!(types(&read(&backend, "ws").await), ["memory.added", "memory.activated"]);
}

pub async fn refuses_a_journal_id_that_could_name_a_path_or_another_spelling_of_one<B: Backend>() {
    let backend = B::create();
    let ids = [
        "../ws", "a/b", "", ".hidden", "a\\b", "Ws-1", "WS-1", "con", "nul", "com1", "lpt9", "-ws",
    ];
    for id in ids {
        refused(
            append(&*journal(&backend), id, added("mem_1")).await,
            ErrorCode::MemoryInvalid,
        );
    }
    assert_eq!(journal(&backend).list().await.unwrap(), Vec::<String>::new());
}

pub async fn keeps_journals_with_different_ids_apart<B: Backend>() {
    let backend = B::create();
    let ids = ["ws-1", "ws_1", "ws-10", "ws1", "1ws", "console"];
    for (i, id) in ids.iter().enumerate() {
        append(&*journal(&backend), id, added(&format!("mem_{i}")))
            .await
            .unwrap();
    }
    let listed = sorted(journal(&backend).list().await.unwrap());
    assert_eq!(listed, sorted(ids.map(str::to_owned).to_vec()));
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(entries(&backend, id).await, [format!("mem_{i}")]);
    }
}

pub async fn never_lets_a_caller_change_history_through_an_event_it_was_given<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    let returned = append(&*own, "ws", added("mem_1")).await.unwrap();
    let before = own.read("ws").await.unwrap();
    let mutate = |mut event: MemoryEvent| {
        event.seq = 99;
        if let MemoryEventPayload::MemoryAdded(added) = &mut event.payload {
            added.entry.text = "changed".to_owned();
            added.entry.sources.clear();
        }
    };
    mutate(returned);
    own.read("ws").await.unwrap().into_iter().for_each(mutate);
    assert_eq!(read(&backend, "ws").await, before);
    let state = journal(&backend).state("ws").await.unwrap();
    assert_eq!(state.entries["mem_1"].text, "text of mem_1");
    append(&*journal(&backend), "ws", activated("mem_1", agent()))
        .await
        .unwrap();
    assert_eq!(seqs(&backend, "ws").await, [0, 1]);
}

/// And changes no entry.
pub async fn purges_a_forgotten_entrys_content_to_redacted_events_at_the_same_seq<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    let zebra = json!({ "text": "the zebra password", "why": "zebra", "topic": "zebra-topic" });
    append(&*own, "ws", added_with("mem_1", zebra)).await.unwrap();
    append(&*own, "ws", added("mem_2")).await.unwrap();
    let stale = json!({ "entryId": "mem_1", "reason": "zebra moved" });
    let moved = json!({ "entryId": "mem_1", "from": "L1", "to": "L2", "reason": "zebra" });
    for input in [
        activated("mem_1", person()),
        input("memory.marked-stale", person(), stale),
        input("memory.level-moved", person(), moved),
        forgotten("mem_1", person()),
    ] {
        append(&*own, "ws", input).await.unwrap();
    }
    let before = own.read("ws").await.unwrap();
    let state = own.state("ws").await.unwrap();
    // A writer on another handle (another process) holds whatever it cached before the purge.
    let other = journal(&backend);
    assert_eq!(other.state("ws").await.unwrap().next_seq, 6);

    assert_eq!(journal(&backend).purge("ws", "mem_1").await.unwrap(), 3);
    let after = own.read("ws").await.unwrap();
    let frame = |event: &MemoryEvent| (event.id.clone(), event.seq, event.at.clone(), event.origin.clone());
    assert_eq!(
        after.iter().map(frame).collect::<Vec<_>>(),
        before.iter().map(frame).collect::<Vec<_>>()
    );
    assert_eq!(
        types(&after),
        [
            "memory.redacted",
            "memory.added",
            "memory.activated",
            "memory.redacted",
            "memory.redacted",
            "memory.forgotten",
        ]
    );
    assert_gone(&backend, "zebra").await;
    assert_eq!(own.state("ws").await.unwrap(), state);
    let tombstone = &state.forgotten["mem_1"];
    assert_eq!((&*tombstone.id, &tombstone.at), ("mem_1", &before[5].at));
    assert_eq!(orrery_js::json::to_value(&tombstone.origin), person());

    // Nothing left to remove: the journal is not touched again.
    assert_eq!(own.purge("ws", "mem_1").await.unwrap(), 0);
    assert_eq!(own.read("ws").await.unwrap(), after);
    append(&*other, "ws", activated("mem_2", person())).await.unwrap();
    assert_eq!(seqs(&backend, "ws").await, [0, 1, 2, 3, 4, 5, 6]);
}

pub async fn redacts_the_secrets_it_is_given_from_every_text_it_writes_and_nothing_else<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    let secret = "hunter2-zebra-token";
    let options = || MemoryAppendOptions {
        secrets: vec![json!(secret), json!("mem")],
        guard: None,
    };
    let over = json!({
        "status": "active",
        "topic": "mem-topic",
        "text": format!("the deploy key is {secret}"),
        "why": format!("seen as {secret}"),
        "sources": [{ "kind": "run", "ref": "mem_run", "quote": format!("export TOKEN={secret}") }],
    });
    own.append("ws", added_with("mem_1", over), options()).await.unwrap();
    let stale = json!({ "entryId": "mem_1", "reason": format!("rotated {secret}") });
    let stale = input("memory.marked-stale", agent(), stale);
    own.append("ws", stale, options()).await.unwrap();

    let state = journal(&backend).state("ws").await.unwrap();
    let stored = &state.entries["mem_1"];
    assert_eq!(stored.text, "the deploy key is [REDACTED]");
    assert_eq!(stored.why.as_deref(), Some("seen as [REDACTED]"));
    assert_eq!(
        orrery_js::json::to_value(&stored.sources),
        json!([{ "kind": "run", "ref": "mem_run", "quote": "export TOKEN=[REDACTED]" }])
    );
    // Ids, topics and refs are not text: a secret that happens to match part of one changes nothing.
    assert_eq!((&*stored.id, stored.topic.as_deref()), ("mem_1", Some("mem-topic")));
    let events = read(&backend, "ws").await;
    let payload = &orrery_js::json::to_value(&events[1])["payload"];
    assert_eq!(payload, &json!({ "entryId": "mem_1", "reason": "rotated [REDACTED]" }));
    assert_gone(&backend, secret).await;
    // Without secrets, text is kept as written.
    append(&*own, "ws", added("mem_2")).await.unwrap();
    assert_eq!(own.state("ws").await.unwrap().entries["mem_2"].text, "text of mem_2");
}

/// Nested values, numbers and lists.
pub async fn takes_secrets_in_the_shape_run_redaction_does<B: Backend>() {
    let backend = B::create();
    // Fixture values, not real secrets: a structured secret, a numeric PIN, a nested list.
    let options = MemoryAppendOptions {
        secrets: vec![
            json!({ "api": { "token": "nested-zebra-token" } }),
            json!(739_215),
            json!(["listed-zebra-value"]),
        ],
        guard: None,
    };
    // As in run records, a structured secret's keys are redacted too ("api", "token").
    let text = "the token nested-zebra-token, pin 739215, and listed-zebra-value";
    let input = added_with("mem_1", json!({ "text": text }));
    journal(&backend).append("ws", input, options).await.unwrap();
    // Read back through another handle: what was persisted, not what the append returned.
    let state = journal(&backend).state("ws").await.unwrap();
    let redacted = "the [REDACTED] [REDACTED], pin [REDACTED], and [REDACTED]";
    assert_eq!(state.entries["mem_1"].text, redacted);
    if let Some(dir) = backend.dir() {
        for value in ["nested-zebra-token", "739215", "listed-zebra-value"] {
            assert!(!on_disk(dir, value), "{value}");
        }
    }
}

/// The TypeScript also appends an input whose type changes between two reads; a value here has one type.
pub async fn never_appends_a_record_only_a_purge_writes<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    append(&*own, "ws", added("mem_1")).await.unwrap();
    let before = own.read("ws").await.unwrap();
    let mut shape = entry("mem_2", json!({}));
    for content in ["text", "sources", "kind", "place"] {
        shape.as_object_mut().unwrap().shift_remove(content);
    }
    let purged_at = "2026-12-02T00:00:00Z";
    for payload in [
        json!({ "was": "memory.added", "entry": shape, "purgedAt": purged_at }),
        json!({ "was": "memory.marked-stale", "entryId": "mem_1", "purgedAt": purged_at }),
    ] {
        let redacted = input("memory.redacted", agent(), payload);
        for journal_id in ["ws", "ws-new"] {
            let append = append(&*own, journal_id, redacted.clone()).await;
            refused(append, ErrorCode::MemoryInvalid);
        }
    }
    assert_eq!(own.read("ws").await.unwrap(), before);
    assert_eq!(own.list().await.unwrap(), ["ws"]);
    assert_eq!(own.state("ws").await.unwrap().placeholders.iter().count(), 0);
}

pub async fn refuses_to_purge_an_entry_that_is_not_forgotten_and_leaves_the_journal_as_it_was<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    append(&*own, "ws", added("mem_1")).await.unwrap();
    let before = own.read("ws").await.unwrap();
    for entry_id in ["mem_1", "mem_9"] {
        refused(own.purge("ws", entry_id).await, ErrorCode::MemoryInvalid);
    }
    refused(own.purge("Ws", "mem_1").await, ErrorCode::MemoryInvalid);
    assert_eq!(own.read("ws").await.unwrap(), before);
    assert_eq!(own.read("ws-none").await.unwrap(), []);
}

pub async fn purges_atomically_against_appends_from_other_handles<B: Backend>() {
    let backend = B::create();
    let own = journal(&backend);
    let zebra = added_with("mem_x", json!({ "text": "zebra" }));
    append(&*own, "ws", zebra).await.unwrap();
    append(&*own, "ws", forgotten("mem_x", agent())).await.unwrap();
    let handles: Vec<_> = (0..6).map(|_| journal(&backend)).collect();
    let appends = handles
        .iter()
        .enumerate()
        .map(|(i, handle)| async move { append(&**handle, "ws", added(&format!("mem_{i}"))).await });
    let purge = journal(&backend);
    let (appended, purged) = join!(join_all(appends), purge.purge("ws", "mem_x"));
    all(appended);
    purged.unwrap();
    let events = read(&backend, "ws").await;
    assert_eq!(seqs(&backend, "ws").await, (0..8).collect::<Vec<_>>());
    assert_eq!(types(&events)[0], "memory.redacted");
    assert_eq!(entries(&backend, "ws").await.len(), 6);
    assert_gone(&backend, "zebra").await;
}
