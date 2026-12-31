//! A work item's status as a *projection* of the event log.
//!
//! ADR 0001: every state change is an event. A work item's progress is therefore not written as the
//! dispatcher goes along. It is derived from what the fan-out step recorded about the branch that stands
//! for the item (`child.spawned` / `child.finished` / `branch.skipped`) and mirrored into the document
//! store, which is a cache. A crash cannot leave an item stranded in `in-progress`: replaying the parent
//! run's log recomputes every status from scratch.
//!
//! This module is the *only* writer of `WorkItem.status` / `runId` for an item that has a run: the
//! planning layer reacts to what is projected here ([`PlanService::on_work_items_projected`]) instead of
//! writing the same fields alongside it. `custom:plan-dispatch` never skips a branch, so under plan
//! dispatch no run log can produce `blocked` (an item the scheduler refused to start never gets a
//! branch), and that one the plan side owns ([`PlanService::defer_work_item`]), so the two can never
//! disagree. (A plain `parallel` fan-out does project `blocked`, from `branch.skipped` with reason
//! `dependency`.)
//!
//! [`PlanService::on_work_items_projected`]: crate::PlanService::on_work_items_projected
//! [`PlanService::defer_work_item`]: crate::PlanService::defer_work_item

use indexmap::IndexMap;
use orrery_base::Result;
use orrery_core::is_terminal_status;
use orrery_model::run::outcome_succeeded;
use orrery_model::{BranchSkipReason, Run, RunOutcome, RunState, RunStatus, WorkItem, WorkItemStatus};
use orrery_store::Stores;
use serde::{Serialize, Serializer};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItemProgress {
    pub status: WorkItemStatus,
    pub run_id: Option<String>,
}

/// A transition this projection mirrored onto a work item's document.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedWorkItem {
    /// The document as written.
    pub work_item: WorkItem,
    pub previous: WorkItemStatus,
    /// The fields that changed, as a patch.
    pub changes: ProjectedChanges,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedChanges {
    pub status: WorkItemStatus,
    /// `Some(None)` is a cleared one, written as `null`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<Option<String>>,
    /// The item is no longer deferred: `deferredReason: null`.
    #[serde(
        rename = "deferredReason",
        skip_serializing_if = "std::ops::Not::not",
        serialize_with = "as_null"
    )]
    pub clears_deferral: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "the shape serde asks for")]
fn as_null<S: Serializer>(_: &bool, serializer: S) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_none()
}

/// Repair an abandoned projection while claim release still excludes a successor. Terminal child outcomes
/// remain terminal; a missing child becomes pending. Running, paused and waiting children are deliberately
/// left alone.
pub async fn recover_released_work_item(
    stores: &Stores,
    work_item_id: &str,
    run: Option<&Run>,
    now: &str,
    retry_cancelled_run_id: Option<&str>,
) -> Result<Vec<ProjectedWorkItem>> {
    let Some(current) = stores.work_items.get(work_item_id).await? else {
        return Ok(Vec::new());
    };
    if current.status != WorkItemStatus::InProgress {
        return Ok(Vec::new());
    }
    if let Some(run) = run {
        if current.run_id.as_ref() != Some(&run.id) || !is_terminal_status(run.status) {
            return Ok(Vec::new());
        }
        if !(retry_cancelled_run_id == Some(&run.id) && run.status == RunStatus::Cancelled) {
            return mirror(
                stores,
                IndexMap::from([(work_item_id.to_owned(), progress_of(run))]),
                now,
            )
            .await;
        }
    }
    let next = WorkItem {
        status: WorkItemStatus::Pending,
        run_id: None,
        updated_at: now.to_owned(),
        ..current
    };
    stores.work_items.put(next.clone()).await?;
    Ok(vec![ProjectedWorkItem {
        work_item: next,
        previous: WorkItemStatus::InProgress,
        changes: ProjectedChanges {
            status: WorkItemStatus::Pending,
            run_id: Some(None),
            clears_deferral: false,
        },
    }])
}

/// The work item status that a run in this state implies. The single mapping: used both for the child
/// links a container step records and for an item run projected from its own log, so the two views of one
/// item cannot diverge.
pub fn work_item_status_of_run(status: Option<RunStatus>, outcome: Option<RunOutcome>) -> WorkItemStatus {
    match status {
        // Spawned, no `child.finished` yet.
        None => WorkItemStatus::InProgress,
        status if outcome_succeeded(status, outcome) => WorkItemStatus::Done,
        Some(RunStatus::Cancelled) => WorkItemStatus::Cancelled,
        // `completed` without a success outcome is a run that ran to the end and decided against itself.
        Some(RunStatus::Failed | RunStatus::Completed) => WorkItemStatus::Failed,
        Some(_) => WorkItemStatus::InProgress,
    }
}

fn progress_of(run: &Run) -> WorkItemProgress {
    WorkItemProgress {
        status: work_item_status_of_run(Some(run.status), run.outcome),
        run_id: Some(run.id.clone()),
    }
}

/// Derive the status of every work item this run fanned out over. Steps are walked in scheduling order so
/// a later attempt of the same node supersedes an earlier one.
pub fn derive_work_item_progress(state: &RunState) -> IndexMap<String, WorkItemProgress> {
    let mut out = IndexMap::new();
    let filled = |id: &Option<String>| id.clone().filter(|id| !id.is_empty());
    for step in state.step_order.iter().filter_map(|id| state.steps.get(id)) {
        for branch in &step.skipped_branches {
            // `claimed` says another run owns the item: its progress is that run's to project, not ours.
            let Some(item) = filled(&branch.work_item_id).filter(|_| branch.reason != BranchSkipReason::Claimed) else {
                continue;
            };
            let status = match branch.reason {
                BranchSkipReason::Dependency => WorkItemStatus::Blocked,
                _ => WorkItemStatus::Pending,
            };
            out.insert(item, WorkItemProgress { status, run_id: None });
        }
        for child in &step.children {
            let Some(item) = filled(&child.work_item_id) else {
                continue;
            };
            out.insert(
                item,
                WorkItemProgress {
                    status: work_item_status_of_run(child.status, child.outcome),
                    run_id: Some(child.run_id.clone()),
                },
            );
        }
    }
    out
}

/// Mirror the derived progress onto the work items' documents. Writes only what actually changed.
pub async fn project_work_items(stores: &Stores, state: &RunState, now: &str) -> Result<Vec<ProjectedWorkItem>> {
    let derived = derive_work_item_progress(state);
    if derived.is_empty() {
        return Ok(Vec::new());
    }
    mirror(stores, derived, now).await
}

/// The same projection for an item run no container step is driving: one started without a parent, or
/// resumed on its own after the program run that dispatched it had finished. Its own log is then the only
/// record of how it ended.
pub async fn project_work_item_for_run(stores: &Stores, run: &Run, now: &str) -> Result<Vec<ProjectedWorkItem>> {
    match run.work_item_id.as_ref().filter(|id| !id.is_empty()) {
        Some(item) => mirror(stores, IndexMap::from([(item.clone(), progress_of(run))]), now).await,
        None => Ok(Vec::new()),
    }
}

async fn mirror(
    stores: &Stores,
    derived: IndexMap<String, WorkItemProgress>,
    now: &str,
) -> Result<Vec<ProjectedWorkItem>> {
    let mut projected = Vec::new();
    for (id, progress) in derived {
        let Some(current) = stores.work_items.get(&id).await? else {
            continue;
        };
        let status = progress.status;
        // An item that has started or finished is no longer deferred; whatever reason the scheduler left
        // on it describes a wait that is over.
        let clears =
            current.deferred_reason.is_some() && !matches!(status, WorkItemStatus::Pending | WorkItemStatus::Blocked);
        let same_run = progress.run_id.is_none() || current.run_id == progress.run_id;
        if current.status == status && same_run && !clears {
            continue;
        }
        let run_id = progress.run_id.filter(|id| !id.is_empty());
        let previous = current.status;
        let mut next = WorkItem {
            status,
            updated_at: now.to_owned(),
            ..current
        };
        if run_id.is_some() {
            next.run_id.clone_from(&run_id);
        }
        if clears {
            next.deferred_reason = None;
        }
        projected.push(ProjectedWorkItem {
            work_item: next,
            previous,
            changes: ProjectedChanges {
                status,
                run_id: run_id.map(Some),
                clears_deferral: clears,
            },
        });
    }
    if !projected.is_empty() {
        let documents = projected.iter().map(|change| change.work_item.clone()).collect();
        stores.work_items.put_many(documents).await?;
    }
    Ok(projected)
}
