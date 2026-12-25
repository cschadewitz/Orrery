//! The view journal (#1966, incubating flag `agent-ui`): appends checked against the reducer for the
//! sequence they follow, purge and compaction by rewrite, and a store that is left as it was until
//! somebody writes a view.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use futures_util::future::join_all;
use futures_util::join;
use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_core::ids::{IdPrefix, new_id, new_id_at};
use orrery_core::ui_view::{UiViewState, seal_ui_spec};
use orrery_js::json as js;
use orrery_model::{UI_VIEW_LIMITS, UiViewEvent, UiViewEventInput, UiViewEventPayload, UiViewStatus};
use orrery_store::{
    InMemoryUiViewJournal, JsonlUiViewJournal, UI_VIEW_JOURNAL_DIR, UI_VIEW_PURGE_REMAINS, UiViewAppendOptions,
    UiViewJournal, UiViewJournalOptions, UiViewPurgeResult, file_stores,
};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, read, typed, write};

fn casey() -> Json {
    json!({ "kind": "person", "principal": "casey" })
}

fn agent() -> Json {
    json!({ "kind": "agent", "principal": "casey" })
}

fn input(kind: &str, author: Json, payload: Json) -> UiViewEventInput {
    typed(json!({ "type": kind, "author": author, "payload": payload }))
}

/// `payload` with the sealed spec of a view called `title`.
fn with_spec(mut payload: Json, title: &str) -> Json {
    let sealed = seal_ui_spec(&json!({ "title": title, "root": { "id": "root", "kind": "stack" } })).unwrap();
    payload["spec"] = json!(sealed.spec);
    payload["digest"] = json!(sealed.digest);
    payload
}

fn created(view_id: &str) -> UiViewEventInput {
    created_as(view_id, "Active work")
}

fn created_as(view_id: &str, title: &str) -> UiViewEventInput {
    let payload = json!({ "viewId": view_id, "owner": "casey", "title": title });
    input("view.created", agent(), with_spec(payload, title))
}

fn revised(number: i64) -> UiViewEventInput {
    revised_with(json!({ "number": number }))
}

fn revised_with(payload: Json) -> UiViewEventInput {
    let title = format!("Revision {}", payload["number"]);
    input("view.revised", agent(), with_spec(payload, &title))
}

fn comment(text: &str) -> UiViewEventInput {
    let payload = json!({ "revision": 1, "text": text });
    input("view.feedback.added", casey(), payload)
}

fn activated(revision: i64) -> UiViewEventInput {
    input("view.activated", casey(), json!({ "revision": revision }))
}

fn deleted() -> UiViewEventInput {
    input("view.deleted", casey(), json!({}))
}

async fn put(journal: &dyn UiViewJournal, view_id: &str, input: UiViewEventInput) -> Result<UiViewEvent> {
    journal.append(view_id, input, UiViewAppendOptions::default()).await
}

/// `details.reason` of a refusal.
#[track_caller]
fn reason<T>(result: Result<T>) -> String {
    let error = result.err().expect("it succeeded");
    assert_code::<()>(Err(error.clone()), ErrorCode::UiViewInvalid);
    error
        .detail("reason")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// The events of `read`, as JSON.
fn text(events: &[UiViewEvent]) -> String {
    events.iter().map(|event| js::stringify(event) + "\n").collect()
}

fn title(state: &UiViewState) -> &str {
    &state.view.as_ref().unwrap().title
}

fn seqs(events: &[UiViewEvent]) -> Vec<i64> {
    events.iter().map(|event| event.seq).collect()
}

fn on_disk(dir: &str) -> JsonlUiViewJournal {
    JsonlUiViewJournal::new(dir, UiViewJournalOptions::default())
}

struct Opened<'a> {
    journal: &'a dyn UiViewJournal,
    clock: &'a FakeClock,
    /// Where it is on disk.
    dir: Option<&'a TempDir>,
}

async fn each_backend(test: impl AsyncFn(Opened<'_>)) {
    let clock = Rc::new(FakeClock::new());
    let options = |clock: &Rc<FakeClock>| UiViewJournalOptions {
        clock: Some(clock.clone()),
        logger: None,
    };
    let journal = InMemoryUiViewJournal::new(options(&clock));
    test(Opened {
        journal: &journal,
        clock: &clock,
        dir: None,
    })
    .await;
    let clock = Rc::new(FakeClock::new());
    let dir = TempDir::new();
    let journal = JsonlUiViewJournal::new(dir.path(), options(&clock));
    test(Opened {
        journal: &journal,
        clock: &clock,
        dir: Some(&dir),
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn appends_checked_events_and_replays_to_the_state_it_had() {
    each_backend(async |Opened { journal, clock, .. }| {
        let id = new_id_at(IdPrefix::UiView, orrery_base::Clock::now(clock) as u64);
        let first = put(journal, &id, created(&id)).await.unwrap();
        assert_eq!(first.seq, 0);
        assert_eq!(js::to_value(&first.author), agent());
        assert!(matches!(first.payload, UiViewEventPayload::ViewCreated(_)));
        assert!(first.id.starts_with("vev_"));
        clock.advance(1000);
        let second = revised_with(json!({ "number": 2, "note": "Added a table." }));
        put(journal, &id, second).await.unwrap();
        put(journal, &id, activated(2)).await.unwrap();
        put(journal, &id, input("view.pinned", casey(), json!({})))
            .await
            .unwrap();

        let state = journal.state(&id).await.unwrap();
        assert_eq!(state.next_seq, 4);
        let view = state.view.unwrap();
        assert_eq!((&*view.id, &*view.owner), (&*id, "casey"));
        assert_eq!((view.status, view.pinned), (UiViewStatus::Kept, true));
        assert_eq!((view.current_revision, view.latest_revision), (2, 2));
        assert_eq!(seqs(&journal.read(&id).await.unwrap()), [0, 1, 2, 3]);
        assert_eq!(journal.list().await.unwrap(), [&*id]);
        // A view never written reads as empty, and is not listed.
        let other = new_id(IdPrefix::UiView);
        assert_eq!(journal.read(&other).await.unwrap(), []);
        assert!(journal.state(&other).await.unwrap().view.is_none());
        assert_eq!(journal.list().await.unwrap(), [&*id]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_a_change_the_reducer_refuses_and_writes_nothing() {
    each_backend(async |Opened { journal, .. }| {
        let id = new_id(IdPrefix::UiView);
        put(journal, &id, created(&id)).await.unwrap();
        assert_eq!(reason(put(journal, &id, activated(7)).await), "revision-missing");
        assert_eq!(reason(put(journal, &id, revised(5)).await), "revision-stale");
        let kept = input("view.kept", agent(), json!({}));
        assert_eq!(reason(put(journal, &id, kept).await), "author");
        assert_eq!(reason(put(journal, &id, created(&id)).await), "exists");
        put(journal, &id, deleted()).await.unwrap();
        assert_eq!(reason(put(journal, &id, revised(2)).await), "deleted");
        assert_eq!(journal.read(&id).await.unwrap().len(), 2);
    })
    .await;
}

/// The last case of the TypeScript, an extra field that JSON cannot hold, has no input type here.
#[tokio::test(flavor = "local")]
async fn refuses_an_event_that_is_not_one_another_views_creation_a_redacted_event_bad_data() {
    each_backend(async |Opened { journal, .. }| {
        let (id, other) = (new_id(IdPrefix::UiView), new_id(IdPrefix::UiView));
        assert_eq!(reason(put(journal, &id, created(&other)).await), "event");
        let payload = json!({ "was": "view.created", "viewId": id, "owner": "casey", "purgedAt": "x" });
        let redacted = input("view.redacted", casey(), payload);
        assert_eq!(reason(put(journal, &id, redacted).await), "event");
        let untitled = input("view.renamed", casey(), json!({ "title": "" }));
        assert_eq!(reason(put(journal, &id, untitled).await), "event");
        assert_eq!(journal.read(&id).await.unwrap(), []);
        assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn takes_a_view_id_in_its_one_spelling_only_no_other_case_device_name_or_path() {
    each_backend(async |Opened { journal, .. }| {
        let id = new_id(IdPrefix::UiView);
        let bad_ids = [
            &*id.to_lowercase(),
            "con",
            "nul",
            "com1",
            "aux",
            &format!("../{id}"),
            &format!("{id}/x"),
            "",
            "view_",
            "run_01JEXAMP1E0000000000000000",
        ];
        for bad in bad_ids {
            assert_eq!(reason(put(journal, bad, created(&id)).await), "event", "{bad}");
            assert_eq!(reason(journal.read(bad).await), "event", "{bad}");
            assert_eq!(reason(journal.state(bad).await.map(|_| ())), "event", "{bad}");
            assert_eq!(reason(journal.purge(bad).await), "event", "{bad}");
            assert_eq!(reason(journal.compact(bad).await), "event", "{bad}");
        }
        assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
    })
    .await;
}

/// The input is the journal's own here, so only a returned event is left to change.
#[tokio::test(flavor = "local")]
async fn keeps_its_own_copy_changing_a_returned_event_changes_no_history() {
    each_backend(async |Opened { journal, .. }| {
        let id = new_id(IdPrefix::UiView);
        let mut event = put(journal, &id, created(&id)).await.unwrap();
        let UiViewEventPayload::ViewCreated(payload) = &mut event.payload else {
            panic!("{event:?}");
        };
        payload.title = "Changed after the answer".to_owned();
        assert_eq!(title(&journal.state(&id).await.unwrap()), "Active work");
    })
    .await;
}

/// One of two proposals of revision 2 landed, and the other was told what the latest is.
#[track_caller]
fn one_lands(results: [Result<UiViewEvent>; 2]) {
    let mut lost = results
        .into_iter()
        .filter_map(Result::err)
        .collect::<Vec<OrreryError>>();
    assert_eq!(lost.len(), 1);
    let lost = lost.remove(0);
    assert_eq!(lost.detail("latestRevision"), Some(&json!(2)));
    assert_eq!(reason::<()>(Err(lost)), "revision-stale");
}

#[tokio::test(flavor = "local")]
async fn rechecks_an_append_that_lost_its_sequence_number_instead_of_landing_it_unchecked() {
    each_backend(async |Opened { journal, .. }| {
        let id = new_id(IdPrefix::UiView);
        put(journal, &id, created(&id)).await.unwrap();
        // Two writers both read latest = 1 and both propose revision 2: exactly one lands.
        let (one, two) = join!(put(journal, &id, revised(2)), put(journal, &id, revised(2)));
        one_lands([one, two]);
        // Many independent changes at once all land, each checked for the sequence it follows.
        let texts: Vec<_> = (0..12).map(|i| format!("comment {i}")).collect();
        let comments = join_all(texts.iter().map(|text| put(journal, &id, comment(text)))).await;
        let landed: HashSet<_> = comments.into_iter().map(|event| event.unwrap().seq).collect();
        assert_eq!(landed.len(), 12);
        assert_eq!(seqs(&journal.read(&id).await.unwrap()), (0..14).collect::<Vec<_>>());
        assert_eq!(journal.state(&id).await.unwrap().view.unwrap().feedback.len(), 12);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn runs_the_guard_under_the_write_lock_and_writes_nothing_when_it_refuses() {
    each_backend(async |Opened { journal, .. }| {
        let id = new_id(IdPrefix::UiView);
        let calls = Rc::new(Cell::new(0));
        let counted = calls.clone();
        let count = UiViewAppendOptions {
            guard: Some(Rc::new(move || {
                counted.set(counted.get() + 1);
                Ok(())
            })),
        };
        journal.append(&id, created(&id), count).await.unwrap();
        assert_eq!(calls.get(), 1);
        let refuse = UiViewAppendOptions {
            guard: Some(Rc::new(|| {
                Err(OrreryError::new(ErrorCode::RunState, "the credential was revoked"))
            })),
        };
        assert_code(journal.append(&id, revised(2), refuse).await, ErrorCode::RunState);
        assert_eq!(journal.read(&id).await.unwrap().len(), 1);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn purges_a_deleted_view_no_text_left_and_the_id_owner_and_times_still_replay() {
    let secrets = [
        "Quarterly",
        "Renamed",
        "nobody should keep",
        "own words",
        "secret-node",
        "Revision",
        "sha256:",
        "stack",
    ];
    each_backend(async |Opened { journal, clock, dir }| {
        let id = new_id(IdPrefix::UiView);
        put(journal, &id, created_as(&id, "Quarterly numbers")).await.unwrap();
        clock.advance(1000);
        let noted = revised_with(json!({ "number": 2, "note": "A note nobody should keep." }));
        put(journal, &id, noted).await.unwrap();
        let payload = json!({ "revision": 2, "nodeId": "secret-node", "text": "The comment's own words." });
        let comment = put(journal, &id, input("view.feedback.added", casey(), payload))
            .await
            .unwrap();
        let renamed = input("view.renamed", casey(), json!({ "title": "Renamed numbers" }));
        put(journal, &id, renamed).await.unwrap();
        let answered = revised_with(json!({ "number": 3, "addresses": [comment.id] }));
        put(journal, &id, answered).await.unwrap();
        put(journal, &id, activated(3)).await.unwrap();

        // Not deleted yet: refused, and nothing changes.
        assert_eq!(reason(journal.purge(&id).await), "not-deleted");
        assert_eq!(title(&journal.state(&id).await.unwrap()), "Renamed numbers");

        clock.advance(1000);
        put(journal, &id, deleted()).await.unwrap();
        let before = journal.state(&id).await.unwrap();
        let events = journal.read(&id).await.unwrap();
        clock.advance(1000);
        let purged = |rewritten| UiViewPurgeResult {
            rewritten,
            remains: UI_VIEW_PURGE_REMAINS,
        };
        assert_eq!(journal.purge(&id).await.unwrap(), purged(5));
        let remains: Vec<_> = UI_VIEW_PURGE_REMAINS.iter().map(|remains| remains.as_str()).collect();
        assert_eq!(remains, ["backups", "exported-copies"]);

        let after = journal.read(&id).await.unwrap();
        for secret in secrets {
            assert!(!text(&after).contains(secret), "{secret}");
        }
        let frame = |event: &UiViewEvent| (event.id.clone(), event.seq, event.at.clone(), event.author.clone());
        assert_eq!(
            after.iter().map(frame).collect::<Vec<_>>(),
            events.iter().map(frame).collect::<Vec<_>>()
        );
        let state = journal.state(&id).await.unwrap();
        assert_eq!(state, before);
        let tombstone = state.deleted.unwrap();
        assert_eq!((&*tombstone.id, &*tombstone.owner), (&*id, "casey"));
        assert_eq!(tombstone.created_at, events[0].at);
        assert_eq!(tombstone.deleted_at, events[events.len() - 1].at);
        assert_eq!(js::to_value(&tombstone.deleted_by), casey());
        if let Some(dir) = dir {
            let file = read(&dir.join(&format!("{UI_VIEW_JOURNAL_DIR}/{id}.jsonl")));
            for secret in secrets {
                assert!(!file.contains(secret), "{secret}");
            }
            assert_eq!(file.trim().split('\n').count(), events.len());
        }

        // Again: nothing left to remove. And a purged journal takes nothing new.
        assert_eq!(journal.purge(&id).await.unwrap(), purged(0));
        assert_eq!(reason(put(journal, &id, revised(4)).await), "deleted");
        assert_eq!(journal.list().await.unwrap(), [&*id]);
        // A view that was never written is not one to purge.
        assert_eq!(reason(journal.purge(&new_id(IdPrefix::UiView)).await), "not-deleted");
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn compacts_the_revisions_the_quota_dropped_out_of_the_log_and_the_view_replays_the_same() {
    each_backend(async |Opened { journal, .. }| {
        let id = new_id(IdPrefix::UiView);
        put(journal, &id, created(&id)).await.unwrap();
        assert_eq!(journal.compact(&id).await.unwrap(), 0);
        let (extra, held) = (4, UI_VIEW_LIMITS.revisions);
        for number in 2..=held + extra {
            put(journal, &id, revised(number)).await.unwrap();
        }
        let before = journal.state(&id).await.unwrap();
        assert_eq!(before.view.as_ref().unwrap().revisions.len() as i64, held);
        assert_eq!(journal.compact(&id).await.unwrap() as i64, extra);
        assert_eq!(journal.state(&id).await.unwrap(), before);
        let events = journal.read(&id).await.unwrap();
        let specs = events.iter().filter(|event| {
            use UiViewEventPayload::{ViewCreated, ViewRevised};
            matches!(event.payload, ViewCreated(_) | ViewRevised(_))
        });
        assert_eq!(specs.count() as i64, held);
        assert_eq!(journal.compact(&id).await.unwrap(), 0);
        // The journal goes on from where it was.
        put(journal, &id, revised(held + extra + 1)).await.unwrap();
        let latest = journal.state(&id).await.unwrap().view.unwrap().latest_revision;
        assert_eq!(latest, held + extra + 1);
        assert_eq!(journal.compact(&new_id(IdPrefix::UiView)).await.unwrap(), 0);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn on_disk_is_one_file_per_view_and_a_second_handle_reads_what_the_first_wrote() {
    let dir = TempDir::new();
    let id = new_id(IdPrefix::UiView);
    put(&on_disk(dir.path()), &id, created(&id)).await.unwrap();
    assert_eq!(names_in(&dir.join(UI_VIEW_JOURNAL_DIR)), [format!("{id}.jsonl")]);
    let second = on_disk(dir.path());
    let view = second.state(&id).await.unwrap().view.unwrap();
    assert_eq!(
        (&*view.id, &*view.title, view.current_revision),
        (&*id, "Active work", 1)
    );
    put(&second, &id, revised(2)).await.unwrap();
    let view = on_disk(dir.path()).state(&id).await.unwrap().view.unwrap();
    assert_eq!(view.latest_revision, 2);
}

#[tokio::test(flavor = "local")]
async fn on_disk_rechecks_across_two_handles_on_one_store_as_two_processes_would() {
    let dir = TempDir::new();
    let id = new_id(IdPrefix::UiView);
    let (a, b) = (on_disk(dir.path()), on_disk(dir.path()));
    put(&a, &id, created(&id)).await.unwrap();
    let (one, two) = join!(put(&a, &id, revised(2)), put(&b, &id, revised(2)));
    one_lands([one, two]);
    // Independent changes from both handles at once all land, each at its own sequence number.
    let texts = ["a1", "b1", "a2", "b2", "a3", "b3"];
    let comments = texts.map(|text| put(if text.starts_with('a') { &a } else { &b }, &id, comment(text)));
    for landed in join_all(comments).await {
        landed.unwrap();
    }
    assert_eq!(seqs(&a.read(&id).await.unwrap()), (0..8).collect::<Vec<_>>());
    let view = b.state(&id).await.unwrap().view.unwrap();
    let mut kept: Vec<_> = view.feedback.iter().map(|item| &*item.text).collect();
    kept.sort_unstable();
    assert_eq!(kept, ["a1", "a2", "a3", "b1", "b2", "b3"]);
}

#[tokio::test(flavor = "local")]
async fn on_disk_creates_nothing_until_a_view_is_written_constructing_reading_listing_purging() {
    let dir = TempDir::new();
    let journal = on_disk(dir.path());
    let id = new_id(IdPrefix::UiView);
    assert_eq!(journal.read(&id).await.unwrap(), []);
    assert_eq!(journal.state(&id).await.unwrap().next_seq, 0);
    assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
    assert_eq!(journal.compact(&id).await.unwrap(), 0);
    assert_code(journal.purge(&id).await, ErrorCode::UiViewInvalid);
    let kept = input("view.kept", casey(), json!({}));
    assert_code(put(&journal, &id, kept).await, ErrorCode::UiViewInvalid);
    assert_eq!(names_in(dir.path()), Vec::<String>::new());
}

#[tokio::test(flavor = "local")]
async fn on_disk_reads_nothing_where_the_directory_is_a_file_and_cannot_write_there() {
    let dir = TempDir::new();
    write(&dir.join(UI_VIEW_JOURNAL_DIR), "a file");
    let journal = on_disk(dir.path());
    let id = new_id(IdPrefix::UiView);
    assert_eq!(journal.read(&id).await.unwrap(), []);
    assert_eq!(journal.state(&id).await.unwrap().next_seq, 0);
    assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
    assert_code(journal.purge(&id).await, ErrorCode::UiViewInvalid);
    assert!(put(&journal, &id, created(&id)).await.is_err());
    assert_eq!(read(&dir.join(UI_VIEW_JOURNAL_DIR)), "a file");
}

#[tokio::test(flavor = "local")]
async fn on_disk_is_not_opened_by_the_store_itself() {
    let dir = TempDir::new();
    let memory = file_stores(dir.path(), None, None).unwrap().memory.unwrap();
    memory.list().await.unwrap();
    memory.state("workspace").await.unwrap();
    assert!(!names_in(dir.path()).contains(&UI_VIEW_JOURNAL_DIR.to_owned()));
}

#[tokio::test(flavor = "local")]
async fn on_disk_lists_only_journals_named_by_a_view_id() {
    let dir = TempDir::new();
    let journal = on_disk(dir.path());
    let id = new_id(IdPrefix::UiView);
    put(&journal, &id, created(&id)).await.unwrap();
    write(&dir.join(&format!("{UI_VIEW_JOURNAL_DIR}/notes.jsonl")), "{}\n");
    let other_case = format!("{UI_VIEW_JOURNAL_DIR}/{}x.jsonl", id.to_lowercase());
    write(&dir.join(&other_case), "{}\n");
    assert_eq!(journal.list().await.unwrap(), [&*id]);
}

#[tokio::test(flavor = "local")]
async fn on_disk_holds_the_largest_spec_in_one_event_under_the_byte_bound_however_much_of_it_is_escaped() {
    let dir = TempDir::new();
    let journal = on_disk(dir.path());
    let id = new_id(IdPrefix::UiView);
    let most = UI_VIEW_LIMITS.spec_bytes as usize;
    // Every quote in a spec is escaped once in its canonical text and again inside the event's line.
    let quotes = (most - r#"{"text":""}"#.len()) / 2;
    let sealed = seal_ui_spec(&json!({ "text": "\"".repeat(quotes) })).unwrap();
    assert!(sealed.spec.len() > most - 2);
    let payload = json!({
        "viewId": id, "owner": "casey", "title": "Quotes", "spec": sealed.spec, "digest": sealed.digest,
    });
    put(&journal, &id, input("view.created", agent(), payload))
        .await
        .unwrap();
    let line = read(&dir.join(&format!("{UI_VIEW_JOURNAL_DIR}/{id}.jsonl")));
    assert!(line.len() > 2 * most - 16);
    assert!((line.len() as i64) < UI_VIEW_LIMITS.event_bytes);
    let view = journal.state(&id).await.unwrap().view.unwrap();
    assert_eq!(view.revisions[0].spec, sealed.spec);
    // One byte more of spec is refused before anything is written.
    let over = seal_ui_spec(&json!({ "text": "\"".repeat(quotes + 1) })).unwrap_err();
    assert!(over.message().contains("over the"), "{over:?}");
}
