//! What may run now and why, and what a dependent item is told about the items before it.

use std::collections::{HashSet, VecDeque};

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_core::events::reduce_run;
use orrery_core::is_terminal_status;
use orrery_core::plan::{
    CompactSchedule, Schedule, ScheduleInput, SchedulingPolicyOverrides, compact_schedule, compute_schedule,
    explain_work_item,
};
use orrery_js::json::Value;
use orrery_model::{
    DEPENDENCY_START_PHASE, DependencyStatus, DependencyTarget, DependencyType, PlanEventScheduleComputed, PlanOrigin,
    StepStatus, WorkItem, WorkItemStatus,
};
use serde::Serialize;

use super::{PlanService, PlanSnapshot, filled, system_origin};

#[derive(Clone, Copy, Default)]
pub struct ScheduleOptions<'a> {
    pub policy: Option<&'a SchedulingPolicyOverrides>,
    pub in_scope: Option<&'a dyn Fn(&WorkItem) -> bool>,
    pub running: &'a [String],
    /// Append a `schedule.computed` journal entry.
    pub record: bool,
    pub run_id: Option<&'a str>,
    pub origin: Option<&'a PlanOrigin>,
}

/// What a downstream item's agents are told about an upstream item.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamContext {
    pub slug: String,
    pub title: String,
    pub status: WorkItemStatus,
    pub r#type: DependencyType,
    pub required_by: String,
    pub artifacts: IndexMap<String, UpstreamArtifact>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UpstreamArtifact {
    pub id: String,
    pub data: IndexMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// A run tree wider than this is not walked further.
const MOST_RUNS_WALKED: usize = 64;

/// `core`'s account of one item, word for word, then a line for each of its dependencies and risks.
/// `schedule.explain` answers with the same lines as `orrery plan explain`.
pub fn explain_item(schedule: &Schedule, snapshot: &PlanSnapshot, work_item_id: &str) -> Vec<String> {
    let mut lines = explain_work_item(schedule, &snapshot.items, work_item_id);
    for dependency in snapshot.dependencies.iter().filter(|d| d.from == work_item_id) {
        let phase = match dependency.required_by.as_str() {
            DEPENDENCY_START_PHASE => String::new(),
            phase => format!(", by {phase}"),
        };
        let live = schedule.dependency_states.get(&dependency.id);
        let detail = live.map_or(dependency.status.as_str(), |live| &live.detail);
        lines.push(format!("dependency ({}{phase}): {detail}", dependency.r#type));
    }
    for risk in &snapshot.risks {
        if risk.affects.iter().any(|id| id == work_item_id) {
            lines.push(format!(
                "risk {}: {} (L{} x I{})",
                risk.key, risk.status, risk.likelihood, risk.impact
            ));
        }
    }
    lines
}

impl PlanService {
    pub async fn schedule(&self, plan_id: &str, options: ScheduleOptions<'_>) -> Result<Schedule> {
        let snapshot = self.snapshot(plan_id).await?;
        let schedule = compute_schedule(&ScheduleInput {
            plan: &snapshot.plan,
            items: &snapshot.items,
            dependencies: &snapshot.dependencies,
            risks: &snapshot.risks,
            decisions: &snapshot.decisions,
            now: &self.clock().iso_now(),
            policy: options.policy,
            in_scope: options.in_scope,
            running: options.running,
        });
        if options.record {
            let mut computed = PlanEventScheduleComputed::new(
                schedule.ready.iter().map(|item| item.work_item_id.clone()).collect(),
                schedule.waiting.iter().map(|item| item.work_item_id.clone()).collect(),
                schedule.held.iter().map(|item| item.work_item_id.clone()).collect(),
                schedule
                    .unschedulable
                    .iter()
                    .map(|item| item.work_item_id.clone())
                    .collect(),
                schedule.critical_path.work_item_ids.clone(),
            );
            computed.run_id = options.run_id.filter(|id| !id.is_empty()).map(str::to_owned);
            let origin = options.origin.cloned().unwrap_or_else(system_origin);
            self.journal(plan_id, &origin, computed).await?;
        }
        Ok(schedule)
    }

    pub async fn compact_schedule(&self, plan_id: &str, options: ScheduleOptions<'_>) -> Result<CompactSchedule> {
        let (schedule, snapshot) = futures_util::try_join!(self.schedule(plan_id, options), self.snapshot(plan_id))?;
        Ok(compact_schedule(&schedule, &snapshot.items))
    }

    pub async fn explain(&self, plan_id: &str, slug_or_id: &str) -> Result<Vec<String>> {
        let item = self.require_item(plan_id, slug_or_id).await?;
        let (schedule, snapshot) = futures_util::try_join!(
            self.schedule(plan_id, ScheduleOptions::default()),
            self.snapshot(plan_id)
        )?;
        let mut lines = explain_item(&schedule, &snapshot, &item.id);
        if let Some(run_id) = filled(&item.run_id)
            && item.status == WorkItemStatus::InProgress
        {
            lines.extend(self.agent_slot_waits(run_id).await);
        }
        Ok(lines)
    }

    /// Steps of an item's run, or of the child runs it is waiting on, that are queued for an agent session
    /// slot (#873), each with the cap and its use as the engine recorded them. A dispatched item is `running`
    /// in the schedule, so this is the only place `plan explain` can say that it is in fact waiting, and for
    /// what. Bounded: a run tree wider than 64 runs is not walked further.
    pub async fn agent_slot_waits(&self, run_id: &str) -> Vec<String> {
        let mut lines = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([run_id.to_owned()]);
        while seen.len() < MOST_RUNS_WALKED
            && let Some(id) = queue.pop_front()
        {
            if !seen.insert(id.clone()) {
                continue;
            }
            let events = self.stores().events.read(&id).await.unwrap_or_default();
            let Ok(state) = reduce_run(&events) else {
                continue;
            };
            if is_terminal_status(state.run.status) {
                continue;
            }
            for step in state.step_order.iter().filter_map(|id| state.steps.get(id)) {
                if step.status == StepStatus::Waiting && step.waiting_on.as_deref() == Some("agent-slot") {
                    let detail = step.waiting_detail.as_deref().unwrap_or("waiting for an agent slot");
                    lines.push(format!("{}: {detail}", step.node_id));
                }
                if matches!(step.status, StepStatus::Running | StepStatus::Waiting) {
                    queue.extend(step.child_run_ids.iter().cloned());
                }
            }
        }
        lines
    }

    /// Upstream items and their artifacts, for the dependent item's prompts (`vars.upstream`).
    pub async fn upstream_context(&self, work_item_id: &str) -> Result<Vec<UpstreamContext>> {
        let item = self.stores().work_items.get(work_item_id).await?;
        let Some(plan_id) = item.and_then(|item| item.plan_id).filter(|id| !id.is_empty()) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for dependency in self.stores().plan.dependencies.list().await? {
            let DependencyTarget::WorkItem(target) = &dependency.target else {
                continue;
            };
            if dependency.plan_id != plan_id
                || dependency.from != work_item_id
                || dependency.status == DependencyStatus::Waived
            {
                continue;
            }
            let Some(upstream) = self.stores().work_items.get(&target.work_item_id).await? else {
                continue;
            };
            let mut artifacts = IndexMap::new();
            for (kind, id) in &upstream.produced {
                if let Some(artifact) = self.stores().artifacts.get(id).await? {
                    let artifact = UpstreamArtifact {
                        path: filled(&artifact.path).cloned(),
                        id: artifact.id,
                        data: artifact.data,
                    };
                    artifacts.insert(kind.clone(), artifact);
                }
            }
            out.push(UpstreamContext {
                slug: upstream.slug,
                title: upstream.title,
                status: upstream.status,
                r#type: dependency.r#type,
                stage: filled(&target.stage).cloned(),
                required_by: dependency.required_by,
                artifacts,
            });
        }
        Ok(out)
    }
}
