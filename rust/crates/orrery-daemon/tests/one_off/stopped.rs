//! A daemon that stops during the start, before each of the writes it makes.

use std::fs;
use std::path::Path;
use std::rc::Rc;

use orrery_admission::admission_execution::{AdmissionExecutionStatus, read_admission_execution_status};
use orrery_base::{Json, json};
use orrery_coordinator::one_off_start::OneOffStartInput;
use orrery_model::OrreryEventType;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::{TempWorkspace, local};

use crate::enabled;
use crate::stop::Stop;
use crate::world::{World, configuration, quick};

fn copy(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap().map(|entry| entry.unwrap()) {
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir_all(&to).unwrap();
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

#[derive(Debug)]
struct Outcome {
    n: usize,
    /// The writes the first daemon made or tried.
    made: usize,
    told: Json,
    /// The runs the next daemon finds.
    seen: usize,
    /// The runs there are once the action was asked again and its receipt reconciled.
    after: usize,
    /// How often the run was started.
    starts: Vec<usize>,
    blocked: bool,
}

async fn execution(world: &World, run_id: &str) -> AdmissionExecutionStatus {
    read_admission_execution_status(world.app.orchestrator.stores(), run_id).await
}

async fn outcome(template: &TempWorkspace, n: usize) -> Outcome {
    let dir = Rc::new(TempWorkspace::new());
    copy(template.path(), dir.path());
    let world = World::new(&dir).await;
    let (token, approver) = world.owner().await;
    let input = world.approved(&approver, &quick());
    let stop = Stop::before(&dir, n);
    let told = world.start(&input).await;
    let made = stop.writes();
    // A run that was started is driven a moment later. Without the wait, this daemon would go on with it
    // beside the next one.
    match told["state"] == json!("started") {
        true => world.drives(1).await,
        false => world.settled().await,
    }
    drop(stop);

    let later = World::new(&dir).await;
    let seen = later.roots().await;
    let again = OneOffStartInput {
        config_generation: later.app.generations.current().snapshot.id.clone(),
        ..input
    };
    let again = later.start(&again).await;
    // The person reconciles whatever receipt there is, with their ordinary authority.
    let daemon = later.serve().await;
    if let Some(operation_id) = again.get("operationId") {
        let params = json!({ "operationId": operation_id });
        _ = daemon.call(&token, "admissions.reconcile", params).await;
    }
    let after = later.roots().await;
    // The reconcile drives a run nobody had begun on. One whose first start was cut short halfway stays
    // blocked, like any admitted run (#2151), so it is not started a second time either.
    let mut blocked = false;
    if let Some(run_id) = after.first() {
        for _ in 0..3_000 {
            if !matches!(execution(&later, run_id).await, AdmissionExecutionStatus::Ready(_)) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // A start in progress reads as blocked too, so it is read again once every drive has ended.
        later.settled().await;
        blocked = matches!(execution(&later, run_id).await, AdmissionExecutionStatus::Blocked);
    }
    let mut starts = Vec::new();
    for run_id in &after {
        let events = later.app.orchestrator.stores().events.read(run_id).await.unwrap();
        let started = events
            .iter()
            .filter(|event| event.event_type() == OrreryEventType::RunStarted);
        starts.push(started.count());
    }
    daemon.close().await;
    Outcome {
        n,
        made,
        told: told["state"].clone(),
        seen: seen.len(),
        after: after.len(),
        starts,
        blocked,
    }
}

#[test]
fn never_runs_the_graph_twice_and_never_calls_a_run_it_made_refused() {
    let _on = enabled();
    local(async {
        // One configured directory, copied for each point, so that every point starts from the same state.
        let template = configuration();
        let mut results = Vec::new();
        // Until a start needs no more writes than it was allowed.
        for n in 0..100 {
            let result = outcome(&template, n).await;
            let whole = result.told == json!("started") && result.made < result.n;
            results.push(result);
            if whole {
                break;
            }
        }
        let told = |state: &str| results.iter().filter(|result| result.told == json!(state)).count();
        assert!(told("refused") > 0 && told("unknown") > 0, "{results:?}");
        assert_eq!(results.last().unwrap().told, json!("started"), "{results:?}");
        assert!(
            results
                .iter()
                .any(|result| result.told == json!("unknown") && result.starts == [1]),
            "{results:?}"
        );
        for result in &results {
            assert!(result.after <= 1, "{result:?}");
            // A run that was made is started once, in the first daemon or the next, unless it is blocked.
            let once = usize::from(!result.blocked);
            assert_eq!(result.starts, vec![once; result.after], "{result:?}");
            match result.told.as_str().unwrap() {
                "refused" => assert_eq!(result.seen, 0, "{result:?}"),
                "started" => assert_eq!(result.seen, 1, "{result:?}"),
                // An interrupted start is reported, and creates nothing afterwards.
                _ => assert_eq!(result.after, result.seen, "{result:?}"),
            }
        }
    });
}
