//! The `custom:plan-dispatch` loop, on the fan-out `parallel` uses (#96), with child runs that the test ends:
//! `failFast` cancels the items still running rather than letting them run to completion, and `onWaiting: wait`
//! announces each distinct reason once, wakes on a plan change without waiting for the poll, and gives up at
//! `waitTimeoutMs`. The same through a whole orchestrator is in orrery-engine's tests.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use orrery_js::json::{Value, json};
use orrery_model::{DependencyStatus, Plan, WorkItemStatus};
use orrery_plan::PlanDispatchExecutor;
use orrery_store::WorkItemClaim;
use orrery_testkit::local_paused;
use pretty_assertions::assert_eq;
use tokio::time::{Instant, sleep};

use crate::bench::{Bench, Ending, Outcome, RunOf, Work, succeeds};
use crate::support::{Fixture, assert_like, assert_matches, make, system};

async fn setup(items: Value) -> (Fixture, Plan) {
    let f = make();
    let p = f.ensure("roadmap", Some("req_1")).await;
    f.register(&p, json!({ "requestId": "req_1", "items": items })).await;
    (f, p)
}

async fn bench(f: &Fixture, options: Value, work: Work) -> Rc<Bench> {
    let mut node = json!({ "type": "custom:plan-dispatch", "scope": "plan" });
    node.as_object_mut()
        .unwrap()
        .extend(options.as_object().unwrap().clone());
    let of = RunOf {
        vars: json!({ "itemWorkflow": "item" }),
        ..RunOf::default()
    };
    Bench::new(f, of, node, work).await
}

async fn run(step: &Rc<Bench>) -> Outcome {
    step.execute(&PlanDispatchExecutor).await
}

fn dispatched(step: &Bench) -> Vec<String> {
    let vars = step.vars();
    let lines = vars["dispatched"].as_array().expect("a summary").iter();
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let mut lines: Vec<String> = lines
        .map(|line| format!("{}:{}", text(&line["slug"]), text(&line["status"])))
        .collect();
    lines.sort();
    lines
}

async fn statuses(f: &Fixture) -> Vec<String> {
    let items = f.stores.work_items.list().await.unwrap();
    items
        .iter()
        .map(|item| format!("{}:{}", item.slug, item.status))
        .collect()
}

#[test]
fn runs_what_is_ready_in_dependency_order_and_hands_each_item_its_upstream() {
    local_paused(async {
        let (f, p) = setup(json!([
            { "slug": "core", "title": "Core" },
            { "slug": "api", "title": "API", "dependsOn": ["core"], "workflow": "short" },
        ]))
        .await;
        let step = bench(&f, json!({}), succeeds()).await;
        let outcome = run(&step).await.completed();
        assert_like(
            &outcome["data"],
            json!({
                "outcome": "complete",
                "counts": { "done": 2, "failed": 0, "skipped": 0 },
                "itemWorkflowSource": "var",
                "itemWorkflow": "item",
                "summary": [
                    { "slug": "core", "status": "done", "runId": "run_1_child_1" },
                    { "slug": "api", "status": "done", "runId": "run_1_child_2" },
                ],
            }),
        );
        assert_eq!(step.vars()["dispatchOutcome"], "complete");
        let started = step.started.borrow().clone();
        let workflows: Vec<&str> = started.iter().map(|(workflow, _)| workflow.as_str()).collect();
        assert_eq!(workflows, ["item", "short"]);
        assert_like(
            &started[1].1,
            json!({
                "workItem": { "slug": "api" },
                "upstream": [{ "slug": "core", "status": "done" }],
                "planId": p.id,
                "plan": "roadmap",
            }),
        );
        let entries = f.journal(&p, None).await;
        let dispatches = entries
            .iter()
            .filter(|entry| entry["type"].as_str().unwrap().starts_with("dispatch."));
        let dispatches: Vec<&str> = dispatches.map(|entry| entry["type"].as_str().unwrap()).collect();
        assert_eq!(
            dispatches,
            [
                "dispatch.started",
                "dispatch.finished",
                "dispatch.started",
                "dispatch.finished"
            ]
        );
    });
}

#[test]
fn only_dispatches_the_requests_own_leaves_unless_told_otherwise() {
    local_paused(async {
        let (f, p) = setup(json!([
            { "slug": "epic", "title": "Epic" },
            { "slug": "leaf", "title": "Leaf", "parent": "epic" },
        ]))
        .await;
        let other = json!({ "requestId": "req_2", "items": [{ "slug": "other", "title": "Other" }] });
        f.register(&p, other).await;
        let step = bench(&f, json!({ "scope": "request" }), succeeds()).await;
        run(&step).await.completed();
        assert_eq!(dispatched(&step), ["leaf:done"]);
        assert_eq!(statuses(&f).await, ["epic:pending", "leaf:done", "other:pending"]);
    });
}

fn boom_and_slow() -> Value {
    json!([{ "slug": "boom", "title": "Boom" }, { "slug": "slow", "title": "Slow" }])
}

#[test]
fn fail_fast_cancels_the_items_still_running_when_one_fails() {
    local_paused(async {
        let (f, _) = setup(boom_and_slow()).await;
        let work: Work = Rc::new(|slug, signal| {
            Box::pin(async move {
                if slug == "boom" {
                    // Let `slow` get into its own step before failing, so it is genuinely in flight.
                    sleep(Duration::from_millis(20)).await;
                    return Ending::Failed;
                }
                // Stopped through the signal that plan-dispatch handed it, not left to finish.
                match signal.race(sleep(Duration::from_secs(5))).await {
                    Err(_) => Ending::Cancelled,
                    Ok(()) => Ending::Done,
                }
            })
        });
        let step = bench(&f, json!({ "concurrency": 2, "failFast": true }), work).await;
        let (code, message, details) = run(&step).await.failed();
        assert_eq!(code, "RUN_STATE");
        assert_eq!(
            message,
            "1 of 2 work items did not complete (1 failed, 0 blocked, 1 cancelled by failFast)"
        );
        assert_like(
            &details,
            json!({ "counts": { "failed": 1, "cancelled": 1 }, "itemWorkflow": "item" }),
        );
        assert_eq!(dispatched(&step), ["boom:failed", "slow:cancelled"]);
        assert_eq!(statuses(&f).await, ["boom:failed", "slow:cancelled"]);
    });
}

#[test]
fn without_fail_fast_unrelated_items_are_left_alone() {
    local_paused(async {
        let (f, _) = setup(boom_and_slow()).await;
        let finished = Rc::new(RefCell::new(Vec::new()));
        let seen = finished.clone();
        let work: Work = Rc::new(move |slug, signal| {
            let seen = seen.clone();
            Box::pin(async move {
                if slug == "boom" {
                    return Ending::Failed;
                }
                // Still running when `boom` fails; without failFast that decides nothing.
                assert!(signal.race(sleep(Duration::from_millis(40))).await.is_ok());
                seen.borrow_mut().push(slug);
                Ending::Done
            })
        });
        let step = bench(&f, json!({ "concurrency": 2 }), work).await;
        run(&step).await.failed();
        assert_eq!(*finished.borrow(), ["slow"]);
        assert_eq!(dispatched(&step), ["boom:failed", "slow:done"]);
        assert_eq!(statuses(&f).await, ["boom:failed", "slow:done"]);
    });
}

fn blocked() -> Value {
    json!([{ "slug": "blocked", "title": "Blocked", "dependsOn": ["never"] }])
}

#[test]
fn on_waiting_wait_announces_each_distinct_reason_once_however_many_times_it_polls() {
    local_paused(async {
        let (f, _) = setup(blocked()).await;
        let options = json!({ "onWaiting": "wait", "pollMs": 20, "waitTimeoutMs": 150 });
        let step = bench(&f, options, succeeds()).await;
        let started = Instant::now();
        let outcome = run(&step).await.completed();
        // Eight polls over the timeout, and one `step.waiting` for the one reason they all saw.
        assert_eq!(started.elapsed(), Duration::from_millis(160));
        let announced = step.events("step.waiting").await;
        assert_eq!(announced.len(), 1);
        assert_eq!(announced[0]["on"], "plan");
        assert_matches(announced[0]["detail"].as_str().unwrap(), "^blocked: .*never");
        // The wait timed out, so what is left is deferred exactly as `onWaiting: defer` would leave it.
        assert_eq!(outcome["data"]["outcome"], "partial");
        assert_eq!(dispatched(&step), ["blocked:deferred"]);
        let item = f.stores.work_items.list().await.unwrap().remove(0);
        assert_eq!(item.status, WorkItemStatus::Pending);
        assert_matches(item.deferred_reason.as_deref().unwrap(), "never");
        let warned = step.lines.at(orrery_base::LogLevel::Warn);
        assert_eq!(warned, ["plan-dispatch: gave up waiting for the plan"]);
    });
}

#[test]
fn on_waiting_wait_wakes_on_a_plan_change_rather_than_on_the_next_poll() {
    local_paused(async {
        let (f, p) = setup(blocked()).await;
        // A poll interval far longer than the limit: only the journal subscription can end this wait.
        let options = json!({ "onWaiting": "wait", "pollMs": 60000, "waitTimeoutMs": 5000 });
        let step = bench(&f, options, succeeds()).await;
        let started = Instant::now();
        let external = f.plan.snapshot(&p.id).await.unwrap().dependencies.remove(0).id;
        let plan = f.plan.clone();
        tokio::task::spawn_local(async move {
            sleep(Duration::from_millis(50)).await;
            let why = Some("delivered out of band");
            let resolved = plan
                .resolve_dependency(&external, DependencyStatus::Satisfied, why, &system())
                .await;
            resolved.unwrap();
        });
        let outcome = run(&step).await.completed();
        assert_eq!(started.elapsed(), Duration::from_millis(50));
        assert_eq!(outcome["data"]["outcome"], "complete");
        assert_eq!(dispatched(&step), ["blocked:done"]);
        assert_eq!(statuses(&f).await, ["blocked:done"]);
    });
}

#[test]
fn an_item_another_dispatcher_claimed_is_left_to_it() {
    local_paused(async {
        let (f, p) = setup(boom_and_slow()).await;
        let item = f.stores.work_items.list().await.unwrap().remove(0);
        let claim = WorkItemClaim::new(item.id, "run_other".to_owned(), "boom".to_owned(), "t".to_owned());
        f.stores.claims.claim(claim).await.unwrap();
        let step = bench(&f, json!({}), succeeds()).await;
        let data = run(&step).await.completed()["data"].clone();
        assert_like(
            &data,
            json!({
                "outcome": "partial",
                "summary": [{ "status": "claimed", "reason": "claimed by run run_other" }, { "status": "done" }],
            }),
        );
        assert_eq!(statuses(&f).await, ["boom:pending", "slow:done"]);
        assert_like(
            &f.journal(&p, Some("dispatch.deferred")).await,
            json!([{ "payload": { "reason": "claimed by run run_other" } }]),
        );
    });
}

#[test]
fn parks_with_a_child_that_waits_for_a_person_and_drives_it_again_afterwards() {
    local_paused(async {
        let (f, p) = setup(boom_and_slow()).await;
        let parks: Work =
            Rc::new(|slug, _| Box::pin(async move { if slug == "boom" { Ending::Paused } else { Ending::Done } }));
        let step = bench(&f, json!({ "concurrency": 2 }), parks).await;
        assert_eq!(run(&step).await.paused(), "1 child run(s) paused: run_1_child_1");
        assert_eq!(statuses(&f).await, ["boom:in-progress", "slow:done"]);

        // The scheduler does not offer an item that is in progress: only the earlier attempt's children tell.
        let step = step.again(succeeds()).await;
        run(&step).await.completed();
        assert_eq!(dispatched(&step), ["boom:done", "slow:done"]);
        let reasons = f.journal(&p, Some("dispatch.started")).await;
        assert_eq!(
            reasons.last().unwrap()["payload"]["reasons"],
            json!(["re-attached after an interrupted attempt"])
        );
    });
}

#[test]
fn blocks_what_can_never_run_and_says_how_many_did_not_complete() {
    local_paused(async {
        let (f, p) = setup(json!([
            { "slug": "a", "title": "A", "dependsOn": ["b"] },
            { "slug": "b", "title": "B", "dependsOn": ["a"] },
            { "slug": "c", "title": "C" },
        ]))
        .await;
        let step = bench(&f, json!({}), succeeds()).await;
        let (_, message, _) = run(&step).await.failed();
        assert_eq!(message, "2 of 3 work items did not complete (0 failed, 2 blocked)");
        assert_eq!(statuses(&f).await, ["a:blocked", "b:blocked", "c:done"]);
        assert_eq!(f.journal(&p, Some("dispatch.deferred")).await.len(), 2);
        assert_eq!(step.vars()["dispatchOutcome"], "failed");
    });
}

#[test]
fn stops_when_the_run_is_cancelled() {
    local_paused(async {
        let (f, _) = setup(blocked()).await;
        let options = json!({ "onWaiting": "wait", "pollMs": 60000 });
        let step = bench(&f, options, succeeds()).await;
        let stopped = step.clone();
        tokio::task::spawn_local(async move {
            sleep(Duration::from_millis(5)).await;
            stopped.cancel();
        });
        let (code, _, _) = run(&step).await.failed();
        assert_eq!(code, "CANCELLED");
    });
}

#[test]
fn takes_the_item_workflow_from_the_node_before_the_run() {
    local_paused(async {
        let (f, _) = setup(json!([{ "slug": "api", "title": "API" }])).await;
        let step = bench(&f, json!({ "workflow": "pinned" }), succeeds()).await;
        let data = run(&step).await.completed()["data"].clone();
        assert_like(&data, json!({ "itemWorkflowSource": "node", "itemWorkflow": "pinned" }));
        let warned = step.lines.at(orrery_base::LogLevel::Warn);
        assert_eq!(
            warned,
            ["plan-dispatch node workflow overrides configured itemWorkflow"]
        );

        let of = RunOf {
            id: "run_2",
            ..RunOf::default()
        };
        let node = json!({ "type": "custom:plan-dispatch" });
        let step = Bench::new(&f, of, node, succeeds()).await;
        let (code, message, _) = run(&step).await.failed();
        assert_eq!(code, "WORKFLOW_INVALID");
        assert_eq!(
            message,
            "plan-dispatch 'step': no item workflow (set 'workflow' on the node or 'vars.itemWorkflow' / \
             program.itemWorkflow)"
        );
    });
}
