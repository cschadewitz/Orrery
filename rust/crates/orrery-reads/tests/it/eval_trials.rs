//! Which runs are eval trials, as far as a store lets it be told. What the lists leave out is in the
//! recorded answers of `read_model.rs`.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::method::RunListScope;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_protocol::{ArtifactsListParams, InputsListParams, SearchParams};
use orrery_reads::ListScope;
use orrery_reads::eval_trials::{EvalTrials, is_eval_trial};
use orrery_store::{EventFilter, EventListener, EventRange, EventStore};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{from_value, json};

use crate::read_model::{Opened, recorded};

/// The runs whose first event alone was read, in the order of the reads.
fn first_events_read(store: &Opened) -> Vec<String> {
    let ranges = store.events.ranges.borrow();
    let first = ranges.iter().filter(|(_, range, _)| range.limit == Some(1));
    first.map(|(run, ..)| run.clone()).collect()
}

/// `packages/daemon/test/eval-trials-2465.test.ts`: "still lists the store when it refuses to open one run's log".
#[test]
fn still_lists_the_store_when_it_refuses_to_open_one_runs_log() {
    let store = recorded("trials");
    store.events.withheld.replace(Some("run-real".to_owned()));
    let listed = local(store.reads.inputs_list(&InputsListParams::default(), None)).unwrap();
    let asking: Vec<_> = listed.inputs.iter().map(|input| input.run_id.as_str()).collect();
    assert_eq!(asking, ["run-real"]);
    let needle: SearchParams = from_value(json!({ "query": "needle", "limit": 50 })).unwrap();
    let found = local(store.reads.search(&needle, None)).unwrap();
    // Its artifact is withheld by the same refusal.
    let found: Vec<_> = found
        .hits
        .iter()
        .map(|hit| serde_json::to_value(hit).unwrap())
        .collect();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (&found[0]["runId"], &found[0]["kind"]),
        (&json!("run-real"), &json!("event"))
    );
}

#[test]
fn reads_what_a_run_is_once_and_again_only_when_it_could_not_be_told() {
    let store = recorded("trials");
    let trials = EvalTrials::default();
    let has = |run_id: &str| local(trials.has(&*store.events, run_id)).unwrap();
    store.events.withheld.replace(Some("run-trial".to_owned()));
    assert!(!has("run-trial"), "not taken for a trial while it cannot be told");
    store.events.withheld.replace(None);
    assert!(has("run-trial"));
    assert!(has("run-trial"));
    assert!(!has("run-real"));
    assert!(!has("run-real"));
    assert!(!has("run-nope"));
    assert!(!has("run-nope"));
    trials.learned("run-trial-failed", true);
    assert!(has("run-trial-failed"));
    assert_eq!(
        first_events_read(&store),
        ["run-trial", "run-real", "run-nope", "run-nope"]
    );
}

/// The scope decides first: a hidden run's log is not opened to tell whether it is a trial.
#[test]
fn does_not_open_the_log_of_a_run_that_the_scope_hides() {
    struct Nothing(Cell<bool>);

    #[async_trait(?Send)]
    impl RunListScope for Nothing {
        async fn visible(&self, _: &str) -> Result<bool> {
            Ok(false)
        }
        async fn artifacts_visible(&self, _: &str) -> Result<bool> {
            Ok(false)
        }
        fn set_applied(&self) {
            self.0.set(true);
        }
    }

    let store = recorded("trials");
    let nothing = Rc::new(Nothing(Cell::new(false)));
    let scope: ListScope = nothing.clone();
    let inputs = local(store.reads.inputs_list(&InputsListParams::default(), Some(&scope))).unwrap();
    assert_eq!(inputs.waiting, 0);
    assert!(nothing.0.take());
    let all: ArtifactsListParams = from_value(json!({ "limit": 200, "offset": 0 })).unwrap();
    let artifacts = local(store.reads.artifacts_list(&all, Some(&scope))).unwrap();
    assert_eq!(artifacts.total, 0);
    assert!(nothing.0.take());
    assert_eq!(store.events.ranges.borrow().len(), 0);
}

/// A failure of the store itself is not an answer: the list fails with it.
#[test]
fn passes_on_an_error_that_is_not_orrerys() {
    struct Broken(OrreryError);

    #[async_trait(?Send)]
    impl EventStore for Broken {
        async fn append(&self, _: OrreryEventInput) -> Result<OrreryEvent> {
            unimplemented!()
        }
        async fn read(&self, _: &str) -> Result<Vec<OrreryEvent>> {
            unimplemented!()
        }
        async fn read_range(&self, _: &str, _: EventRange) -> Result<Vec<OrreryEvent>> {
            Err(self.0.clone())
        }
        async fn list_runs(&self) -> Result<Vec<String>> {
            unimplemented!()
        }
        fn subscribe(&self, _: EventListener, _: EventFilter) -> orrery_base::Subscription {
            unimplemented!()
        }
    }

    let coded = Broken(OrreryError::new(ErrorCode::RunState, "bad line"));
    assert!(!local(is_eval_trial(&coded, "run")).unwrap());
    let plain = Broken(OrreryError::plain("EIO"));
    assert_eq!(local(is_eval_trial(&plain, "run")).unwrap_err().message(), "EIO");
}
