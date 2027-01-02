//! `custom:plan-dispatch`

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, Clock, ErrorCode, JsonObject, Result, system_clock};
use orrery_js::json::{Value, json, to_value};
use orrery_model::run::succeeded;
use orrery_model::{
    NodeDef, Plan, PlanEventDispatchDeferred, PlanEventDispatchFinished, PlanEventDispatchStarted, PlanEventInput,
    PlanEventPayload, RunState, RunStatus, StepWaiting, WorkItem, WorkItemStatus,
};
use orrery_run::fan_out::{FanOut, paused_by_children};
use orrery_run::model::NodeValidation;
use orrery_run::step::{ChildTarget, NodeExecutor, RunChildOptions, StepContext, StepOutcome};
use orrery_store::{WorkItemClaim, owns_claim};

use super::{completed, origin_of, plan_of, plan_service, policy_of, set_vars, text_var, watch_plan};
use crate::generated::{PlanDispatchNode, PlanDispatchNodeOnWaiting, PlanDispatchNodeScope};
use crate::node_validation::{invalid_node, parse_node, validate_node};
use crate::service::{PlanService, ScheduleOptions};

pub struct PlanDispatchExecutor;

/// What this step did with one item. `Cancelled` is a child `failFast` stopped, not one that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DispatchStatus {
    Done,
    Failed,
    Paused,
    Cancelled,
}

impl DispatchStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Paused => "paused",
            Self::Cancelled => "cancelled",
        }
    }
}

/// How a step ended up with the item workflow it runs, for its result.
struct ItemWorkflow {
    id: String,
    source: &'static str,
}

impl ItemWorkflow {
    /// Precedence: the node's own pin, then the run's selection record (#186), then the var that
    /// `program.itemWorkflow` seeds, kept so shipped workflows that read `vars.itemWorkflow` still work.
    fn select(ctx: &dyn StepContext, node: &PlanDispatchNode) -> Self {
        let filled = |id: Option<String>| id.filter(|id| !id.is_empty());
        let overrides = ctx.run().state.borrow().run.overrides.clone();
        let from_override = filled(overrides.and_then(|overrides| overrides.item_workflow));
        let overridden = from_override.is_some();
        let selected = from_override.or_else(|| filled(text_var(ctx, "itemWorkflow")));
        if let (Some(pinned), Some(selected)) = (filled(node.workflow.clone()), &selected)
            && pinned != *selected
        {
            ctx.logger().warn(
                "plan-dispatch node workflow overrides configured itemWorkflow",
                json!({ "node": ctx.node_id(), "workflow": pinned, "itemWorkflow": selected }),
            );
        }
        let source = match (&node.workflow, overridden) {
            (Some(_), _) => "node",
            (None, true) => "override",
            (None, false) => "var",
        };
        Self {
            id: node.workflow.clone().or(selected).unwrap_or_default(),
            source,
        }
    }
}

/// One dispatch step. Its branches outlive the loop that launches them, so they share it.
struct Dispatch {
    ctx: Rc<dyn StepContext>,
    service: Rc<PlanService>,
    plan: Plan,
    default_workflow: String,
    fail_fast: bool,
    /// The same fan-out `parallel` runs on, driven over a ready set recomputed from the live plan instead of
    /// a branch list fixed up front: `failFast` cancels the children still in flight through its signal,
    /// exactly as a fail-fast `parallel` does.
    fan: FanOut,
    outcomes: RefCell<HashMap<String, (DispatchStatus, String)>>,
    /// Children parked at a human gate: this step parks too and re-attaches to them on resume.
    parked_children: RefCell<IndexMap<String, RunState>>,
    /// Items another dispatcher owns: this step never launches them and never writes their status.
    claimed: RefCell<HashMap<String, String>>,
}

impl Dispatch {
    async fn journal(&self, payload: impl Into<PlanEventPayload>) -> Result<()> {
        let input = PlanEventInput::new(self.plan.id.clone(), origin_of(&*self.ctx), payload);
        self.ctx.stores().plan.journal.append(input).await?;
        Ok(())
    }

    async fn items(&self) -> Result<Vec<WorkItem>> {
        let mut items = self.ctx.stores().work_items.list().await?;
        items.retain(|item| item.plan_id.as_deref() == Some(&self.plan.id));
        Ok(items)
    }

    /// Already launched by this step, or owned by another dispatcher.
    fn taken(&self, id: &str) -> bool {
        self.fan.is_running(id) || self.outcomes.borrow().contains_key(id)
    }

    fn claimed_elsewhere(&self, id: &str) -> bool {
        self.claimed.borrow().contains_key(id)
    }

    async fn started(&self, item: &WorkItem, reasons: Vec<String>) -> Result<()> {
        self.journal(PlanEventDispatchStarted {
            work_item_id: item.id.clone(),
            run_id: self.ctx.run().id.clone(),
            reasons,
        })
        .await
    }

    fn launch(self: &Rc<Self>, item: WorkItem) {
        let dispatch = self.clone();
        self.fan.launch(item.id.clone(), move |signal| {
            Box::pin(async move { dispatch.run_item(item, signal).await })
        });
    }

    /// The item's `status` / `runId` are not written here: `run_child` records `child.spawned` and
    /// `child.finished` on this step, and the run-log projection turns those into `in-progress` / `done` /
    /// `failed` / `cancelled` (work_items.rs), journalling each transition. One writer, so a crash between
    /// the child finishing and this step resuming cannot leave the plan's view and the log's view disagreeing.
    async fn run_item(&self, item: WorkItem, signal: AbortSignal) -> Result<()> {
        let ctx = &*self.ctx;
        let run_id = &ctx.run().id;
        // The scheduler offered this item, but `in-progress` only lands once `child.spawned` is projected,
        // asynchronously, after the ready set was computed. Two dispatchers over one plan therefore both see
        // it ready; the claim is what makes exactly one of them launch it.
        let claim = async || {
            let (item_id, branch, now) = (item.id.clone(), item.slug.clone(), ctx.clock().iso_now());
            let mut claim = WorkItemClaim::new(item_id, run_id.clone(), branch, now);
            claim.step_run_id = Some(ctx.step_id().to_owned());
            ctx.stores().claims.claim(claim).await
        };
        let holder = ctx.run().with_ownership(claim).await?;
        if !owns_claim(&holder, run_id, &item.slug) {
            self.claimed.borrow_mut().insert(item.id.clone(), holder.run_id.clone());
            ctx.logger().warn(
                "work item already claimed",
                json!({ "workItem": item.slug, "owner": holder.run_id }),
            );
            let reason = format!("claimed by run {}", holder.run_id);
            return self
                .journal(PlanEventDispatchDeferred {
                    work_item_id: item.id,
                    reason,
                })
                .await;
        }
        let upstream = self.service.upstream_context(&item.id).await?;
        let mut vars = JsonObject::new();
        vars.insert("workItem".to_owned(), to_value(&item));
        vars.insert("upstream".to_owned(), to_value(&upstream));
        vars.insert("planId".to_owned(), self.plan.id.as_str().into());
        vars.insert("plan".to_owned(), self.plan.key.as_str().into());
        let workflow = item
            .workflow_id
            .clone()
            .unwrap_or_else(|| self.default_workflow.clone());
        let options = RunChildOptions {
            vars: Some(vars),
            branch: Some(item.slug.clone()),
            work_item_id: Some(item.id.clone()),
            signal: Some(signal),
            ..RunChildOptions::default()
        };
        let state = ctx.run_child(ChildTarget::Workflow(workflow), options).await?;
        let child_id = state.run.id.clone();
        let settle = |status| {
            let outcome = (status, child_id.clone());
            self.outcomes.borrow_mut().insert(item.id.clone(), outcome);
        };
        if state.run.status == RunStatus::Paused {
            // A human must answer inside the child. The item stays in-progress; nothing is decided yet.
            settle(DispatchStatus::Paused);
            self.parked_children.borrow_mut().insert(item.id.clone(), state);
            return Ok(());
        }
        // A child this step cancelled is not a failure of its own: it is the fan-out being cut short.
        let status = if succeeded(&state) {
            DispatchStatus::Done
        } else if state.run.status == RunStatus::Cancelled && self.fan.stopped() {
            DispatchStatus::Cancelled
        } else {
            DispatchStatus::Failed
        };
        settle(status);
        // Halt *before* the journal append: that append is itself a plan change, and anything this step
        // writes while a decision is half-made can wake its own loop.
        if status == DispatchStatus::Failed && self.fail_fast {
            let reason = format!("plan-dispatch '{}': '{}' failed (failFast)", ctx.node_id(), item.slug);
            self.fan.halt(&reason);
        }
        self.journal(PlanEventDispatchFinished {
            work_item_id: item.id.clone(),
            run_id: child_id.clone(),
            status: status.as_str().to_owned(),
        })
        .await
    }

    /// Items an earlier, interrupted attempt of this step had already launched. They are still `in-progress`
    /// (so the scheduler will not offer them as ready) but must be driven again: `run_child` re-attaches to
    /// the child run spawned under the same branch (the slug).
    fn resumable(&self) -> HashSet<String> {
        let step = self.ctx.step();
        let state = self.ctx.run().state.borrow();
        let earlier = state
            .step_order
            .iter()
            .filter_map(|id| state.steps.get(id))
            .filter(|other| other.id != step.id && other.node_id == self.ctx.node_id() && other.attempt < step.attempt);
        let children = earlier.flat_map(|other| &other.children);
        children.filter_map(|child| child.work_item_id.clone()).collect()
    }
}

/// What became of every item in scope.
#[derive(Default)]
struct Counts(IndexMap<&'static str, usize>);

impl Counts {
    fn new() -> Self {
        let kinds = [
            "done",
            "failed",
            "blocked",
            "deferred",
            "skipped",
            "paused",
            "claimed",
            "cancelled",
        ];
        Self(kinds.into_iter().map(|kind| (kind, 0)).collect())
    }

    fn add(&mut self, kind: &'static str) {
        *self.0.entry(kind).or_default() += 1;
    }

    fn of(&self, kind: &str) -> usize {
        self.0.get(kind).copied().unwrap_or(0)
    }

    fn any(&self, kinds: &[&str]) -> bool {
        kinds.iter().any(|kind| self.of(kind) > 0)
    }
}

#[async_trait(?Send)]
impl NodeExecutor for PlanDispatchExecutor {
    fn node_type(&self) -> &str {
        PlanDispatchNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(validate_node::<PlanDispatchNode>(node))
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.execute_by(ctx, &*system_clock()).await
    }
}

impl PlanDispatchExecutor {
    /// `execute`, with `wall` for `Date.now()`. The limit of a wait counts by the wall clock and not by a timer.
    pub async fn execute_by(&self, ctx: Rc<dyn StepContext>, wall: &dyn Clock) -> Result<StepOutcome> {
        let node: PlanDispatchNode = match parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(&*ctx, &issues)),
        };
        let service = plan_service(&*ctx)?;
        let plan = match plan_of(&*ctx, &service, None).await {
            Ok(plan) => plan,
            Err(error) => {
                return Ok(StepOutcome::failed(ErrorCode::PlanNotFound, error.message()).with_details(json!({})));
            }
        };
        let request_id = ctx.run().state.borrow().run.request_id.clone();
        let item_workflow = ItemWorkflow::select(&*ctx, &node);
        if item_workflow.id.is_empty() {
            let message = format!(
                "plan-dispatch '{}': no item workflow (set 'workflow' on the node or 'vars.itemWorkflow' / \
                 program.itemWorkflow)",
                ctx.node_id()
            );
            return Ok(StepOutcome::failed(ErrorCode::WorkflowInvalid, message).with_details(json!({})));
        }
        let mut policy = policy_of(node.policy.as_ref());
        let concurrency = node.concurrency.unwrap_or(plan.policy.concurrency);
        policy.concurrency = node.concurrency.filter(|limit| *limit != 0).or(policy.concurrency);
        let wait_for = node.wait_timeout_ms;
        let deadline = (wait_for > 0).then(|| wall.now().saturating_add(wait_for));

        let dispatch = Rc::new(Dispatch {
            fan: FanOut::new(concurrency.try_into().unwrap_or(0)),
            ctx: ctx.clone(),
            service,
            plan,
            default_workflow: item_workflow.id.clone(),
            fail_fast: node.fail_fast,
            outcomes: RefCell::default(),
            parked_children: RefCell::default(),
            claimed: RefCell::default(),
        });
        let (service, plan) = (&dispatch.service, &dispatch.plan);
        let origin = origin_of(&*ctx);

        let parents_of = |items: &[WorkItem]| -> HashSet<String> {
            items.iter().filter_map(|item| item.parent_id.clone()).collect()
        };
        let parents = RefCell::new(parents_of(&dispatch.items().await?));
        let in_scope = |item: &WorkItem| {
            (node.scope == PlanDispatchNodeScope::Plan || Some(&item.request_id) == request_id.as_ref())
                && (!node.leaves_only || !parents.borrow().contains(&item.id))
        };
        let resumable = dispatch.resumable();
        let mut deferred: HashMap<String, String> = HashMap::new();
        // The last wait this step announced, so `onWaiting: wait` logs a reason rather than a poll.
        let mut announced: Option<String> = None;

        loop {
            if ctx.signal().aborted() {
                return Ok(StepOutcome::failed(ErrorCode::Cancelled, "cancelled"));
            }
            if dispatch.fan.stopped() {
                // Cut short by failFast: nothing new can start, so there is nothing left to schedule. Just
                // let the children that were asked to stop finish stopping.
                if dispatch.fan.in_flight() == 0 {
                    break;
                }
                dispatch.fan.settled(None).await;
                continue;
            }
            // Watch before reading the plan, so a change that lands while the scheduler runs is not missed
            // until the next poll. Wake when a child finishes *or* the plan changes (an upstream item produced
            // the stage a dependant waits for, a decision was made, ...), so pipelining does not have to wait
            // for a slot to free.
            //
            // A change this run wrote is not news. Its own journal entries, and the `work-item.updated` the
            // projection of its own children produces, would otherwise re-schedule the whole plan for nothing,
            // and could wake the loop *inside* `run_child`, before the failure that child is reporting has
            // been turned into a `failFast` stop.
            let own = ctx.run().id.clone();
            let watch = watch_plan(&*ctx, &plan.id, node.poll_ms, move |event| {
                event.origin.run_id.as_ref() == Some(&own)
            });
            let options = ScheduleOptions {
                in_scope: Some(&in_scope),
                running: &dispatch.fan.keys(),
                policy: Some(&policy),
                origin: Some(&origin),
                ..ScheduleOptions::default()
            };
            let schedule = service.schedule(&plan.id, options).await?;
            let items = dispatch.items().await?;
            let by_id: IndexMap<&str, &WorkItem> = items.iter().map(|item| (item.id.as_str(), item)).collect();
            // An item another dispatcher owns stays "ready" as far as *this* plan is concerned, so it has to
            // come out of the ready set: otherwise it takes a launch slot every pass and the loop below never
            // settles.
            // So does an item that has become a parent since the last pass: its children are written first.
            parents.replace(parents_of(&items));
            let mut ready = schedule.ready;
            ready.retain(|offered| {
                let item = by_id.get(offered.work_item_id.as_str());
                !dispatch.claimed_elsewhere(&offered.work_item_id) && item.is_none_or(|item| in_scope(item))
            });

            for blocked in &schedule.unschedulable {
                let known = by_id.contains_key(blocked.work_item_id.as_str());
                if known && !dispatch.outcomes.borrow().contains_key(&blocked.work_item_id) {
                    service
                        .defer_work_item(&blocked.work_item_id, &blocked.reason, true, &origin)
                        .await?;
                }
            }
            for item in by_id.values() {
                if dispatch.fan.slots() == 0 {
                    break;
                }
                let interrupted = resumable.contains(&item.id)
                    && item.status == WorkItemStatus::InProgress
                    && in_scope(item)
                    && !dispatch.taken(&item.id)
                    && !dispatch.claimed_elsewhere(&item.id);
                if interrupted {
                    let reason = "re-attached after an interrupted attempt".to_owned();
                    dispatch.started(item, vec![reason]).await?;
                    dispatch.launch((*item).clone());
                }
            }
            for offered in &ready {
                if dispatch.fan.slots() == 0 {
                    break;
                }
                let item = by_id.get(offered.work_item_id.as_str());
                let Some(item) = item.filter(|item| !dispatch.taken(&item.id)) else {
                    continue;
                };
                service.clear_deferral(&item.id, &origin).await?;
                dispatch.started(item, offered.priority.reasons.clone()).await?;
                dispatch.launch((*item).clone());
            }
            if dispatch.fan.in_flight() > 0 {
                dispatch.fan.settled(Some(watch.woken.clone())).await;
                continue;
            }
            let mut pending: Vec<(String, String)> = Vec::new();
            for waiting in schedule.waiting {
                let on: Vec<String> = waiting.waiting_on.into_iter().map(|on| on.detail).collect();
                pending.push((waiting.work_item_id, on.join("; ")));
            }
            pending.extend(schedule.held.into_iter().map(|held| (held.work_item_id, held.reason)));
            if dispatch.fan.stopped() || pending.is_empty() || !ready.is_empty() {
                break;
            }
            let waits = node.on_waiting == PlanDispatchNodeOnWaiting::Wait;
            if waits && deadline.is_none_or(|deadline| wall.now() < deadline) {
                // One event per distinct reason, not one per poll: a day-long wait on an external dependency
                // used to write thousands of identical `step.waiting` entries (#76).
                let details = pending.iter().map(|(id, reason)| {
                    let slug = by_id.get(id.as_str()).map_or(id, |item| &item.slug);
                    format!("{slug}: {reason}")
                });
                let detail = details.collect::<Vec<_>>().join(" | ");
                if announced.as_ref() != Some(&detail) {
                    let mut event = StepWaiting::new(ctx.step_id().to_owned(), "plan".to_owned());
                    event.detail = Some(detail.clone());
                    announced = Some(detail);
                    ctx.emit(event.into()).await?;
                }
                watch.woken.clone().await;
                continue;
            }
            drop(watch);
            if waits {
                ctx.logger().warn(
                    "plan-dispatch: gave up waiting for the plan",
                    json!({
                        "node": ctx.node_id(),
                        "waitTimeoutMs": node.wait_timeout_ms,
                        "pending": pending.len(),
                    }),
                );
            }
            for (id, reason) in pending {
                service.defer_work_item(&id, &reason, false, &origin).await?;
                deferred.insert(id, reason);
            }
            break;
        }

        dispatch.fan.check()?;
        let parked: Vec<RunState> = dispatch.parked_children.borrow().values().cloned().collect();
        if let Some(parked) = paused_by_children(&*ctx, &parked).await? {
            return Ok(parked);
        }

        let mut final_items = dispatch.items().await?;
        final_items.retain(in_scope);
        let mut counts = Counts::new();
        let summary: Vec<Value> = final_items
            .iter()
            .map(|item| dispatch.summary_of(item, &deferred, &mut counts))
            .collect();
        // An item another dispatcher owns is not this step's failure, it is simply not its work.
        let outcome = if counts.any(&["failed", "blocked"]) {
            "failed"
        } else if counts.any(&["deferred", "skipped", "claimed", "cancelled"]) {
            "partial"
        } else {
            "complete"
        };
        set_vars(&*ctx, json!({ "dispatched": summary, "dispatchOutcome": outcome })).await?;
        let counted = to_value(&counts.0);
        if outcome == "failed" {
            let (failed, blocked, cancelled) = (counts.of("failed"), counts.of("blocked"), counts.of("cancelled"));
            let cancelled = match cancelled {
                0 => String::new(),
                cancelled => format!(", {cancelled} cancelled by failFast"),
            };
            let message = format!(
                "{} of {} work items did not complete ({failed} failed, {blocked} blocked{cancelled})",
                failed + blocked,
                summary.len()
            );
            return Ok(StepOutcome::failed(ErrorCode::RunState, message).with_details(json!({
                "summary": summary,
                "counts": counted,
                "itemWorkflowSource": item_workflow.source,
                "itemWorkflow": item_workflow.id,
            })));
        }
        Ok(completed(json!({
            "summary": summary,
            "counts": counted,
            "outcome": outcome,
            "itemWorkflowSource": item_workflow.source,
            "itemWorkflow": item_workflow.id,
        })))
    }
}

impl Dispatch {
    /// One line of the step's result, counted.
    fn summary_of(&self, item: &WorkItem, deferred: &HashMap<String, String>, counts: &mut Counts) -> Value {
        let claimed = self.claimed.borrow();
        let claimed = claimed.get(&item.id);
        let outcomes = self.outcomes.borrow();
        let outcome = outcomes.get(&item.id);
        let deferral = deferred.get(&item.id);
        let status = match (claimed, outcome) {
            (Some(_), _) => "claimed",
            (None, Some((status, _))) => status.as_str(),
            (None, None) => match item.status {
                WorkItemStatus::Done => "done",
                WorkItemStatus::Blocked => "blocked",
                _ if deferral.is_some() => "deferred",
                WorkItemStatus::Failed => "failed",
                _ => "skipped",
            },
        };
        counts.add(status);
        let mut line = json!({ "id": item.id, "slug": item.slug, "status": status });
        if let Some(run_id) = outcome.map(|(_, run_id)| run_id).or(item.run_id.as_ref()) {
            line["runId"] = run_id.as_str().into();
        }
        let reason = match claimed {
            Some(owner) => Some(format!("claimed by run {owner}")),
            None => deferral.or(item.deferred_reason.as_ref()).cloned(),
        };
        if let Some(reason) = reason {
            line["reason"] = reason.into();
        }
        line
    }
}
