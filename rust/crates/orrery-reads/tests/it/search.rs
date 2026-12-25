//! `search` (#255): how it stops, and what it never opens. What it finds is compared with the
//! TypeScript in read_model.rs. From packages/daemon/test/search.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::method::{SearchRuns, SearchScope};
use orrery_base::{ErrorCode, json};
use orrery_protocol::generated::search::SearchResultTruncated;
use orrery_protocol::{ArtifactsGetParams, SearchHit, SearchKind, SearchParams};
use orrery_reads::search_model::{SearchClock, event_text, excerpt};
use orrery_testkit::local;

use crate::read_model::recorded;

fn params(query: &str, kinds: Option<Vec<SearchKind>>) -> SearchParams {
    SearchParams {
        query: query.to_owned(),
        run_id: None,
        kinds,
        limit: 20,
    }
}

#[test]
fn does_not_match_identifiers() {
    let payload = json!({ "stepRunId": "x", "artifactIds": ["y"], "error": { "message": "z" } });
    assert_eq!(event_text(&payload), "z");
}

#[test]
fn stops_at_the_deadline_and_keeps_what_it_found() {
    let store = recorded("search");
    let time = Cell::new(0);
    // Each look at the clock is a second later: the first run read is past a 1.5 s deadline.
    let clock = SearchClock {
        now: Rc::new(move || {
            time.set(time.get() + 1000);
            time.get()
        }),
        deadline_ms: 1500,
    };
    let found = local(store.reads.search_within(&params("connection", None), None, clock)).unwrap();
    assert_eq!(found.truncated, Some(SearchResultTruncated::Deadline));
    assert!(found.scanned_runs <= 1);
}

/// The store does not go on reading a run once the search has what it wants.
#[test]
fn ends_the_read_it_is_in() {
    let store = recorded("search");
    let one = SearchParams {
        limit: 1,
        ..params("needle", Some(vec![SearchKind::Event]))
    };
    let found = local(store.reads.search(&one, None)).unwrap();
    assert_eq!(found.truncated, Some(SearchResultTruncated::Limit));
    // The read failed, so the store never answered it; the run before it is `run-text` itself. What it
    // did answer is the first event alone, which says whether the run is an eval trial.
    let ranges = store.events.ranges.borrow();
    let answered: Vec<_> = ranges
        .iter()
        .map(|(run, range, _)| (run.as_str(), range.limit))
        .collect();
    assert_eq!(answered, [("run-text", Some(1))]);
}

#[test]
fn never_opens_an_artifact_body_that_artifacts_get_would_withhold() {
    let store = recorded("search");
    let pooled = params("pooled", Some(vec![SearchKind::Artifact]));
    store.events.withheld.replace(Some("run-new".to_owned()));
    assert_eq!(local(store.reads.search(&pooled, None)).unwrap().hits, []);
    let get = ArtifactsGetParams {
        artifact_id: Some("art-notes".to_owned()),
        ..ArtifactsGetParams::default()
    };
    let refused = local(store.reads.artifacts_get(&get)).unwrap_err();
    assert!(refused.is(ErrorCode::RunState));
    assert!(!store.artifacts.bodies.borrow().iter().any(|id| id == "art-notes"));

    // Readable again, the same artifact is found: the refusal, not the search, hid it.
    store.events.withheld.take();
    assert_eq!(local(store.reads.search(&pooled, None)).unwrap().hits.len(), 4);
}

/// Without `artifacts.read` the search looks neither at an artifact's body nor at which there are, and a caller
/// limited to one run has no other opened.
#[test]
fn reads_no_artifact_and_no_other_run_for_a_caller_who_may_not() {
    let store = recorded("search");
    let named = |artifacts| SearchScope {
        runs: SearchRuns::Named,
        artifacts,
    };
    let one = SearchParams {
        run_id: Some("run-art".to_owned()),
        ..params("connection", None)
    };
    let found = local(store.reads.search(&one, Some(named(false)))).unwrap();
    assert!(!found.hits.is_empty());
    let of_the_run = |hit: &SearchHit| matches!(hit, SearchHit::Event(hit) if hit.run_id == "run-art");
    assert!(found.hits.iter().all(of_the_run));
    assert!(
        store
            .events
            .ranges
            .borrow()
            .iter()
            .all(|(run_id, ..)| run_id == "run-art")
    );

    let everywhere = SearchScope {
        runs: SearchRuns::All,
        artifacts: false,
    };
    let found = local(store.reads.search(&params("spec v2", None), Some(everywhere))).unwrap();
    assert_eq!(found.hits, []);
    assert_eq!(*store.artifacts.listed.borrow(), Vec::<Option<String>>::new());
    assert_eq!(*store.artifacts.bodies.borrow(), Vec::<String>::new());

    // With it, those of the named run are looked at and no others.
    let of_spec = SearchParams {
        query: "spec v2".to_owned(),
        ..one
    };
    let found = local(store.reads.search(&of_spec, Some(named(true)))).unwrap();
    assert!(found.hits.iter().any(|hit| matches!(hit, SearchHit::Artifact(_))));
    assert_eq!(*store.artifacts.listed.borrow(), [Some("run-art".to_owned())]);
}

#[test]
fn cuts_a_long_excerpt_around_the_match_on_one_line() {
    let text = format!("{}\nNEEDLE\n{}", "a".repeat(200), "b".repeat(200));
    let cut = excerpt(&text, 201, 6);
    assert!(cut.starts_with('…') && cut.ends_with('…'));
    assert!(cut.contains(" NEEDLE "));
    assert!(cut.chars().count() < 200);
}
