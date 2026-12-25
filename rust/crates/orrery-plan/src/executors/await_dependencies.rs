//! `custom:plan-await`

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, Result, system_clock};
use orrery_core::plan::DependencyState;
use orrery_js::json::json;
use orrery_model::{DependencyType, NodeDef, StepWaiting};
use orrery_run::model::NodeValidation;
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};

use super::{completed, plan_service, set_vars, watch_plan};
use crate::generated::PlanAwaitNode;
use crate::node_validation::{invalid_node, parse_node, validate_node};
use crate::service::DependencyStanding;

pub struct PlanAwaitExecutor;

fn details(standings: &[&DependencyStanding]) -> String {
    let details: Vec<&str> = standings.iter().map(|standing| standing.detail.as_str()).collect();
    details.join("; ")
}

#[async_trait(?Send)]
impl NodeExecutor for PlanAwaitExecutor {
    fn node_type(&self) -> &str {
        PlanAwaitNode::TYPE
    }

    fn validate(&self, node: &NodeDef) -> Option<NodeValidation> {
        Some(validate_node::<PlanAwaitNode>(node))
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.execute_by(ctx, &*system_clock()).await
    }
}

impl PlanAwaitExecutor {
    /// `execute`, with `wall` for `Date.now()`. The limit counts by the wall clock and not by a timer: a machine
    /// that slept past it has waited long enough when it wakes.
    pub async fn execute_by(&self, ctx: Rc<dyn StepContext>, wall: &dyn Clock) -> Result<StepOutcome> {
        let ctx = &*ctx;
        let node: PlanAwaitNode = match parse_node(ctx.node()) {
            Ok(node) => node,
            Err(issues) => return Ok(invalid_node(ctx, &issues)),
        };
        let work_item_id = ctx.run().state.borrow().run.work_item_id.clone();
        let Some(work_item_id) = work_item_id.filter(|id| !id.is_empty()) else {
            return Ok(completed(json!({ "skipped": "no work item" })));
        };
        let item = ctx.stores().work_items.get(&work_item_id).await?;
        let Some(plan_id) = item.and_then(|item| item.plan_id).filter(|id| !id.is_empty()) else {
            return Ok(completed(json!({ "skipped": "work item is not in a plan" })));
        };
        let service = plan_service(ctx)?;
        let phase = node.phase.as_str();
        let started = wall.now();
        let deadline = started.saturating_add(node.timeout_ms);
        let mut announced = false;
        loop {
            if ctx.signal().aborted() {
                return Ok(StepOutcome::failed(ErrorCode::Cancelled, "cancelled"));
            }
            // Before the evaluation, not after: the dependency this run is waiting for may be satisfied while
            // `evaluate_dependencies_of` is reading, and a watch opened afterwards would miss it.
            let watch = watch_plan(ctx, &plan_id, node.poll_ms, |_| false);
            let mut standings = service.evaluate_dependencies_of(&work_item_id, Some(phase)).await?;
            standings.retain(|standing| standing.dependency.r#type == DependencyType::Blocks);
            let in_state = |state: DependencyState| -> Vec<&DependencyStanding> {
                standings.iter().filter(|standing| standing.state == state).collect()
            };
            let failed = in_state(DependencyState::Failed);
            if !failed.is_empty() {
                let ids: Vec<&str> = failed.iter().map(|standing| standing.dependency.id.as_str()).collect();
                let message = format!("dependencies required by '{phase}' failed: {}", details(&failed));
                return Ok(
                    StepOutcome::failed(ErrorCode::RunState, message).with_details(json!({ "dependencyIds": ids }))
                );
            }
            let waiting = in_state(DependencyState::Waiting);
            if waiting.is_empty() {
                drop(watch);
                let upstream = service.upstream_context(&work_item_id).await?;
                set_vars(ctx, json!({ "upstream": upstream })).await?;
                let satisfied: Vec<&str> = standings.iter().map(|standing| standing.detail.as_str()).collect();
                return Ok(completed(json!({
                    "phase": phase,
                    "waitedMs": wall.now() - started,
                    "satisfied": satisfied,
                })));
            }
            if wall.now() >= deadline {
                let message = format!(
                    "timed out waiting for dependencies required by '{phase}': {}",
                    details(&waiting)
                );
                return Ok(StepOutcome::failed(ErrorCode::StepTimeout, message).with_details(json!({})));
            }
            if !announced {
                let mut event = StepWaiting::new(ctx.step_id().to_owned(), "dependencies".to_owned());
                event.detail = Some(details(&waiting));
                ctx.emit(event.into()).await?;
                announced = true;
            }
            watch.woken.clone().await;
        }
    }
}
