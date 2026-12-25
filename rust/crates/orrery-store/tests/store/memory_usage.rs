//! The read counters beside each memory journal (#1404): counted per entry, kept to the live entries,
//! dropped on forget, and never in the journal. One file per journal, replaced whole.

use futures_util::future::join_all;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{ErrorCode, FakeClock, Json, Result, json};
use orrery_js::json as js;
use orrery_store::{
    FileMemoryUsage, InMemoryMemoryJournal, InMemoryMemoryUsage, JsonlMemoryJournal, MEMORY_JOURNAL_DIR,
    MEMORY_USAGE_DIR, MemoryJournal as _, MemoryPinDecline, MemoryUsageLog,
};
use pretty_assertions::assert_eq;
use serde::Serialize;
use std::rc::Rc;

use crate::support::{TempDir, assert_code, names_in, read, typed, write};

const WS: &str = "ws-1";
const T1: &str = "2026-12-03T01:00:00.000Z";
const T2: &str = "2026-12-03T02:00:00.000Z";

fn live(ids: &[&str]) -> IndexSet<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn declined(at: &str, confirmations: i64) -> MemoryPinDecline {
    typed(json!({ "at": at, "confirmations": confirmations }))
}

fn value<T: Serialize>(read: Result<IndexMap<String, T>>) -> Json {
    js::to_value(&read.unwrap())
}

async fn each_backend(test: impl AsyncFn(&dyn MemoryUsageLog)) {
    test(&InMemoryMemoryUsage::default()).await;
    let dir = TempDir::new();
    test(&FileMemoryUsage::new(dir.path())).await;
}

#[tokio::test(flavor = "local")]
async fn counts_one_read_per_entry_per_call_keeps_the_last_time_and_only_live_entries() {
    each_backend(async |usage| {
        assert_eq!(value(usage.read(WS).await), json!({}));
        let ab = live(&["a", "b"]);
        usage.record(WS, &ids(&["a", "b", "a", "gone"]), T1, &ab).await.unwrap();
        usage.record(WS, &ids(&["a"]), T2, &ab).await.unwrap();
        assert_eq!(
            value(usage.read(WS).await),
            json!({ "a": { "reads": 2, "lastRead": T2 }, "b": { "reads": 1, "lastRead": T1 } })
        );
        // An entry no longer live is dropped at the next write: at most one count per held entry.
        usage.record(WS, &ids(&["a"]), T2, &live(&["a"])).await.unwrap();
        assert_eq!(usage.read(WS).await.unwrap().into_keys().collect::<Vec<_>>(), ["a"]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn drops_a_forgotten_entrys_count() {
    each_backend(async |usage| {
        let ab = live(&["a", "b"]);
        usage.record(WS, &ids(&["a", "b"]), T1, &ab).await.unwrap();
        usage.forget(WS, "a").await.unwrap();
        usage.forget(WS, "never").await.unwrap();
        assert_eq!(
            value(usage.read(WS).await),
            json!({ "b": { "reads": 1, "lastRead": T1 } })
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_a_declined_pin_suggestion_beside_the_counts_to_live_entries_until_the_entry_is_forgotten() {
    each_backend(async |usage| {
        let (a, ab) = (ids(&["a"]), live(&["a", "b"]));
        usage.record(WS, &a, T1, &ab).await.unwrap();
        assert_eq!(value(usage.declines(WS).await), json!({}));
        usage.decline(WS, "a", declined(T1, 2), &ab).await.unwrap();
        usage.decline(WS, "gone", declined(T1, 0), &ab).await.unwrap();
        usage.decline(WS, "a", declined(T2, 3), &ab).await.unwrap();
        let kept = json!({ "a": { "at": T2, "confirmations": 3 } });
        assert_eq!(value(usage.declines(WS).await), kept);
        // Counting reads keeps it; it never counts as a read.
        usage.record(WS, &a, T2, &ab).await.unwrap();
        assert_eq!(
            value(usage.read(WS).await),
            json!({ "a": { "reads": 2, "lastRead": T2 } })
        );
        assert_eq!(value(usage.declines(WS).await), kept);
        // An entry no longer held drops it at the next write; a forget drops it at once.
        usage.decline(WS, "b", declined(T2, 0), &ab).await.unwrap();
        usage.record(WS, &a, T2, &live(&["a"])).await.unwrap();
        assert_eq!(value(usage.declines(WS).await), kept);
        usage.forget(WS, "a").await.unwrap();
        assert_eq!(value(usage.declines(WS).await), json!({}));
        assert_eq!(value(usage.read(WS).await), json!({}));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_journals_apart_and_refuses_an_id_that_is_a_path() {
    each_backend(async |usage| {
        usage.record(WS, &ids(&["a"]), T1, &live(&["a"])).await.unwrap();
        assert_eq!(value(usage.read("ws-2").await), json!({}));
        assert_code(usage.read("../x").await, ErrorCode::MemoryInvalid);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn the_file_holds_ids_counts_and_times_only() {
    let dir = TempDir::new();
    let usage = FileMemoryUsage::new(dir.path());
    let file = dir.join(&format!("{WS}.json"));
    usage.record(WS, &ids(&["mem_1"]), T1, &live(&["mem_1"])).await.unwrap();
    // The whole text, as TypeScript writes it.
    let entries = format!(r#""entries":{{"mem_1":{{"reads":1,"lastRead":"{T1}"}}}}"#);
    assert_eq!(read(&file), format!(r#"{{"version":1,{entries}}}"#));
    assert_eq!(names_in(dir.path()), [format!("{WS}.json")]);
    usage
        .decline(WS, "mem_1", declined(T2, 1), &live(&["mem_1"]))
        .await
        .unwrap();
    let declined = format!(r#""declined":{{"mem_1":{{"at":"{T2}","confirmations":1}}}}"#);
    assert_eq!(read(&file), format!(r#"{{"version":1,{entries},{declined}}}"#));
}

#[tokio::test(flavor = "local")]
async fn refuses_a_file_it_cannot_read_as_unknown_never_zero_and_leaves_it_as_it_is() {
    #[track_caller]
    fn unreadable<T>(result: Result<T>) {
        let error = assert_code(result, ErrorCode::MemoryInvalid);
        assert_eq!(error.detail("reason"), Some(&json!("usage-unreadable")));
    }
    let wrong_shape = format!(r#"{{"version":1,"entries":{{"mem_1":{{"reads":-1,"lastRead":"{T1}"}}}}}}"#);
    for body in ["{not json", &wrong_shape] {
        let dir = TempDir::new();
        let usage = FileMemoryUsage::new(dir.path());
        let file = dir.join(&format!("{WS}.json"));
        write(&file, body);
        let mem_1 = live(&["mem_1"]);
        unreadable(usage.read(WS).await);
        unreadable(usage.record(WS, &ids(&["mem_1"]), T2, &mem_1).await);
        unreadable(usage.forget(WS, "mem_1").await);
        unreadable(usage.declines(WS).await);
        unreadable(usage.decline(WS, "mem_1", declined(T2, 0), &mem_1).await);
        assert_eq!(read(&file), body);
        // Removing it starts the counts again.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(value(usage.read(WS).await), json!({}));
    }
}

#[tokio::test(flavor = "local")]
async fn reads_a_file_from_before_declines_as_having_none() {
    let dir = TempDir::new();
    let body = format!(r#"{{"version":1,"entries":{{"a":{{"reads":1,"lastRead":"{T1}"}}}}}}"#);
    write(&dir.join(&format!("{WS}.json")), body);
    assert_eq!(value(FileMemoryUsage::new(dir.path()).declines(WS).await), json!({}));
}

#[tokio::test(flavor = "local")]
async fn keeps_up_with_concurrent_writers_no_count_is_lost() {
    let dir = TempDir::new();
    let usage = FileMemoryUsage::new(dir.path());
    let (a, held) = (ids(&["a"]), live(&["a"]));
    for written in join_all((0..10).map(|_| usage.record(WS, &a, T1, &held))).await {
        written.unwrap();
    }
    assert_eq!(usage.read(WS).await.unwrap()["a"].reads, 10);
}

#[tokio::test(flavor = "local")]
async fn a_journals_usage_lives_beside_it_in_its_own_directory_and_is_never_a_journal() {
    let dir = TempDir::new();
    let journal = JsonlMemoryJournal::new(dir.path(), Rc::new(FakeClock::new()), None);
    let (a, held) = (ids(&["a"]), live(&["a"]));
    journal.usage().record(WS, &a, T1, &held).await.unwrap();
    let usage_dir = dir.join(&format!("{MEMORY_JOURNAL_DIR}/{MEMORY_USAGE_DIR}"));
    assert_eq!(names_in(&usage_dir), [format!("{WS}.json")]);
    assert_eq!(journal.list().await.unwrap(), Vec::<String>::new());
    assert_eq!(journal.read(WS).await.unwrap(), []);
    let in_memory = InMemoryMemoryJournal::new(Rc::new(FakeClock::new()));
    in_memory.usage().record(WS, &a, T1, &held).await.unwrap();
    assert_eq!(in_memory.usage().read(WS).await.unwrap()["a"].reads, 1);
}
