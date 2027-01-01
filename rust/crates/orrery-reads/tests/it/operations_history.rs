//! The operations view's history (#340): `runs.list` over a large store, paged by `cursor`
//! (protocol 2.8) rather than read whole, on the in-memory and file stores alike.
//!
//! - Pages concatenate to the whole ordered list, with no row twice and none missing, ties
//!   included.
//! - Runs created while someone pages back do not shift the next page onto rows already shown
//!   (the thing `offset` gets wrong), and `total` keeps counting the whole filter.
//! - A cursor handed out before a daemon restart continues the same walk after it.
//! - Every request is bounded: a page is at most `limit` rows, and the operations facts are read
//!   for the rows a page returns and for no other run in the store.
//!
//! From packages/daemon/test/operations-history.test.ts.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{FakeClock, json};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::string::locale_compare;
use orrery_model::RunOutcome;
use orrery_protocol::{
    RunSummaryView, RunsGetParams, RunsListParams, RunsListPlace, RunsListResult, compare_runs_list_order,
    parse_runs_list_cursor, runs_list_cursor,
};
use orrery_reads::ReadModel;
use orrery_store::EventStore;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::support::{KINDS, Kind, ReadOnly, Watched, event, event_store, stores_over};

/// Runs in the large fixture: enough that a page is a small slice of the store. Each `runs.list`
/// still reads every run's listing facts to sort them (the file store has no run index; durable
/// indexing is #339/#341's), so the walks below use pages that keep the file store's run short.
const HISTORY: usize = 1_000;
const PAGE: i64 = 250;

fn read_model(events: Rc<dyn EventStore>, clock: &FakeClock) -> ReadModel {
    let orchestrator = ReadOnly::over(stores_over(events, clock), clock);
    ReadModel::new(Rc::new(orchestrator), None)
}

/// `count` finished runs of two workflows, created a second apart in pairs: every second run
/// shares its creation instant with the one before, so the id is what orders them.
async fn seed(events: &dyn EventStore, clock: &FakeClock, count: usize, prefix: &str) {
    let workspace = json!({ "hostId": "local", "cwd": "/work/orrery", "repo": "orrery", "branch": "main" });
    for i in 0..count {
        if i % 2 == 0 {
            clock.advance(1_000);
        }
        let run_id = format!("{prefix}-{i:05}");
        let workflow = if i % 3 == 0 { "nightly" } else { "build" };
        let outcome = if i % 5 == 0 { "failure" } else { "success" };
        for (kind, payload) in [
            (
                "run.created",
                json!({ "workflowId": workflow, "workflowVersion": "1", "workspace": workspace, "vars": {} }),
            ),
            ("run.started", json!({})),
            ("run.completed", json!({ "outcome": outcome })),
        ] {
            events.append(event(&run_id, kind, payload)).await.unwrap();
        }
    }
}

fn limited(limit: i64) -> RunsListParams {
    RunsListParams {
        limit,
        ..RunsListParams::default()
    }
}

async fn list(reads: &ReadModel, params: &RunsListParams, cursor: Option<&String>) -> RunsListResult {
    let params = RunsListParams {
        cursor: cursor.cloned(),
        ..params.clone()
    };
    reads.runs_list(&params, None).await.unwrap()
}

fn ids(page: &RunsListResult) -> Vec<String> {
    page.runs.iter().map(|run| run.id.clone()).collect()
}

fn place(run: &RunSummaryView) -> RunsListPlace<'_> {
    RunsListPlace {
        created_at: &run.created_at,
        id: &run.id,
    }
}

/// Walk every page from the newest by cursor; the ids in the order they were shown.
async fn walk(reads: &ReadModel, params: &RunsListParams) -> Vec<String> {
    let mut shown = Vec::new();
    let mut cursor = None;
    for _ in 0..HISTORY {
        let page = list(reads, params, cursor.as_ref()).await;
        assert!(page.runs.len() as i64 <= params.limit);
        shown.extend(ids(&page));
        cursor = page.next_cursor;
        if cursor.is_none() {
            return shown;
        }
        assert_eq!(page.runs.len() as i64, params.limit);
    }
    panic!("it loops on one page");
}

#[test]
fn the_cursor_is_the_rows_place_in_the_order_and_refuses_text_no_daemon_handed_out() {
    let (created_at, id) = ("2026-03-01T09:00:00.000Z", "run|with|bars");
    let place = runs_list_cursor(RunsListPlace { created_at, id });
    let place = parse_runs_list_cursor(&place).unwrap();
    assert_eq!((place.created_at, place.id), (created_at, id));
    for bad in ["", "no-bar", "|run-1", "2026-03-01T09:00:00.000Z|", "yesterday|run-1"] {
        assert!(parse_runs_list_cursor(bad).is_none(), "{bad}");
    }
}

async fn pages_a_large_history(kind: Kind) {
    let (clock, dir) = (FakeClock::new(), TempWorkspace::new());
    let events = event_store(kind, &dir, &clock);
    seed(&*events, &clock, HISTORY, "run").await;
    let reads = read_model(events, &clock);

    let shown = walk(&reads, &limited(PAGE)).await;
    assert_eq!(shown.len(), HISTORY);
    assert_eq!(shown.iter().collect::<HashSet<_>>().len(), HISTORY);
    // Newest first; runs sharing an instant are ordered by id, descending, as the daemon sorts.
    assert_eq!(shown[..4], ["run-00999", "run-00998", "run-00997", "run-00996"]);
    assert_eq!(shown.last().unwrap(), "run-00000");

    // The same walk under a filter, with a page size that does not divide it.
    let filter = RunsListParams {
        workflow_id: Some("nightly".to_owned()),
        outcome: Some(vec![RunOutcome::Failure]),
        ..limited(19)
    };
    let nightly = walk(&reads, &filter).await;
    let expected: Vec<String> = shown
        .into_iter()
        .filter(|id| id[4..].parse::<usize>().unwrap() % 15 == 0)
        .collect();
    assert_eq!(nightly, expected);
    assert_eq!(list(&reads, &filter, None).await.total, expected.len() as i64);
}

#[test]
fn pages_a_large_history_in_memory() {
    local(pages_a_large_history(Kind::Memory));
}

#[test]
fn pages_a_large_history_on_files() {
    local(pages_a_large_history(Kind::File));
}

#[test]
fn pages_a_large_history_in_sqlite() {
    local(pages_a_large_history(Kind::Sqlite));
}

async fn is_not_shifted(kind: Kind) {
    let (clock, dir) = (FakeClock::new(), TempWorkspace::new());
    let events = event_store(kind, &dir, &clock);
    seed(&*events, &clock, 300, "run").await;
    let reads = read_model(events.clone(), &clock);

    let first = list(&reads, &limited(50), None).await;
    assert_eq!(first.total, 300);
    let second = list(&reads, &limited(50), first.next_cursor.as_ref()).await;
    // Twenty runs start between the second page and the third.
    seed(&*events, &clock, 20, "new").await;
    let third = list(&reads, &limited(50), second.next_cursor.as_ref()).await;
    assert_eq!(third.total, 320);
    let shown: Vec<String> = [&first, &second, &third].into_iter().flat_map(ids).collect();
    assert_eq!(shown.iter().collect::<HashSet<_>>().len(), 150);
    let mut sorted = shown.clone();
    sorted.sort_by(|a, b| locale_compare(b, a));
    assert_eq!(shown, sorted);
    assert_eq!(third.runs[0].id, "run-00199");
    // `offset` would have shown twenty rows again: the cursor is what keeps the walk honest.
    let by_offset = RunsListParams {
        offset: 100,
        ..limited(50)
    };
    assert_eq!(list(&reads, &by_offset, None).await.runs[0].id, "run-00219");
}

#[test]
fn is_not_shifted_by_runs_created_while_someone_pages_back_and_total_counts_them() {
    local(async {
        for kind in KINDS {
            is_not_shifted(kind).await;
        }
    });
}

async fn continues_across_a_restart(kind: Kind) {
    let (clock, dir) = (FakeClock::new(), TempWorkspace::new());
    let events = event_store(kind, &dir, &clock);
    seed(&*events, &clock, 250, "run").await;
    let mut reads = read_model(events, &clock);
    let whole = walk(&reads, &limited(40)).await;

    let before = list(&reads, &limited(40), None).await;
    if !matches!(kind, Kind::Memory) {
        // A new daemon over the same store: nothing of the old one survives but the files.
        reads = read_model(event_store(kind, &dir, &clock), &clock);
    }
    let mut rest = ids(&before);
    let mut cursor = before.next_cursor;
    while cursor.is_some() {
        let page = list(&reads, &limited(40), cursor.as_ref()).await;
        rest.extend(ids(&page));
        cursor = page.next_cursor;
    }
    assert_eq!(rest, whole);
    // And each row's links are the canonical ids the store holds, not page positions.
    let got = reads.runs_get(&RunsGetParams::new(rest[137].clone())).await.unwrap();
    assert_eq!(got.run.id, rest[137]);
}

#[test]
fn continues_a_walk_across_a_daemon_restart_from_the_cursor_it_handed_out() {
    local(async {
        for kind in KINDS {
            continues_across_a_restart(kind).await;
        }
    });
}

async fn bounds_each_request(kind: Kind) {
    let (clock, dir) = (FakeClock::new(), TempWorkspace::new());
    let events = Watched::new(event_store(kind, &dir, &clock));
    seed(&*events, &clock, 400, "run").await;
    let reads = read_model(events.clone(), &clock);
    let page = RunsListParams {
        operations: Some(true),
        ..limited(25)
    };
    let first = list(&reads, &page, None).await;
    let second = list(&reads, &page, first.next_cursor.as_ref()).await;
    assert!(second.runs.iter().all(|run| run.operations.is_some()));
    let tails: Vec<String> = events
        .ranges
        .borrow()
        .iter()
        .filter(|(_, range, _)| range.before == Some(MAX_SAFE_INTEGER))
        .map(|(run_id, ..)| run_id.clone())
        .collect();
    assert_eq!(tails, [ids(&first), ids(&second)].concat());
}

#[test]
fn reads_operations_for_the_pages_rows_and_no_other_run() {
    local(async {
        for kind in KINDS {
            bounds_each_request(kind).await;
        }
    });
}

#[test]
fn orders_a_page_the_way_the_shared_comparator_says_so_a_client_can_merge_pages() {
    local(async {
        for kind in KINDS {
            let (clock, dir) = (FakeClock::new(), TempWorkspace::new());
            let events = event_store(kind, &dir, &clock);
            seed(&*events, &clock, 60, "run").await;
            let page = list(&read_model(events, &clock), &limited(60), None).await;
            let mut sorted = page.runs.clone();
            sorted.sort_by(|a, b| compare_runs_list_order(place(a), place(b)));
            assert_eq!(page.runs, sorted);
            assert_eq!(page.next_cursor, None);
        }
    });
}
