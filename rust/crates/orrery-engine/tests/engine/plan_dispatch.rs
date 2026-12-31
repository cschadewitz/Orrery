//! The `custom:plan-dispatch` loop, on the fan-out `parallel` uses (#96): `failFast` cancels the items
//! still running rather than letting them run to completion, and `onWaiting: wait` announces each
//! distinct reason once, wakes on a plan change without waiting for the poll, and gives up at
//! `waitTimeoutMs`. An item dispatched after another has finished never sees that item's artifacts.
//! From packages/engine/test/plan-dispatch.test.ts.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, Json, JsonObject, LogLevel, Logger, Promise, Result, SystemClock, Work, json};
use orrery_core::expr::JsValue;
use orrery_core::template::TemplateRegistry;
use orrery_js::json::to_value;
use orrery_js::regexp::RegExp;
use orrery_model::{
    ArtifactRef, ArtifactSpec, DependencyStatus, OrreryEventPayload, PlanOrigin, PlanOriginKind, Request,
    RiskMatrixInput, RunCancelled, RunOutcome, RunPaused, RunStarted, RunState, RunStatus, StepCompleted, StepResult,
    StepScheduled, WorkItem, WorkItemStatus,
};
use orrery_plan::{EnsurePlanInput, PlanChanges, PlanDefaults, PlanService, PlanServiceOptions, RegisterInput};
use orrery_run::model::EventDraft;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, StartRunOptions};
use orrery_run::step::{RecordArtifact, StepContext, StepError, StepOutcome};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_schema::Parse as _;
use orrery_store::{ArtifactQuery, EventStore, Lease, LeaseRequest, LeaseStore, Stores, WorkItemClaim, memory_stores};
use orrery_testkit::{Lines, assert_includes, local, repository};
use pretty_assertions::assert_eq;
use tokio::time::sleep;

use crate::support::{Custom, Engine, completed, executors, step, workflow};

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

fn dispatcher(options: &str) -> String {
    format!(
        r#"
id: plan-dispatch-test
name: plan-dispatch-test
vars:
  itemWorkflow: item
start: s
nodes:
  s: {{ type: start }}
  dispatch: {{ type: "custom:plan-dispatch", scope: plan, {options} }}
  e: {{ type: end, outcome: success }}
edges: [{{ from: s, to: dispatch }}, {{ from: dispatch, to: e }}]
"#
    )
}

/// The slug of the work item whose run this step belongs to.
fn slug_of(ctx: &dyn StepContext) -> String {
    let vars = &ctx.run().state.borrow().run.vars;
    vars["workItem"]["slug"].as_str().unwrap().to_owned()
}

/// Until this run is cancelled, or `ms` have passed: a broken signal then fails the test and does not
/// hang it.
async fn until_cancelled(ctx: &dyn StepContext, ms: u64) -> &'static str {
    match ctx.signal().race(sleep(Duration::from_millis(ms))).await {
        Ok(()) => "timeout",
        Err(_) => "cancelled",
    }
}

async fn immediately(_: Rc<dyn StepContext>) -> Result<StepOutcome> {
    Ok(completed())
}

/// `failed("BOOM", "boom", {}, false)`.
fn boom() -> StepOutcome {
    StepOutcome::Failed {
        error: StepError::new("BOOM", "boom", json!({})),
        retryable: false,
        effect: None,
    }
}

/// What a test wants besides the plan's items and what a `custom:work` step does.
#[derive(Default)]
struct More {
    logger: Option<Rc<dyn Logger>>,
    templates: TemplateRegistry,
    /// Wraps the lease store.
    leases: Option<Rc<Parking>>,
}

/// An orchestrator over the plan `roadmap`, which has `req_1` and its items.
struct Fixture {
    engine: Engine,
    stores: Stores,
    plan: PlanService,
    plan_id: String,
}

async fn setup<F>(options: &str, items: Json, work: impl Fn(Rc<dyn StepContext>) -> F + 'static) -> Fixture
where
    F: Future<Output = Result<StepOutcome>> + 'static,
{
    setup_with(options, items, work, More::default()).await
}

async fn setup_with<F>(
    options: &str,
    items: Json,
    work: impl Fn(Rc<dyn StepContext>) -> F + 'static,
    more: More,
) -> Fixture
where
    F: Future<Output = Result<StepOutcome>> + 'static,
{
    let mut stores = memory_stores(None);
    if let Some(parking) = more.leases {
        *parking.over.borrow_mut() = Some((stores.leases.clone(), stores.events.clone()));
        stores.leases = parking;
    }
    for id in ["req_1", "req_not_registered"] {
        put_request(&stores, id).await;
    }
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
    let wanted = EnsurePlanInput {
        request_id: Some("req_1".to_owned()),
        ..EnsurePlanInput::default()
    };
    let plan_id = plan.ensure_plan(wanted, &human).await.unwrap().id;
    let input = RegisterInput {
        request_id: "req_1".to_owned(),
        items: items.as_array().unwrap().clone(),
        ..RegisterInput::default()
    };
    let decomposition = PlanOrigin::new(PlanOriginKind::Decomposition);
    plan.register_work_items(&plan_id, input, &decomposition).await.unwrap();
    let engine = Engine::with([workflow(&dispatcher(options)), workflow(ITEM_WORKFLOW)], |options| {
        options.stores = stores.clone();
        options.executors = Some(executors([Custom::new("custom:work", work)]));
        options.plan = Some(plan.clone());
        options.templates = Rc::new(more.templates);
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        options.logger = more.logger;
    });
    Fixture {
        engine,
        stores,
        plan,
        plan_id,
    }
}

async fn put_request(stores: &Stores, id: &str) {
    let now = SystemClock.iso_now();
    let request = json!({ "id": id, "title": id, "body": "", "createdAt": now, "updatedAt": now });
    let request = Request::parse(&request).unwrap();
    stores.requests.put(request).await.unwrap();
}

impl Fixture {
    async fn start(&self, options: StartRunOptions) -> String {
        self.engine.orchestrator.start_run(options, None).await.unwrap()
    }

    async fn start_and_run(&self, options: StartRunOptions) -> RunState {
        let run_id = self.start(options).await;
        self.engine.orchestrator.run(&run_id).await.unwrap()
    }

    /// `orchestrator.startAndRun({ workflowId: "plan-dispatch-test", requestId: "req_1" })`.
    async fn run(&self) -> RunState {
        self.start_and_run(dispatch()).await
    }

    async fn item(&self) -> WorkItem {
        self.stores.work_items.list().await.unwrap().remove(0)
    }

    async fn state(&self, run_id: &str) -> RunState {
        self.engine.orchestrator.get_state(run_id).await.unwrap()
    }

    /// Bind the item to the run that is said to work on it, for the dispatcher that claimed it.
    async fn in_progress(&self, item: &WorkItem, run_id: &str, claimed_by: &str) {
        let bound = WorkItem {
            status: WorkItemStatus::InProgress,
            run_id: Some(run_id.to_owned()),
            ..item.clone()
        };
        self.stores.work_items.put(bound).await.unwrap();
        let claim = WorkItemClaim::new(
            item.id.clone(),
            claimed_by.to_owned(),
            item.slug.clone(),
            item.created_at.clone(),
        );
        self.stores.claims.claim(claim).await.unwrap();
    }

    /// A run of the item workflow for this item, below a dispatcher that was cancelled. Returns the ids of
    /// the dispatcher and the child.
    async fn orphan(&self, item: &WorkItem) -> (String, String) {
        let parent = self.start(item_run()).await;
        self.engine.record(&parent, RunCancelled::default()).await;
        let child = self.child(item, &parent).await;
        (parent, child)
    }

    async fn child(&self, item: &WorkItem, parent: &str) -> String {
        self.start(StartRunOptions {
            work_item_id: Some(item.id.clone()),
            parent_run_id: Some(parent.to_owned()),
            ..item_run()
        })
        .await
    }

    async fn release(&self, item: &WorkItem) {
        let released = self.engine.orchestrator.release_claim(&item.id, false).await;
        released.unwrap();
    }

    async fn statuses(&self) -> Vec<String> {
        let items = self.stores.work_items.list().await.unwrap();
        let mut lines: Vec<String> = items.iter().map(|w| format!("{}:{}", w.slug, w.status)).collect();
        lines.sort();
        lines
    }
}

fn item_run() -> StartRunOptions {
    StartRunOptions {
        workflow_id: Some("item".to_owned()),
        ..StartRunOptions::default()
    }
}

fn dispatch() -> StartRunOptions {
    StartRunOptions {
        workflow_id: Some("plan-dispatch-test".to_owned()),
        request_id: Some("req_1".to_owned()),
        ..StartRunOptions::default()
    }
}

fn vars(value: Json) -> Option<JsonObject> {
    Some(value.as_object().unwrap().clone())
}

fn dispatched(state: &RunState) -> Vec<String> {
    let Some(summary) = state.run.vars.get("dispatched") else {
        return Vec::new();
    };
    let text = |item: &Json, field: &str| item[field].as_str().unwrap().to_owned();
    let items = summary.as_array().unwrap().iter();
    let mut lines: Vec<String> = items
        .map(|item| format!("{}:{}", text(item, "slug"), text(item, "status")))
        .collect();
    lines.sort();
    lines
}

fn api() -> Json {
    json!([{ "slug": "api", "title": "API" }])
}

#[track_caller]
fn assert_matches(text: &str, pattern: &str) {
    let found = RegExp::new(pattern, "").unwrap().test(text);
    assert!(found, "{text:?} does not match {pattern}");
}

/// A lease store that, once told of a run, records that the run parked each time a lease is asked for.
#[derive(Default)]
struct Parking {
    over: RefCell<Option<(Rc<dyn LeaseStore>, Rc<dyn EventStore>)>>,
    parks: RefCell<Option<String>>,
}

impl Parking {
    fn leases(&self) -> Rc<dyn LeaseStore> {
        self.over.borrow().as_ref().unwrap().0.clone()
    }
}

#[async_trait(?Send)]
impl LeaseStore for Parking {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        self.leases().clock()
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.leases().with_ownership(lease, write).await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let parks = self.parks.borrow().clone();
        if let Some(run_id) = parks {
            let events = self.over.borrow().as_ref().unwrap().1.clone();
            let paused = RunPaused {
                reason: Some("waiting for person".to_owned()),
            };
            events.append(EventDraft::from(paused).for_run(&run_id)).await?;
        }
        self.leases().acquire(request).await
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.leases().renew(lease).await
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        self.leases().release(lease).await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        self.leases().get(resource).await
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        self.leases().list().await
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.leases().force_release(resource).await
    }
}

// Plan dispatch configuration and recovery.

#[test]
fn recovers_a_released_missing_child_and_dispatches_it_from_a_fresh_run() {
    local(async {
        let fixture = setup("", api(), immediately).await;
        let item = fixture.item().await;
        fixture
            .in_progress(&item, "run_missing_child", "run_missing_parent")
            .await;
        fixture.release(&item).await;
        let released = fixture.item().await;
        assert_eq!((released.status, released.run_id), (WorkItemStatus::Pending, None));
        assert_eq!(dispatched(&fixture.run().await), ["api:done"]);
        let journal = fixture.plan.journal_of(&fixture.plan_id).await.unwrap();
        let expected = json!({ "status": "pending", "runId": null, "from": "in-progress" });
        let updates = journal.iter().map(to_value);
        let mut updates = updates.filter(|entry| entry["type"] == "work-item.updated");
        assert!(updates.any(|entry| entry["payload"]["changes"] == expected));
    });
}

fn cancels_a_stale_child(running: bool) {
    local(async {
        let fixture = setup("", api(), immediately).await;
        let item = fixture.item().await;
        let (parent, child) = fixture.orphan(&item).await;
        if running {
            fixture.engine.record(&child, RunStarted {}).await;
        }
        fixture.in_progress(&item, &child, &parent).await;
        fixture.release(&item).await;
        assert_eq!(fixture.state(&child).await.run.status, RunStatus::Cancelled);
        let released = fixture.item().await;
        assert_eq!((released.status, released.run_id), (WorkItemStatus::Pending, None));
        assert_eq!(dispatched(&fixture.run().await), ["api:done"]);
        let again = fixture.engine.orchestrator.run(&child).await.unwrap();
        assert_eq!(again.run.status, RunStatus::Cancelled);
    });
}

#[test]
fn cancels_a_stale_created_child_before_resetting_its_released_item() {
    cancels_a_stale_child(false);
}

#[test]
fn cancels_a_stale_running_child_before_resetting_its_released_item() {
    cancels_a_stale_child(true);
}

#[test]
fn preserves_a_terminal_step_outcome_when_claim_recovery_finds_a_missing_run_completed() {
    local(async {
        let fixture = setup("", api(), immediately).await;
        let item = fixture.item().await;
        let (parent, child) = fixture.orphan(&item).await;
        fixture.engine.record(&child, RunStarted {}).await;
        let [id, node_id, node_type] = ["terminal", "e", "end"].map(str::to_owned);
        let scheduled = StepScheduled::new(id.clone(), node_id, node_type, 1);
        fixture.engine.record(&child, scheduled).await;
        let ended = StepCompleted {
            step_run_id: id,
            result: StepResult {
                outcome: Some(RunOutcome::Success),
                ..StepResult::default()
            },
        };
        fixture.engine.record(&child, ended).await;
        fixture.in_progress(&item, &child, &parent).await;
        fixture.release(&item).await;
        let run = fixture.state(&child).await.run;
        assert_eq!(
            (run.status, run.outcome),
            (RunStatus::Completed, Some(RunOutcome::Success))
        );
        assert_eq!(fixture.item().await.status, WorkItemStatus::Done);
        assert!(!fixture.engine.types(&child).await.contains(&"run.cancelled"));
    });
}

#[test]
fn does_not_cancel_a_child_that_parks_while_orphan_recovery_acquires_its_lease() {
    local(async {
        let parking = Rc::new(Parking::default());
        let more = More {
            leases: Some(parking.clone()),
            ..More::default()
        };
        let fixture = setup_with("", api(), immediately, more).await;
        let item = fixture.item().await;
        let (parent, child) = fixture.orphan(&item).await;
        fixture.engine.record(&child, RunStarted {}).await;
        fixture.in_progress(&item, &child, &parent).await;
        parking.parks.replace(Some(child.clone()));
        fixture.release(&item).await;
        assert_eq!(fixture.state(&child).await.run.status, RunStatus::Paused);
        assert_eq!(fixture.item().await.status, WorkItemStatus::InProgress);
    });
}

#[test]
fn does_not_cancel_a_newly_bound_child_belonging_to_a_different_dispatcher() {
    local(async {
        let fixture = setup("", api(), immediately).await;
        let item = fixture.item().await;
        let parent = fixture.start(item_run()).await;
        let child = fixture.child(&item, &parent).await;
        fixture.in_progress(&item, &child, "old-missing-parent").await;
        fixture.release(&item).await;
        assert_eq!(fixture.state(&child).await.run.status, RunStatus::Created);
        let item = fixture.item().await;
        assert_eq!((item.status, item.run_id), (WorkItemStatus::InProgress, Some(child)));
    });
}

fn scale(scale: i64) -> Option<RiskMatrixInput> {
    Some(RiskMatrixInput {
        scale: Some(scale),
        ..RiskMatrixInput::default()
    })
}

impl Fixture {
    async fn rescale(&self, to: i64) {
        let changes = PlanChanges {
            risk_matrix: scale(to),
            ..PlanChanges::default()
        };
        let human = PlanOrigin::new(PlanOriginKind::Human);
        self.plan.update_plan(&self.plan_id, changes, &human).await.unwrap();
    }
}

#[test]
fn renders_the_shipped_risk_prompts_with_the_current_plan_scale() {
    local(async {
        let read = |path: &str| std::fs::read_to_string(repository().join(path)).unwrap();
        // The TypeScript test registers these from its step, into the same registry.
        let mut templates = TemplateRegistry::default();
        for partial in ["work-item-context", "upstream-context"] {
            let source = read(&format!("templates/partials/{partial}.md"));
            templates.register_source(&source, None).unwrap();
        }
        let prompts = [
            "templates/program/assess-risks.md",
            "templates/program/decompose.md",
            "templates/sdlc/design.md",
        ];
        let prompts = Rc::new(prompts.map(read));
        let rendered = Rc::new(RefCell::new(Vec::new()));
        let seen = rendered.clone();
        let work = move |ctx: Rc<dyn StepContext>| {
            let (prompts, seen) = (prompts.clone(), seen.clone());
            async move {
                for prompt in prompts.iter() {
                    let extra = IndexMap::from_iter([
                        ("request".into(), JsValue::from(json!({ "title": "Test" }))),
                        (
                            "artifacts".into(),
                            JsValue::from(json!({ "decomposition": { "data": {} } })),
                        ),
                    ]);
                    let text = ctx.render(prompt, Some(extra)).await?;
                    seen.borrow_mut().push(text);
                }
                Ok(completed())
            }
        };
        let more = More {
            templates,
            ..More::default()
        };
        let fixture = setup_with("", api(), work, more).await;
        fixture.rescale(3).await;
        let state = fixture.run().await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let rendered = rendered.borrow();
        assert_eq!(rendered.len(), 3);
        for prompt in rendered.iter() {
            assert!(prompt.contains("likelihood: 1-3"), "{prompt}");
            assert!(prompt.contains("impact: 1-3"), "{prompt}");
            assert!(!prompt.contains("1-5"), "{prompt}");
        }
    });
}

#[test]
fn uses_an_existing_selected_plan_before_the_new_request_has_registered() {
    local(async {
        let scales = Rc::new(RefCell::new(Vec::new()));
        let seen = scales.clone();
        let work = move |ctx: Rc<dyn StepContext>| {
            let seen = seen.clone();
            async move {
                let scale = ctx.render("{{ riskMatrix.scale }}", None).await?;
                seen.borrow_mut().push(scale);
                Ok(completed())
            }
        };
        let fixture = setup("", json!([]), work).await;
        fixture.rescale(3).await;
        let other = EnsurePlanInput {
            key: Some("other".to_owned()),
            risk_matrix: scale(7),
            ..EnsurePlanInput::default()
        };
        let system = PlanOrigin::new(PlanOriginKind::System);
        fixture.plan.ensure_plan(other, &system).await.unwrap();
        for chosen in [json!({}), json!({ "plan": "other" })] {
            let options = StartRunOptions {
                request_id: Some("req_not_registered".to_owned()),
                vars: vars(chosen),
                ..item_run()
            };
            let state = fixture.start_and_run(options).await;
            assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        }
        assert_eq!(*scales.borrow(), ["3", "7"]);
    });
}

#[test]
fn records_a_node_pin_as_the_item_workflow_source() {
    local(async {
        let lines = Lines::new();
        let more = More {
            logger: Some(lines.clone()),
            ..More::default()
        };
        let fixture = setup_with("workflow: item", api(), immediately, more).await;
        let options = StartRunOptions {
            vars: vars(json!({ "itemWorkflow": "shadowed" })),
            ..dispatch()
        };
        let state = fixture.start_and_run(options).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let result = step(&state, "dispatch").result.as_ref().unwrap();
        assert_includes(
            &result.data,
            json!({ "itemWorkflowSource": "node", "itemWorkflow": "item" }),
        );
        let warned = lines.at(LogLevel::Warn);
        let expected = "plan-dispatch node workflow overrides configured itemWorkflow";
        assert!(warned.iter().any(|line| line == expected), "{warned:?}");
    });
}

// `failFast`.

fn boom_and_slow() -> Json {
    json!([{ "slug": "boom", "title": "Boom" }, { "slug": "slow", "title": "Slow" }])
}

#[test]
fn fail_fast_cancels_the_items_still_running_when_one_fails() {
    local(async {
        let cancelled = Rc::new(RefCell::new(Vec::new()));
        let seen = cancelled.clone();
        let in_flight = Rc::new(tokio::sync::Notify::new());
        let work = move |ctx: Rc<dyn StepContext>| {
            let (seen, in_flight) = (seen.clone(), in_flight.clone());
            async move {
                if slug_of(&*ctx) == "boom" {
                    // Let `slow` get into its own step before failing, so it is genuinely in flight.
                    in_flight.notified().await;
                    return Ok(boom());
                }
                in_flight.notify_one();
                let how = until_cancelled(&*ctx, 5_000).await;
                seen.borrow_mut().push(how);
                Ok(completed())
            }
        };
        let fixture = setup("concurrency: 2, failFast: true", boom_and_slow(), work).await;
        let state = fixture.run().await;

        // `slow` was asked to stop through the signal `plan-dispatch` handed it, not left to finish.
        assert_eq!(*cancelled.borrow(), ["cancelled"]);
        assert_eq!(state.run.status, RunStatus::Failed);
        let message = &state.run.error.as_ref().unwrap().message;
        assert!(message.contains("1 cancelled by failFast"), "{message}");
        assert_eq!(dispatched(&state), ["boom:failed", "slow:cancelled"]);
        assert_eq!(fixture.statuses().await, ["boom:failed", "slow:cancelled"]);
    });
}

#[test]
fn without_fail_fast_unrelated_items_are_left_alone() {
    local(async {
        let finished = Rc::new(RefCell::new(Vec::new()));
        let seen = finished.clone();
        let work = move |ctx: Rc<dyn StepContext>| {
            let seen = seen.clone();
            async move {
                if slug_of(&*ctx) == "boom" {
                    return Ok(boom());
                }
                // Still running when `boom` fails; without failFast that decides nothing.
                assert_eq!(until_cancelled(&*ctx, 40).await, "timeout");
                seen.borrow_mut().push(slug_of(&*ctx));
                Ok(completed())
            }
        };
        let fixture = setup("concurrency: 2", boom_and_slow(), work).await;
        let state = fixture.run().await;

        assert_eq!(*finished.borrow(), ["slow"]);
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(dispatched(&state), ["boom:failed", "slow:done"]);
        assert_eq!(fixture.statuses().await, ["boom:failed", "slow:done"]);
    });
}

// `onWaiting: wait`.

fn blocked() -> Json {
    json!([{ "slug": "blocked", "title": "Blocked", "dependsOn": ["never"] }])
}

#[test]
fn announces_each_distinct_reason_once_however_many_times_it_polls() {
    local(async {
        let options = "onWaiting: wait, pollMs: 20, waitTimeoutMs: 150";
        let fixture = setup(options, blocked(), immediately).await;
        let state = fixture.run().await;

        // Roughly seven polls over the timeout, and one `step.waiting` for the one reason they all saw.
        let events = fixture.stores.events.read(&state.run.id).await.unwrap();
        let waiting = events.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::StepWaiting(waiting) => Some(waiting.detail.clone().unwrap()),
            _ => None,
        });
        let announced: Vec<String> = waiting.collect();
        assert_eq!(announced.len(), 1, "{announced:?}");
        assert_matches(&announced[0], "blocked: .*never");
        // The wait timed out, so what is left is deferred exactly as `onWaiting: defer` would leave it.
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(state.run.vars["dispatchOutcome"], "partial");
        assert_eq!(dispatched(&state), ["blocked:deferred"]);
        let item = fixture.item().await;
        assert_eq!(item.status, WorkItemStatus::Pending);
        assert_matches(item.deferred_reason.as_deref().unwrap(), "never");
    });
}

#[test]
fn wakes_on_a_plan_change_rather_than_on_the_next_poll() {
    local(async {
        // A poll interval far longer than the test: only the journal subscription can end this wait.
        let options = "onWaiting: wait, pollMs: 60000, waitTimeoutMs: 5000";
        let fixture = Rc::new(setup(options, blocked(), immediately).await);
        let started = Promise::spawn({
            let fixture = fixture.clone();
            async move { fixture.run().await }
        });
        sleep(Duration::from_millis(50)).await;
        let external = fixture
            .plan
            .snapshot(&fixture.plan_id)
            .await
            .unwrap()
            .dependencies
            .remove(0);
        let system = PlanOrigin::new(PlanOriginKind::System);
        let why = Some("delivered out of band");
        let resolved = (fixture.plan)
            .resolve_dependency(&external.id, DependencyStatus::Satisfied, why, &system)
            .await;
        resolved.unwrap();
        let state = started.await;

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(state.run.vars["dispatchOutcome"], "complete");
        assert_eq!(dispatched(&state), ["blocked:done"]);
        assert_eq!(fixture.statuses().await, ["blocked:done"]);
    });
}

// Items stay apart.

#[test]
fn never_hands_an_item_the_artifacts_of_an_item_dispatched_before_it() {
    local(async {
        let resolved = Rc::new(RefCell::new(IndexMap::new()));
        let seen = resolved.clone();
        let work = move |ctx: Rc<dyn StepContext>| {
            let seen = seen.clone();
            async move {
                // The SDLC build step's optional input: the item's own last report, or none on its first build.
                let wanted = ArtifactRef {
                    name: Some("testReport".to_owned()),
                    required: false,
                    ..ArtifactRef::default()
                };
                let slug = slug_of(&*ctx);
                let report = ctx.resolve_inputs(&[wanted]).await?.remove(0);
                seen.borrow_mut()
                    .insert(slug.clone(), report.map(|report| report.content));
                let spec = ArtifactSpec {
                    name: Some("testReport".to_owned()),
                    ..ArtifactSpec::new("test-report".to_owned(), "test-report.md".to_owned())
                };
                let text = format!("failures in {slug}");
                ctx.record_artifact(&spec, &text, RecordArtifact::default()).await?;
                Ok(completed())
            }
        };
        let items = json!([{ "slug": "first", "title": "First" }, { "slug": "second", "title": "Second" }]);
        // One slot, so the second item's run is created only after the first one has finished.
        let fixture = setup("concurrency: 1", items, work).await;
        let state = fixture.run().await;

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let links = &state.steps[&state.step_order[1]].children;
        let branch = |run_id: &str| {
            let link = links.iter().find(|link| link.run_id == run_id).unwrap();
            link.branch.clone().unwrap()
        };
        let events = fixture.stores.events.read(&state.run.id).await.unwrap();
        let order = events.iter().filter_map(|event| {
            let child = match &event.payload {
                OrreryEventPayload::ChildSpawned(child) => &child.child_run_id,
                OrreryEventPayload::ChildFinished(child) => &child.child_run_id,
                _ => return None,
            };
            Some(format!("{}:{}", event.event_type().as_str(), branch(child)))
        });
        let [a, b] = [0, 1].map(|n| links[n].branch.clone().unwrap());
        assert_eq!(
            Vec::from_iter(order),
            [
                format!("child.spawned:{a}"),
                format!("child.finished:{a}"),
                format!("child.spawned:{b}"),
                format!("child.finished:{b}"),
            ]
        );
        let nothing = ["first", "second"].map(|slug| (slug.to_owned(), None));
        assert_eq!(*resolved.borrow(), IndexMap::from(nothing));
        // Each item's report is its first: versioning does not count the other item's either.
        for link in links {
            let query = ArtifactQuery {
                run_id: Some(link.run_id.clone()),
                ..ArtifactQuery::default()
            };
            let artifacts = fixture.stores.artifacts.list(query).await.unwrap();
            assert_eq!(Vec::from_iter(artifacts.iter().map(|x| x.version)), [1]);
        }
    });
}
