//! The plan steps that decide, schedule and wait: `custom:plan-await` from
//! packages/engine/test/plan.service.test.ts, and what the end-to-end tests show of the others.

use std::rc::Rc;
use std::time::Duration;

use orrery_js::json::{Value, json};
use orrery_model::{Request, RunOutcome, RunStatus, WorkItemStatus};
use orrery_plan::{
    DecisionMatrixExecutor, MaterializeWorkItemsExecutor, PLAN_EXECUTOR_TYPES, PlanAwaitExecutor, PlanRegisterExecutor,
    PlanScheduleExecutor, WorkItemChanges, resolve_matrix_choice,
};
use orrery_run::step::{NodeExecutor as _, NodeExecutorRegistry};
use orrery_schema::Parse as _;
use orrery_testkit::{local, local_paused};
use pretty_assertions::assert_eq;
use tokio::time::Instant;

use crate::bench::{Bench, Outcome, RunOf, succeeds};
use crate::support::{Fixture, TimerClock, assert_like, assert_matches, fields, make, run_of, system};

async fn bench(f: &Fixture, of: RunOf<'_>, node: Value) -> Rc<Bench> {
    Bench::new(f, of, node, succeeds()).await
}

/// `custom:plan-await`, on a wall clock that moves with the timers.
async fn wait_by(step: &Rc<Bench>, wall: &TimerClock) -> Outcome {
    Outcome(PlanAwaitExecutor.execute_by(step.clone(), wall).await.unwrap())
}

async fn request(f: &Fixture, id: &str) {
    let request = json!({
        "id": id,
        "title": "Sessions",
        "body": "Add sessions.",
        "createdAt": "2026-01-01T00:00:00.000Z",
        "updatedAt": "2026-01-01T00:00:00.000Z",
    });
    f.stores.requests.put(Request::parse(&request).unwrap()).await.unwrap();
}

#[test]
fn plan_await_waits_for_build_phase_dependencies_and_wakes_when_the_plan_changes() {
    local_paused(async {
        let f = make();
        let p = f.ensure("k", None).await;
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": "up", "title": "Up" },
                { "slug": "down", "title": "Down", "dependsOn": ["up#build"] },
            ],
        });
        let items = f.register(&p, input).await.items;
        let node = json!({ "type": "custom:plan-await", "phase": "build", "pollMs": 10_000 });

        // Nothing to wait for when the run has no work item.
        let of = RunOf {
            id: "run_none",
            ..RunOf::default()
        };
        let noop = bench(&f, of, node.clone()).await.execute(&PlanAwaitExecutor).await;
        assert_eq!(noop.completed()["data"], json!({ "skipped": "no work item" }));

        // Waits (poll interval is long) until `up` finishes, then exposes upstream context.
        let of = RunOf {
            id: "run_down",
            work_item_id: Some(&items[1].id),
            ..RunOf::default()
        };
        let step = bench(&f, of, node.clone()).await;
        let started = Instant::now();
        let mut run = run_of("run_up", Some(&items[0]), "req_1");
        run.status = RunStatus::Completed;
        run.outcome = Some(RunOutcome::Success);
        let plan = f.plan.clone();
        tokio::task::spawn_local(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            plan.on_run_finished(&run).await;
        });
        let outcome = wait_by(&step, &TimerClock::new()).await;
        // woke on the journal event, not the poll
        assert_eq!(started.elapsed(), Duration::from_millis(50));
        assert_eq!(
            outcome.completed()["data"],
            json!({ "phase": "build", "waitedMs": 50, "satisfied": ["up is done"] })
        );
        assert_like(&step.events("step.waiting").await, json!([{ "on": "dependencies" }]));
        assert_eq!(step.events("vars.set").await.len(), 1);
        assert_like(
            &step.vars()["upstream"],
            json!([{ "slug": "up", "status": "done", "requiredBy": "build" }]),
        );

        // Fails fast when the upstream item failed.
        let input = json!({
            "requestId": "req_2",
            "items": [
                { "slug": "bad", "title": "Bad" },
                { "slug": "needs-bad", "title": "Needs bad", "dependsOn": ["bad#build"] },
            ],
        });
        let items = f.register(&p, input).await.items;
        let failed = WorkItemChanges {
            status: Some(WorkItemStatus::Failed),
            ..WorkItemChanges::default()
        };
        f.plan.update_work_item(&items[0].id, failed, &system()).await.unwrap();
        let of = RunOf {
            id: "run_nb",
            work_item_id: Some(&items[1].id),
            ..RunOf::default()
        };
        let (code, message, _) = bench(&f, of, node).await.execute(&PlanAwaitExecutor).await.failed();
        assert_eq!(code, "RUN_STATE");
        assert_matches(&message, "bad is failed");
    });
}

#[test]
fn plan_await_gives_up_after_its_time_and_stops_when_the_run_is_cancelled() {
    local_paused(async {
        let f = make();
        let p = f.ensure("k", None).await;
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "down", "title": "Down", "dependsOn": ["external:legal#build"] }],
        });
        let items = f.register(&p, input).await.items;
        let node = json!({ "type": "custom:plan-await", "phase": "build", "pollMs": 40, "timeoutMs": 100 });
        let of = |id| RunOf {
            id,
            work_item_id: Some(&items[0].id),
            ..RunOf::default()
        };
        let step = bench(&f, of("run_late"), node.clone()).await;
        let started = Instant::now();
        let (code, message, _) = wait_by(&step, &TimerClock::new()).await.failed();
        assert_eq!(code, "STEP_TIMEOUT");
        assert_matches(
            &message,
            "^timed out waiting for dependencies required by 'build': .*legal",
        );
        // The first look after the limit, which is a poll.
        assert_eq!(started.elapsed(), Duration::from_millis(120));
        // One announcement, however often it looks.
        assert_eq!(step.events("step.waiting").await.len(), 1);

        let step = bench(&f, of("run_stopped"), node).await;
        let stopped = step.clone();
        tokio::task::spawn_local(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            stopped.cancel();
        });
        let started = Instant::now();
        let (code, message, _) = step.execute(&PlanAwaitExecutor).await.failed();
        assert_eq!((code.as_str(), message.as_str()), ("CANCELLED", "cancelled"));
        assert_eq!(started.elapsed(), Duration::from_millis(10));
    });
}

/// A run whose item waits for something outside the plan that never comes.
async fn waits_for_legal(f: &Fixture, node: Value) -> Rc<Bench> {
    let p = f.ensure("k", None).await;
    let input = json!({
        "requestId": "req_1",
        "items": [{ "slug": "down", "title": "Down", "dependsOn": ["external:legal#build"] }],
    });
    let items = f.register(&p, input).await.items;
    let of = RunOf {
        work_item_id: Some(&items[0].id),
        ..RunOf::default()
    };
    bench(f, of, node).await
}

/// `setTimeout` waits 1 ms when it is told to wait longer than 2^31 - 1 ms, so such a step looks at its limit all
/// the time instead of first in a month.
#[test]
fn plan_await_keeps_its_limit_when_the_poll_interval_is_longer_than_a_timer_can_wait() {
    local_paused(async {
        let f = make();
        let node = json!({ "type": "custom:plan-await", "pollMs": 3_000_000_000_i64, "timeoutMs": 100 });
        let step = waits_for_legal(&f, node).await;
        let started = Instant::now();
        let (code, _, _) = wait_by(&step, &TimerClock::new()).await.failed();
        assert_eq!(code, "STEP_TIMEOUT");
        assert_eq!(started.elapsed(), Duration::from_millis(100));
    });
}

#[test]
fn plan_await_counts_its_limit_by_the_wall_clock() {
    local_paused(async {
        let f = make();
        let node = json!({ "type": "custom:plan-await", "pollMs": 40 });
        let step = waits_for_legal(&f, node).await;
        let started = Instant::now();
        let wall = TimerClock::new();
        let (outcome, ()) = futures_util::join!(wait_by(&step, &wall), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            // The machine slept for the half hour that the step waits by default.
            wall.jump(1_800_000);
        });
        assert_eq!(outcome.failed().0, "STEP_TIMEOUT");
        assert_eq!(started.elapsed(), Duration::from_millis(80));
    });

    // The step as the engine runs it: no timer that runs ahead brings the limit closer.
    local_paused(async {
        let f = make();
        let node = json!({ "type": "custom:plan-await", "pollMs": 40, "timeoutMs": 60 });
        let step = waits_for_legal(&f, node).await;
        let started = std::time::Instant::now();
        let (code, _, _) = step.execute(&PlanAwaitExecutor).await.failed();
        assert_eq!(code, "STEP_TIMEOUT");
        assert!(started.elapsed() >= Duration::from_millis(59));
    });
}

fn decomposition() -> Value {
    json!({
        "items": [
            { "slug": "core", "title": "Core", "estimate": "M" },
            { "slug": "api", "title": "API", "dependsOn": ["core@spec", "decision:store"], "priority": "high" },
        ],
        "decisions": [{
            "key": "store",
            "title": "Session store",
            "question": "Cookie or Redis?",
            "options": [{ "key": "cookie", "name": "Cookie" }, { "key": "redis", "name": "Redis" }],
            "blocks": ["api"],
        }],
        "risks": [{ "key": "late", "title": "Late" }],
    })
}

fn store_matrix() -> Value {
    json!({
        "key": "store",
        "title": "Session store",
        "criteria": [
            { "key": "simple", "name": "Simplicity", "weight": 3 },
            { "key": "revoke", "name": "Revocation", "weight": 1 },
        ],
        "options": [
            { "key": "cookie", "name": "Cookie", "scores": { "simple": 9, "revoke": 3 } },
            { "key": "redis", "name": "Redis", "scores": { "simple": 4, "revoke": 9 } },
        ],
        "rationale": "v1 favours simplicity",
    })
}

#[test]
fn plan_register_puts_a_decomposition_in_the_plan_and_shows_the_open_decisions() {
    local(async {
        let f = make();
        request(&f, "req_1").await;
        let of = RunOf {
            vars: json!({ "plan": "sessions-{{ vars.area }}", "area": "web" }),
            ..RunOf::default()
        };
        let node = json!({ "type": "custom:plan-register", "planName": "{{ request.title }}" });
        let step = bench(&f, of, node).await;
        let made = step.holds("split", "decomposition", decomposition()).await;
        let outcome = step.execute(&PlanRegisterExecutor).await.completed();
        let plan = f
            .plan
            .get_plan("sessions-web")
            .await
            .unwrap()
            .expect("the rendered key");
        assert_eq!(plan.name, "Sessions");
        assert_eq!(plan.request_ids, ["req_1"]);
        assert_eq!(
            outcome["data"],
            json!({
                "planId": plan.id,
                "plan": "sessions-web",
                "count": 2,
                "slugs": ["core", "api"],
                // api's reference to the decision is the edge that the decision's own `blocks` made.
                "dependencies": 1,
                "risks": 1,
                "decisions": 1,
                "openDecisions": 1,
                "warnings": [],
            })
        );
        let vars = step.vars();
        let snapshot = f.plan.snapshot(&plan.id).await.unwrap();
        assert_eq!(vars["planId"], plan.id.as_str());
        assert_eq!(fields(&vars["workItems"], "slug"), ["core", "api"]);
        assert_eq!(vars["workItemIds"], json!([snapshot.items[0].id, snapshot.items[1].id]));
        assert_like(
            &vars["openDecisions"],
            json!([{ "key": "store", "status": "open", "blockedSlugs": ["api"], "blocks": [snapshot.items[1].id] }]),
        );
        assert_eq!(
            vars["registration"],
            json!({ "warnings": [], "dependencies": 1, "risks": ["late"], "decisions": ["store"] })
        );
        // The request is in progress, and the plan knows where its items came from.
        let request = f.stores.requests.get("req_1").await.unwrap().unwrap();
        assert_eq!(request.status.to_string(), "in-progress");
        assert_eq!(
            f.journal(&plan, Some("work-item.added")).await[0]["origin"],
            json!({ "kind": "decomposition", "runId": "run_1", "artifactId": made.id })
        );
    });
}

#[test]
fn plan_register_refuses_a_decomposition_that_is_not_one() {
    local(async {
        let f = make();
        let step = bench(&f, RunOf::default(), json!({ "type": "custom:plan-register" })).await;
        step.holds("decomposition", "decomposition", json!({ "items": [{ "slug": "a" }] }))
            .await;
        let (code, message, details) = step.execute(&PlanRegisterExecutor).await.failed();
        assert_eq!(code, "ARTIFACT_INVALID");
        assert_matches(&message, r"^decomposition artifact is not valid: items\.0\.title: ");
        assert_eq!(details, json!({}));
        assert_eq!(f.plan.list_plans().await.unwrap(), []);
    });
}

#[test]
fn a_step_refuses_fields_its_node_does_not_know_before_it_does_anything() {
    local(async {
        let f = make();
        let node = json!({ "type": "custom:plan-await", "pollMs": -1, "phase": "" });
        let step = bench(&f, RunOf::default(), node).await;
        let (code, message, details) = step.execute(&PlanAwaitExecutor).await.failed();
        assert_eq!(code, "WORKFLOW_INVALID");
        assert_matches(&message, r"^custom:plan-await 'step': \w+: .*; \w+: ");
        assert_eq!(details["issues"].as_array().unwrap().len(), 2);
        let node = orrery_js::json::from_value(json!({ "type": "custom:plan-await", "pollMs": -1 })).unwrap();
        let validation = PlanAwaitExecutor.validate(&node).expect("it checks its node");
        assert_eq!(validation.errors.len(), 1);
        assert_eq!(validation.errors[0].path.as_deref(), Some("pollMs"));
    });
}

#[test]
fn decision_matrix_decides_the_plans_decision_and_names_who_did() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let mut input = decomposition();
        input["requestId"] = "req_1".into();
        f.register(&p, input).await;
        let node = json!({ "type": "custom:decision-matrix" });
        let step = bench(&f, RunOf::default(), node.clone()).await;
        step.holds("decisionMatrix", "decision-matrix", store_matrix()).await;
        let outcome = step.execute(&DecisionMatrixExecutor).await.completed();
        assert_eq!(outcome["choice"], "cookie");
        assert_like(
            &outcome["data"],
            json!({
                "decision": "store",
                "chosen": "cookie",
                "decidedBy": "matrix",
                "recorded": true,
                "recommended": "cookie",
                "ranking": [{ "option": "cookie" }, { "option": "redis" }],
            }),
        );
        let resolved = step.events("decision.resolved").await;
        assert_like(
            &resolved,
            json!([{ "choice": "cookie", "source": "matrix:store:matrix", "raw": { "recommended": "cookie" } }]),
        );
        let decision = f.plan.snapshot(&p.id).await.unwrap().decisions.remove(0);
        assert_eq!(decision.chosen.as_deref(), Some("cookie"));
        // `store` was open with no rationale: the matrix's own has to come through.
        assert_eq!(decision.rationale.as_deref(), Some("v1 favours simplicity"));

        // An agent that chose against its own matrix is the one that decided.
        let of = RunOf {
            id: "run_2",
            ..RunOf::default()
        };
        let step = bench(&f, of, node).await;
        let mut matrix = store_matrix();
        matrix["key"] = "cache".into();
        matrix["chosen"] = "redis".into();
        step.holds("decisionMatrix", "decision-matrix", matrix).await;
        let choice = resolve_matrix_choice(&*step, "decisionMatrix", Some("cache"))
            .await
            .unwrap();
        assert_eq!(
            (choice.choice.as_str(), choice.source().as_str()),
            ("redis", "matrix:cache:agent")
        );
        assert_eq!(choice.result.unwrap().recommended, "cookie");
    });
}

#[test]
fn decision_matrix_answers_without_a_plan_and_refuses_what_it_cannot_decide() {
    local(async {
        let f = make();
        let node = json!({ "type": "custom:decision-matrix", "decision": "{{ vars.about }}" });
        let of = |id| RunOf {
            id,
            request_id: None,
            vars: json!({ "about": "db" }),
            ..RunOf::default()
        };
        let step = bench(&f, of("run_1"), node.clone()).await;
        step.holds("choice", "decision-matrix", store_matrix()).await;
        let data = step.execute(&DecisionMatrixExecutor).await.completed()["data"].clone();
        assert_like(
            &data,
            json!({ "decision": "db", "chosen": "cookie", "decidedBy": "matrix", "recorded": false }),
        );
        assert_eq!(f.plan.list_plans().await.unwrap(), []);

        let step = bench(&f, of("run_2"), node.clone()).await;
        step.holds("choice", "decision-matrix", json!({ "key": "x", "title": "X" }))
            .await;
        let (code, message, _) = step.execute(&DecisionMatrixExecutor).await.failed();
        assert_eq!(code, "ARTIFACT_INVALID");
        assert_eq!(
            message,
            "decision-matrix artifact 'choice' has no options to choose from"
        );

        let step = bench(&f, of("run_3"), node).await;
        step.holds("choice", "decision-matrix", json!({ "key": "x", "options": 3 }))
            .await;
        let (_, message, _) = step.execute(&DecisionMatrixExecutor).await.failed();
        assert_matches(&message, "^decision-matrix artifact 'choice' is not valid: .*options: ");
    });
}

#[test]
fn plan_schedule_publishes_the_schedule_and_writes_it_down() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let mut input = decomposition();
        input["requestId"] = "req_1".into();
        f.register(&p, input).await;
        let node = json!({ "type": "custom:plan-schedule", "record": true });
        let step = bench(&f, RunOf::default(), node).await;
        let outcome = step.execute(&PlanScheduleExecutor).await.completed();
        assert_eq!(
            outcome["data"],
            json!({
                "ready": ["core"],
                "waiting": 1,
                "held": 0,
                "unschedulable": 0,
                "highestRisk": "medium",
                "openDecisions": 1,
                "criticalPath": ["core"],
            })
        );
        assert_like(
            &step.vars()["schedule"],
            json!({ "ready": [{ "slug": "core" }], "waiting": [{ "slug": "api" }], "criticalPath": ["core"] }),
        );
        let ids = outcome["artifactIds"].as_array().unwrap();
        assert_eq!(ids.len(), 1);
        let id = ids[0].as_str().unwrap();
        let artifact = f.stores.artifacts.get(id).await.unwrap().unwrap();
        assert_eq!(
            (artifact.kind.as_str(), artifact.name.as_str()),
            ("schedule", "schedule")
        );
        assert_matches(artifact.path.as_deref().unwrap(), r"^/w/[^/].*\.md$");
        let text = f.stores.artifacts.content(id).await.unwrap();
        assert_matches(&text, "^---\nstatus: done\n");
        assert_matches(&text, "\n# Schedule for plan `k`\n");
        // The workspace's host is not there: the store keeps the canonical copy, so that is only a warning.
        let warned = step.lines.at(orrery_base::LogLevel::Warn);
        assert_eq!(warned, ["could not write schedule.md to the workspace"]);
        assert_like(
            &f.journal(&p, Some("schedule.computed")).await,
            json!([{ "origin": { "kind": "system", "runId": "run_1" } }]),
        );
    });
}

#[test]
fn plan_schedule_needs_a_plan() {
    local(async {
        let f = make();
        let step = bench(&f, RunOf::default(), json!({ "type": "custom:plan-schedule" })).await;
        let (code, message, _) = step.execute(&PlanScheduleExecutor).await.failed();
        assert_eq!(code, "PLAN_NOT_FOUND");
        assert_eq!(
            message,
            "this run is not attached to a plan (run custom:plan-register first)"
        );
        let node = json!({ "type": "custom:plan-schedule", "plan": "{{ vars.of }}" });
        let of = RunOf {
            id: "run_2",
            vars: json!({ "of": "nowhere" }),
            ..RunOf::default()
        };
        let (code, message, _) = bench(&f, of, node).await.execute(&PlanScheduleExecutor).await.failed();
        assert_eq!(code, "PLAN_NOT_FOUND");
        assert_matches(&message, "nowhere");
    });
}

#[test]
fn materialize_work_items_publishes_the_leaves_and_refuses_unknown_references() {
    local(async {
        let f = make();
        request(&f, "req_1").await;
        let node = json!({ "type": "custom:materialize-work-items" });
        let step = bench(&f, RunOf::default(), node.clone()).await;
        let data = json!({
            "items": [
                { "slug": "epic", "title": "Epic", "kind": "epic" },
                { "slug": "one", "title": "One", "parent": "epic", "workflow": "short" },
                { "slug": "two", "title": "Two", "parent": "epic", "dependsOn": ["one@spec", "external:legal"] },
            ],
        });
        step.holds("decomposition", "decomposition", data).await;
        let outcome = step.execute(&MaterializeWorkItemsExecutor).await.completed();
        assert_eq!(
            outcome["data"],
            json!({ "count": 3, "leaves": 2, "slugs": ["epic", "one", "two"] })
        );
        let vars = step.vars();
        assert_eq!(fields(&vars["workItems"], "slug"), ["epic", "one", "two"]);
        assert_eq!(fields(&vars["leafWorkItems"], "slug"), ["one", "two"]);
        let stored = f.stores.work_items.list().await.unwrap();
        assert_eq!(stored[1].parent_id.as_ref(), Some(&stored[0].id));
        assert_eq!(stored[1].workflow_id.as_deref(), Some("short"));
        assert_eq!(stored[2].plan_id, None);
        let request = f.stores.requests.get("req_1").await.unwrap().unwrap();
        assert_eq!(request.status.to_string(), "in-progress");

        for (depends_on, pattern) in [
            ("gone", "^work item 'a' depends on unknown 'gone'$"),
            (
                "@spec",
                r"^decomposition artifact is not valid: items\.0\.dependsOn\.0: invalid dependency reference '@spec'$",
            ),
        ] {
            let of = RunOf {
                id: depends_on,
                ..RunOf::default()
            };
            let step = bench(&f, of, node.clone()).await;
            let data = json!({ "items": [{ "slug": "a", "title": "A", "dependsOn": [depends_on] }] });
            step.holds("decomposition", "decomposition", data).await;
            let (code, message, _) = step.execute(&MaterializeWorkItemsExecutor).await.failed();
            assert_eq!(code, "ARTIFACT_INVALID");
            assert_matches(&message, pattern);
        }
        assert_eq!(f.stores.work_items.list().await.unwrap().len(), 3);
    });
}

#[test]
fn registers_a_step_for_each_planning_node() {
    let registry = NodeExecutorRegistry::new();
    orrery_plan::executors::register(&registry);
    let own = ["custom:materialize-work-items"].into_iter().chain(PLAN_EXECUTOR_TYPES);
    assert_eq!(registry.types(), own.collect::<Vec<_>>());
}
