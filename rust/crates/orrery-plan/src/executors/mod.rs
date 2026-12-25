//! Plan-aware node types. Together they supersede the request-scoped `custom:materialize-work-items` +
//! `parallel forEach` pair used by a plain program workflow:
//!
//! - `custom:plan-register`: decomposition artifact to work items, dependencies, risks and decisions in the
//!   plan (cross-request).
//! - `custom:decision-matrix`: evaluate a `decision-matrix` artifact, decide, and unblock the items waiting on
//!   that decision.
//! - `custom:plan-schedule`: compute the schedule, expose it as `vars.schedule` and write a `schedule`
//!   artifact for the gate.
//! - `custom:plan-dispatch`: run the item workflow for whatever the scheduler says is ready, re-scheduling
//!   after every completion.
//! - `custom:plan-await`: inside an item workflow, wait until the item's dependencies for a phase (e.g.
//!   `build`) are satisfied.

mod await_dependencies;
mod decision_matrix;
mod dispatch;
mod register;
mod schedule;

use std::rc::Rc;

use orrery_base::{OrreryError, Promise, Result, Subscription, Timeout};
use orrery_core::plan::{SchedulingPolicyOverrides, decision_blocks};
use orrery_js::json::{Value, from_value, json, to_value};
use orrery_model::{
    ArtifactRef, Decision, Dependency, Plan, PlanEvent, PlanEventType, PlanOrigin, PlanOriginKind, VarsSet,
};
use orrery_run::step::{NodeExecutorRegistry, ResolvedArtifact, StepContext, StepOutcome};
use orrery_schema::ZodError;

pub use await_dependencies::PlanAwaitExecutor;
pub use decision_matrix::{DecisionMatrixExecutor, MatrixChoice, resolve_matrix_choice};
pub use dispatch::PlanDispatchExecutor;
pub use register::PlanRegisterExecutor;
pub use schedule::{PlanScheduleExecutor, render_schedule_markdown};

use crate::generated::plan_nodes::PolicyOverrides;
use crate::materialize::MaterializeWorkItemsExecutor;
use crate::service::PlanService;

pub const PLAN_EXECUTOR_TYPES: [&str; 5] = [
    "custom:plan-register",
    "custom:decision-matrix",
    "custom:plan-schedule",
    "custom:plan-dispatch",
    "custom:plan-await",
];

/// Add the executors of the planning nodes and of `custom:materialize-work-items` to the engine's own.
pub fn register(registry: &NodeExecutorRegistry) {
    registry
        .register(Rc::new(MaterializeWorkItemsExecutor))
        .register(Rc::new(PlanRegisterExecutor))
        .register(Rc::new(DecisionMatrixExecutor))
        .register(Rc::new(PlanScheduleExecutor))
        .register(Rc::new(PlanDispatchExecutor))
        .register(Rc::new(PlanAwaitExecutor));
}

/// `ctx.plan`: the plan service that the orchestrator put with the step's services.
pub(crate) fn plan_service(ctx: &dyn StepContext) -> Result<Rc<PlanService>> {
    ctx.services()
        .get::<PlanService>()
        .ok_or_else(|| OrreryError::plain("this step has no plan service"))
}

/// A change that this run makes.
fn origin_of(ctx: &dyn StepContext) -> PlanOrigin {
    let mut origin = PlanOrigin::new(PlanOriginKind::System);
    origin.run_id = Some(ctx.run().id.clone());
    origin
}

/// `completed({ data })`
pub(crate) fn completed(data: Value) -> StepOutcome {
    match data {
        Value::Object(data) => StepOutcome::completed_data(data),
        _ => StepOutcome::completed_data(orrery_base::JsonObject::new()),
    }
}

pub(crate) async fn set_vars(ctx: &dyn StepContext, vars: Value) -> Result<()> {
    let vars = match vars {
        Value::Object(vars) => vars.into_iter().collect(),
        _ => indexmap::IndexMap::new(),
    };
    ctx.emit(VarsSet { vars }.into()).await?;
    Ok(())
}

/// A run variable that is a string.
fn text_var(ctx: &dyn StepContext, name: &str) -> Option<String> {
    let state = ctx.run().state.borrow();
    state.run.vars.get(name)?.as_str().map(str::to_owned)
}

/// The artifact called `name`, else the one of kind `kind`, which has to be there.
pub(crate) async fn artifact_named_or_of_kind(
    ctx: &dyn StepContext,
    name: &str,
    kind: &str,
) -> Result<ResolvedArtifact> {
    let by_name = ArtifactRef {
        name: Some(name.to_owned()),
        required: false,
        ..ArtifactRef::default()
    };
    if let Some(Some(artifact)) = ctx.resolve_inputs(&[by_name]).await?.pop() {
        return Ok(artifact);
    }
    let by_kind = ArtifactRef {
        kind: Some(kind.to_owned()),
        ..ArtifactRef::default()
    };
    let found = ctx.resolve_inputs(&[by_kind]).await?.pop().flatten();
    found.ok_or_else(|| OrreryError::plain(format!("no artifact of kind '{kind}'")))
}

/// `issues.map((i) => `${i.path.join(".")}: ${i.message}`).join("; ")`
pub(crate) fn issue_lines(error: &ZodError) -> String {
    let lines: Vec<String> = error
        .issues
        .iter()
        .map(|issue| format!("{}: {}", issue.dotted(), issue.message))
        .collect();
    lines.join("; ")
}

/// A node's policy fields as the schedule takes them.
fn policy_of(policy: Option<&PolicyOverrides>) -> SchedulingPolicyOverrides {
    policy
        .and_then(|policy| from_value(to_value(policy)).ok())
        .unwrap_or_default()
}

/// The plan that a step works on: the one its node names, the one in the run's variables, or the run's own.
async fn plan_of(ctx: &dyn StepContext, service: &PlanService, key: Option<&str>) -> Result<Plan> {
    if let Some(key) = key.filter(|key| !key.is_empty()) {
        return service.require_plan(&ctx.render(key, None).await?).await;
    }
    let from_vars = {
        let state = ctx.run().state.borrow();
        let vars = &state.run.vars;
        let given = |name: &str| vars.get(name).filter(|value| !value.is_null()).cloned();
        given("planId").or_else(|| given("plan"))
    };
    if let Some(Value::String(id)) = from_vars {
        return service.require_plan(&id).await;
    }
    let run = ctx.run().state.borrow().run.clone();
    service
        .plan_for_run(&run)
        .await?
        .ok_or_else(|| OrreryError::plain("this run is not attached to a plan (run custom:plan-register first)"))
}

/// What the decision loop and the `program/decide` template see as `vars.decision`.
pub fn decision_view<'a>(
    decision: &Decision,
    dependencies: &[Dependency],
    slug_of: impl Fn(&str) -> Option<&'a str>,
) -> Value {
    let blocks = decision_blocks(&decision.id, dependencies);
    let slugs: Vec<&str> = blocks.iter().map(|id| slug_of(id).unwrap_or(id)).collect();
    let options = decision.options.iter().map(|option| {
        let mut view = json!({ "key": option.key, "name": option.name });
        if let Some(description) = &option.description {
            view["description"] = description.as_str().into();
        }
        view
    });
    let options: Vec<Value> = options.collect();
    let mut view = json!({
        "id": decision.id,
        "key": decision.key,
        "title": decision.title,
        "question": decision.question,
    });
    if let Some(context) = &decision.context {
        view["context"] = context.as_str().into();
    }
    view["status"] = to_value(&decision.status);
    view["criteria"] = to_value(&decision.criteria);
    view["options"] = options.into();
    view["blocks"] = to_value(&blocks);
    view["blockedSlugs"] = to_value(&slugs);
    if let Some(due_by) = &decision.due_by {
        view["dueBy"] = due_by.as_str().into();
    }
    view
}

/// Watches a plan until something may have changed its schedule. Dropping it stops listening.
struct PlanWatch {
    /// Resolves on the first plan change worth acting on, after the given time, or when the step is
    /// cancelled.
    woken: Promise<()>,
    _changes: Subscription,
    _timer: Timeout,
    _abort: orrery_base::AbortListener,
}

/// The delay `setTimeout` uses: outside 1 to 2^31 - 1 ms it is 1 ms. A poll interval over the limit then looks
/// at the plan all the time, and still gives up when its own limit has come.
fn timer_delay(ms: i64) -> u64 {
    if (1..=i64::from(i32::MAX)).contains(&ms) {
        ms.unsigned_abs()
    } else {
        1
    }
}

/// Watch the plan journal for something that may change the schedule.
///
/// Start the watch *before* reading the plan, never after: a journal entry that lands while the scheduler is
/// running has then already resolved the wait instead of being missed until the next poll. `ignore` drops
/// entries the caller itself caused. Re-scheduling because of a change one already knows about is pure cost,
/// and worse, it can wake a dispatcher in the middle of a decision one of its own children has not finished
/// making.
fn watch_plan(
    ctx: &dyn StepContext,
    plan_id: &str,
    ms: i64,
    ignore: impl Fn(&PlanEvent) -> bool + 'static,
) -> PlanWatch {
    let (woken, resolver) = Promise::with_resolver();
    let wake = {
        let resolver = resolver.clone();
        move |event: &PlanEvent| {
            let changes_the_schedule = matches!(
                event.event_type(),
                PlanEventType::DependencyResolved
                    | PlanEventType::DependencyBound
                    | PlanEventType::DependencyAdded
                    | PlanEventType::DecisionResolved
                    | PlanEventType::WorkItemUpdated
                    | PlanEventType::WorkItemAdded
                    | PlanEventType::RiskUpdated
            );
            if changes_the_schedule && !ignore(event) {
                resolver.resolve(());
            }
        }
    };
    let journal = &ctx.stores().plan.journal;
    let (timer, abort) = (resolver.clone(), resolver);
    PlanWatch {
        woken,
        _changes: journal.subscribe(Rc::new(wake), Some(plan_id)),
        _timer: Timeout::new(timer_delay(ms), move || timer.resolve(())),
        _abort: ctx.signal().on_abort(move |_| abort.resolve(())),
    }
}
