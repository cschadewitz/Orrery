//! The status fold: every engine run status and every step status has to land on one of the eight words
//! the design system draws, and the two lists must not drift apart.
//!
//! What each status, outcome, wait and lapsed lease becomes is in the recorded answers of
//! `protocol/wire.run-status`, `wire.step-status` and `wire.wait-kind`.

use std::path::Path;

use orrery_model::{RunOutcome, RunStatus, StepStatus};
use orrery_protocol::{
    DISPLAY_STATUSES, DisplayStatus, RunDisplayContext, display_status_for_run, display_status_for_step,
};
use pretty_assertions::assert_eq;

fn waiting_on(on: &str) -> RunDisplayContext<'_> {
    RunDisplayContext {
        waiting_on: Some(on),
        lease_lapsed: false,
    }
}

#[test]
fn display_statuses_are_the_design_systems_run_status_list_in_its_order() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/design/semantics.json");
    let semantics = orrery_js::json::parse(&std::fs::read_to_string(file).unwrap()).unwrap();
    let drawn: Vec<_> = semantics["runStatus"].as_object().unwrap().keys().collect();
    assert_eq!(drawn, DISPLAY_STATUSES);
}

#[test]
fn covers_every_engine_run_status() {
    for status in RunStatus::ALL {
        let shown = display_status_for_run(*status, None, RunDisplayContext::default());
        assert!(DISPLAY_STATUSES.contains(&shown.as_str()), "{status}");
    }
}

#[test]
fn splits_a_wait_by_what_is_being_waited_on() {
    let shown = |context| display_status_for_run(RunStatus::Waiting, None, context);
    assert_eq!(shown(waiting_on("human-input")), DisplayStatus::Waiting);
    assert_eq!(shown(waiting_on("dependencies")), DisplayStatus::Blocked);
    assert_eq!(shown(waiting_on("plan")), DisplayStatus::Blocked);
    assert_eq!(shown(waiting_on("agent-turn")), DisplayStatus::Running);
    assert_eq!(shown(waiting_on("child-run")), DisplayStatus::Running);
    // A parked run is parked for a person, whatever its steps say.
    let parked = display_status_for_run(RunStatus::Paused, None, RunDisplayContext::default());
    assert_eq!(parked, DisplayStatus::Waiting);
}

#[test]
fn never_produces_held_which_belongs_to_the_plan() {
    let outcomes = [None].into_iter().chain(RunOutcome::ALL.iter().copied().map(Some));
    for outcome in outcomes {
        for status in RunStatus::ALL {
            for context in [
                waiting_on("human-input"),
                waiting_on("dependencies"),
                waiting_on("agent-turn"),
                RunDisplayContext::default(),
            ] {
                let shown = display_status_for_run(*status, outcome, context);
                assert_ne!(shown, DisplayStatus::Held, "{status}, {outcome:?}, {context:?}");
            }
        }
    }
}

#[test]
fn covers_every_engine_step_status() {
    for status in StepStatus::ALL {
        let shown = display_status_for_step(*status, None);
        assert!(DISPLAY_STATUSES.contains(&shown.as_str()), "{status}");
    }
}
