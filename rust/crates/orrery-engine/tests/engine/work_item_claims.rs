//! Two dispatchers over the same work items: whoever claims an item launches it, the other records
//! the branch as `claimed` instead of spawning a second child run for it. From
//! packages/engine/test/work-item-claims.test.ts.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, Promise, Resolver, json};
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_model::{
    EffectReviewDecision, OrreryEventPayload, PlanOrigin, PlanOriginKind, RunState, RunStatus, WorkItem,
};
use orrery_model::{WorkItemStatus, WorkflowDefinition};
use orrery_plan::{EnsurePlanInput, PlanDefaults, PlanService, PlanServiceOptions, RegisterInput};
use orrery_run::orchestrator::{HeldClaim, Orchestrator as _, OrchestratorControl as _, ReviewOptions};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{Stores, WorkItemClaim, memory_stores};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::requests::{put_request, put_work_item, run_for_request};
use crate::support::{Custom, Engine, completed, executors, starting, workflow};

/// Branch bodies wait here until it is opened, so both dispatchers are in flight at once.
struct Gate {
    entered: Cell<usize>,
    both_entered: Resolver<()>,
    open: Resolver<()>,
}

impl Gate {
    fn closed() -> Rc<Self> {
        Rc::new(Gate {
            entered: Cell::new(0),
            both_entered: Promise::with_resolver().1,
            open: Promise::with_resolver().1,
        })
    }

    /// One that lets every step through.
    fn opened() -> Rc<Self> {
        let gate = Self::closed();
        gate.open.resolve(());
        gate
    }

    async fn both_entered(&self) {
        self.both_entered.promise().await;
    }

    async fn enter(&self) {
        self.entered.set(self.entered.get() + 1);
        if self.entered.get() == 2 {
            self.both_entered.resolve(());
        }
        self.open.promise().await;
    }
}

/// An orchestrator over `stores` whose `custom:work` steps go through `gate`.
fn engine(
    stores: &Stores,
    gate: &Rc<Gate>,
    workflows: impl IntoIterator<Item = WorkflowDefinition>,
    change: impl FnOnce(&mut OrchestratorOptions),
) -> Engine {
    let gate = gate.clone();
    let work = Custom::new("custom:work", move |_| {
        let gate = gate.clone();
        async move {
            gate.enter().await;
            Ok(completed())
        }
    });
    Engine::with(workflows, |options| {
        options.stores = stores.clone();
        options.executors = Some(executors([work]));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        change(options);
    })
}

const DISPATCH: &str = r#"
id: dispatch
name: dispatch
vars:
  items: []
start: s
nodes:
  s: { type: start }
  fan:
    type: parallel
    name: "Run each work item"
    concurrency: 2
    join: all
    forEach:
      items: vars.items
      itemVar: item
      key: item.slug
      workItemId: item.id
      body:
        graph:
          start: b
          nodes:
            b: { type: start }
            work: { type: "custom:work" }
            e: { type: end, outcome: success }
          edges: [{ from: b, to: work }, { from: work, to: e }]
  e: { type: end, outcome: success }
edges: [{ from: s, to: fan }, { from: fan, to: e }]
"#;

const ITEMS: [(&str, &str); 2] = [("wi_api", "api"), ("wi_ui", "ui")];

fn items() -> Json {
    json!({ "items": ITEMS.map(|(id, slug)| json!({ "id": id, "slug": slug })) })
}

/// A dispatcher over `stores`, which have the request and its items after this.
async fn dispatcher(stores: &Stores, gate: &Rc<Gate>) -> Engine {
    if stores.requests.get("req_1").await.unwrap().is_none() {
        put_request(stores).await;
    }
    for (id, slug) in ITEMS {
        if stores.work_items.get(id).await.unwrap().is_none() {
            put_work_item(stores, id, slug).await;
        }
    }
    engine(stores, gate, [workflow(DISPATCH)], |_| {})
}

fn claim(work_item_id: &str, run_id: &str, branch: &str) -> WorkItemClaim {
    let at = "2026-01-01T00:00:00.000Z".to_owned();
    WorkItemClaim::new(work_item_id.to_owned(), run_id.to_owned(), branch.to_owned(), at)
}

fn sorted(texts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut texts = Vec::from_iter(texts);
    texts.sort();
    texts
}

/// The work item of every *distinct* child run in the store. A re-attached child is spawned once and
/// re-recorded on resume, so this counts launches, not `child.spawned` events.
async fn launched(stores: &Stores) -> Vec<String> {
    let mut by_child = HashMap::new();
    for run_id in stores.events.list_runs().await.unwrap() {
        for event in stores.events.read(&run_id).await.unwrap() {
            if let OrreryEventPayload::ChildSpawned(spawned) = event.payload
                && let Some(work_item_id) = spawned.work_item_id
            {
                by_child.insert(spawned.child_run_id, work_item_id);
            }
        }
    }
    sorted(by_child.into_values())
}

/// `branch:reason` of every branch that was skipped.
fn skips(state: &RunState) -> Vec<String> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    let skipped = steps.flat_map(|step| &step.skipped_branches);
    sorted(skipped.map(|skipped| format!("{}:{}", skipped.branch, skipped.reason)))
}

fn error(state: &RunState) -> &str {
    state.run.error.as_ref().map_or("", |error| &error.message)
}

fn owner(held: &HeldClaim) -> &str {
    held.owner.as_deref().unwrap_or("missing")
}

#[test]
fn two_runs_dispatching_the_same_work_items_launch_each_item_exactly_once() {
    local(async {
        let gate = Gate::closed();
        let stores = memory_stores(None);
        let first = dispatcher(&stores, &gate).await;
        // The second dispatcher is a different run in a different orchestrator, over the same store.
        let second = dispatcher(&stores, &gate).await;
        // Both fan-outs are past their schedule decision before either child finishes.
        let release = async {
            gate.both_entered().await;
            gate.open.resolve(());
        };
        let (a, b, ()) = tokio::join!(
            first.start_and_run("dispatch", items()),
            second.start_and_run("dispatch", items()),
            release,
        );

        assert_eq!(launched(&stores).await, ["wi_api", "wi_ui"]);
        let (loser, winner) = if a.run.status == RunStatus::Failed {
            (a, b)
        } else {
            (b, a)
        };
        assert_eq!(winner.run.status, RunStatus::Completed);
        assert_eq!(skips(&winner), [""; 0]);
        assert_eq!(skips(&loser), ["api:claimed", "ui:claimed"]);
        // The loser does not pretend the work happened: `join: all` cannot be met by branches it never ran.
        assert!(error(&loser).contains("2 claimed by another run"), "{}", error(&loser));
    });
}

#[test]
fn a_claimed_item_leaves_the_work_items_status_to_the_run_that_owns_it() {
    local(async {
        let stores = memory_stores(None);
        let engine = dispatcher(&stores, &Gate::opened()).await;
        for (id, slug) in ITEMS {
            let now = "2026-01-01T00:00:00.000Z".to_owned();
            let item = WorkItem {
                status: WorkItemStatus::InProgress,
                run_id: Some("run_owner".to_owned()),
                ..WorkItem::new(
                    id.to_owned(),
                    "req_1".to_owned(),
                    slug.to_owned(),
                    slug.to_owned(),
                    now.clone(),
                    now,
                )
            };
            stores.work_items.put(item).await.unwrap();
            stores.claims.claim(claim(id, "run_owner", slug)).await.unwrap();
        }
        let state = engine.start_and_run("dispatch", items()).await;

        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(launched(&stores).await, [""; 0]);
        // Untouched: a `claimed` skip says "not mine", not "pending".
        for (id, _) in ITEMS {
            let item = stores.work_items.get(id).await.unwrap().unwrap();
            assert_eq!(
                (item.status, item.run_id.as_deref()),
                (WorkItemStatus::InProgress, Some("run_owner"))
            );
        }
    });
}

#[test]
fn a_resumed_run_re_claims_the_items_it_already_owns() {
    local(async {
        let gate = Gate::closed();
        let stores = memory_stores(None);
        let first = dispatcher(&stores, &gate).await;
        let run_id = first.orchestrator.start_run(starting("dispatch", items()), None).await;
        let run_id = run_id.unwrap();
        let _driving = {
            let (orchestrator, run_id) = (first.orchestrator.clone(), run_id.clone());
            Promise::spawn(async move { orchestrator.run(&run_id).await })
        };
        gate.both_entered().await;

        // The process "dies" mid fan-out; a new one resumes the same run from its log.
        let second = dispatcher(&stores, &Gate::opened()).await;
        let orchestrator = &second.orchestrator;
        // The "dead" interpreter is really this process and still heartbeats, so its run lease is taken
        // the way an operator would; a real crash lapses it without anyone asking.
        orchestrator.break_lease(&run_id, true, true).await.unwrap();
        // Each child died inside a step that may have acted: refused, writing nothing, until an
        // operator reviews it (#357). One refusal names one step; review until none is left.
        let mut reviews = 0;
        let state = loop {
            assert!(reviews < 3);
            let refusal = match orchestrator.run(&run_id).await {
                Ok(state) => break state,
                Err(refusal) => refusal,
            };
            assert_eq!(*refusal.code(), ErrorCode::EffectReviewRequired, "{refusal:?}");
            let named = |field: &str| refusal.detail(field).and_then(Json::as_str).unwrap();
            let (child, step) = (named("runId"), named("stepRunId"));
            let decision = EffectReviewDecision::RunAgain;
            let reviewed = orchestrator.review_effect(child, step, decision, ReviewOptions::default());
            reviewed.await.unwrap();
            reviews += 1;
        };

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(skips(&state), [""; 0]);
        // Re-attached to the children the interrupted attempt spawned: one child run per item, still.
        assert_eq!(launched(&stores).await, ["wi_api", "wi_ui"]);
        assert_eq!(stores.events.list_runs().await.unwrap().len(), 3);
    });
}

/// The same guarantee for `custom:plan-dispatch`, whose own scheduling loop asks the plan for a ready
/// set and writes `in-progress` only inside the launch it then performs (the shape issue #72
/// described): two dispatchers over one plan both see an item ready.
const PLAN_DISPATCH: &str = r#"
id: plan-dispatch-test
name: plan-dispatch-test
vars:
  itemWorkflow: item
start: s
nodes:
  s: { type: start }
  dispatch: { type: "custom:plan-dispatch", scope: plan, concurrency: 2 }
  e: { type: end, outcome: success }
edges: [{ from: s, to: dispatch }, { from: dispatch, to: e }]
"#;

const ITEM_WORKFLOW: &str = r#"
id: item
name: item
start: b
nodes:
  b: { type: start }
  work: { type: "custom:work" }
  e: { type: end, outcome: success }
edges: [{ from: b, to: work }, { from: work, to: e }]
"#;

/// A plan with two items that wait for nothing.
struct Planned {
    stores: Stores,
    plan: PlanService,
}

impl Planned {
    async fn new() -> Self {
        let stores = memory_stores(None);
        put_request(&stores).await;
        let plan = PlanService::new(PlanServiceOptions {
            defaults: PlanDefaults {
                plan_key: "roadmap".to_owned(),
                plan_name: "Roadmap".to_owned(),
                ..PlanDefaults::default()
            },
            ..PlanServiceOptions::new(Rc::new(stores.clone()))
        });
        let mut human = PlanOrigin::new(PlanOriginKind::Human);
        human.actor = Some("test".to_owned());
        let request_id = "req_1".to_owned();
        let wanted = EnsurePlanInput {
            request_id: Some(request_id.clone()),
            ..EnsurePlanInput::default()
        };
        let made = plan.ensure_plan(wanted, &human).await.unwrap();
        let input = RegisterInput {
            request_id,
            items: vec![
                json!({ "slug": "core", "title": "Core" }),
                json!({ "slug": "api", "title": "API" }),
            ],
            ..RegisterInput::default()
        };
        let decomposition = PlanOrigin::new(PlanOriginKind::Decomposition);
        plan.register_work_items(&made.id, input, &decomposition).await.unwrap();
        Planned { stores, plan }
    }

    fn dispatcher(&self, gate: &Rc<Gate>) -> Engine {
        let workflows = [workflow(PLAN_DISPATCH), workflow(ITEM_WORKFLOW)];
        engine(&self.stores, gate, workflows, |options| {
            options.plan = Some(self.plan.clone());
        })
    }

    async fn items(&self) -> Vec<WorkItem> {
        self.stores.work_items.list().await.unwrap()
    }
}

#[test]
fn does_not_launch_a_ready_item_another_dispatcher_already_owns() {
    local(async {
        let planned = Planned::new().await;
        // The scheduler will offer both items - they have no dependencies and are still `pending`, which
        // is exactly the state the losing dispatcher of the race sees.
        for item in planned.items().await {
            let held = claim(&item.id, "run_owner", &item.slug);
            planned.stores.claims.claim(held).await.unwrap();
        }
        let state = run_for_request(&planned.dispatcher(&Gate::opened()), "plan-dispatch-test").await;

        assert_eq!(state.run.status, RunStatus::Completed);
        assert_eq!(launched(&planned.stores).await, [""; 0]);
        let dispatched = state.run.vars["dispatched"].as_array().unwrap();
        let text = |item: &Json, field: &str| item[field].as_str().unwrap().to_owned();
        let found = dispatched
            .iter()
            .map(|item| format!("{}:{}", text(item, "slug"), text(item, "status")));
        assert_eq!(sorted(found), ["api:claimed", "core:claimed"]);
        assert_eq!(dispatched[0]["reason"], "claimed by run run_owner");
        // The owner's item documents are left alone: not started, not deferred, no runId.
        for item in planned.items().await {
            assert_eq!(item.status, WorkItemStatus::Pending);
            assert_eq!(item.run_id, None);
            assert_eq!(item.deferred_reason, None);
        }
    });
}

#[test]
fn two_dispatchers_over_one_plan_launch_each_ready_item_at_most_once() {
    local(async {
        let planned = Planned::new().await;
        let gate = Gate::closed();
        let (first, second) = (planned.dispatcher(&gate), planned.dispatcher(&gate));
        let (a, b, ()) = tokio::join!(
            run_for_request(&first, "plan-dispatch-test"),
            run_for_request(&second, "plan-dispatch-test"),
            async { gate.open.resolve(()) },
        );

        // Whichever way the two loops interleave, an item is run by one of them - never by both.
        assert_eq!(launched(&planned.stores).await.len(), 2);
        for state in [a, b] {
            assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        }
        for item in planned.items().await {
            assert_eq!(item.status, WorkItemStatus::Done);
        }
    });
}

// A claim is never released on its own (a finished run keeps its items; a claim outlives its
// process), so an item held by a run that died for good stays `claimed` for every later dispatcher.
// The operator frees it - and only while the owner can no longer resume.

#[test]
fn a_finished_runs_claim_can_be_released_and_the_next_dispatcher_launches_the_item() {
    local(async {
        let gate = Gate::opened();
        let stores = memory_stores(None);
        let engine = dispatcher(&stores, &gate).await;
        let orchestrator = &engine.orchestrator;
        let owned = engine.start_and_run("dispatch", items()).await;
        assert_eq!(owned.run.status, RunStatus::Completed);
        let owner_id = &owned.run.id;
        // The claims survive the run: a second dispatcher gets nothing.
        let next = dispatcher(&stores, &gate).await;
        let again = next.start_and_run("dispatch", items()).await;
        assert_eq!(skips(&again), ["api:claimed", "ui:claimed"]);

        let held = orchestrator.list_claims(None).await.unwrap();
        let held = held
            .iter()
            .map(|held| format!("{}:{}:{}", held.claim.work_item_id, held.claim.run_id, owner(held)));
        assert_eq!(
            sorted(held),
            [
                format!("wi_api:{owner_id}:completed"),
                format!("wi_ui:{owner_id}:completed"),
            ]
        );
        assert!(orchestrator.list_claims(Some("run_nobody")).await.unwrap().is_empty());

        let released = orchestrator.release_claim("wi_api", false).await.unwrap();
        assert_includes(
            &released.claim,
            json!({ "workItemId": "wi_api", "runId": owner_id, "branch": "api" }),
        );
        assert_eq!(owner(&released), "completed");
        let left = orchestrator.list_claims(None).await.unwrap();
        assert_eq!(
            Vec::from_iter(left.iter().map(|held| &*held.claim.work_item_id)),
            ["wi_ui"]
        );
        let gone = orchestrator.release_claim("wi_api", false).await.unwrap_err();
        assert_eq!(*gone.code(), ErrorCode::ClaimNotFound);

        // Only the released item is launched again; the other is still the first run's.
        let last = dispatcher(&stores, &gate).await;
        let third = last.start_and_run("dispatch", items()).await;
        assert_eq!(skips(&third), ["ui:claimed"]);
        assert_eq!(launched(&stores).await, ["wi_api", "wi_api", "wi_ui"]);
        assert_eq!(stores.claims.get("wi_api").await.unwrap().unwrap().run_id, third.run.id);
    });
}

#[test]
fn a_live_runs_claim_is_refused_unless_forced() {
    local(async {
        let gate = Gate::closed();
        let stores = memory_stores(None);
        let engine = dispatcher(&stores, &gate).await;
        let orchestrator = engine.orchestrator.clone();
        let run_id = orchestrator.start_run(starting("dispatch", items()), None).await;
        let run_id = run_id.unwrap();
        let running = {
            let (orchestrator, run_id) = (orchestrator.clone(), run_id.clone());
            Promise::spawn(async move { orchestrator.run(&run_id).await })
        };
        gate.both_entered().await;

        let held = orchestrator.list_claims(Some(&run_id)).await.unwrap();
        let held = held
            .iter()
            .map(|held| format!("{}:{}", held.claim.work_item_id, owner(held)));
        assert_eq!(sorted(held), ["wi_api:running", "wi_ui:running"]);
        let refused = orchestrator.release_claim("wi_api", false).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::RunState);
        assert_includes(
            &refused.details(),
            json!({ "workItemId": "wi_api", "runId": run_id, "status": "running" }),
        );
        assert_eq!(stores.claims.get("wi_api").await.unwrap().unwrap().run_id, run_id);

        let forced = orchestrator.release_claim("wi_api", true).await.unwrap();
        assert_eq!((&*forced.claim.run_id, owner(&forced)), (&*run_id, "running"));
        assert_eq!(stores.claims.get("wi_api").await.unwrap(), None);

        gate.open.resolve(());
        assert_eq!(running.await.unwrap().run.status, RunStatus::Completed);
    });
}

#[test]
fn a_claim_whose_runs_log_is_gone_counts_as_dead() {
    local(async {
        let stores = memory_stores(None);
        let engine = dispatcher(&stores, &Gate::opened()).await;
        let orchestrator = &engine.orchestrator;
        let lost = claim("wi_api", "run_rolled_back", "api");
        stores.claims.claim(lost).await.unwrap();
        let held = orchestrator.list_claims(None).await.unwrap();
        let held = Vec::from_iter(held.iter().map(|held| (&*held.claim.work_item_id, owner(held))));
        assert_eq!(held, [("wi_api", "missing")]);
        let released = orchestrator.release_claim("wi_api", false).await.unwrap();
        assert_eq!(
            (&*released.claim.run_id, owner(&released)),
            ("run_rolled_back", "missing")
        );
        assert_eq!(stores.claims.list().await.unwrap(), []);
    });
}
