//! Claim-release recovery projects durable outcomes without disturbing resumable children. From
//! packages/engine/test/released-work-item.test.ts.

use orrery_base::json;
use orrery_js::json::from_value;
use orrery_model::{Run, RunOutcome, RunStatus, WorkItem, WorkItemStatus, Workspace};
use orrery_plan::recover_released_work_item;
use orrery_store::memory_stores;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

fn projects(status: RunStatus, outcome: Option<RunOutcome>, expected: WorkItemStatus) {
    local(async {
        let stores = memory_stores(None);
        let item: WorkItem = from_value(json!({
            "id": "wi_1",
            "requestId": "req_1",
            "slug": "api",
            "title": "API",
            "description": "",
            "kind": "task",
            "acceptanceCriteria": [],
            "dependsOn": [],
            "priority": "normal",
            "produced": {},
            "status": "in-progress",
            "runId": "run_child",
            "createdAt": "t",
            "updatedAt": "t",
        }))
        .unwrap();
        stores.work_items.put(item).await.unwrap();
        let (workflow, version) = ("item".to_owned(), "1".to_owned());
        let workspace = Workspace::new("local".to_owned(), "/work".to_owned());
        let child = Run {
            outcome,
            ..Run::new(
                "run_child".to_owned(),
                workflow,
                version,
                status,
                workspace,
                "t".to_owned(),
            )
        };
        let changes = recover_released_work_item(&stores, "wi_1", Some(&child), "later", None).await;
        let item = stores.work_items.get("wi_1").await.unwrap().unwrap();
        assert_eq!(item.status, expected);
        let changed = usize::from(expected != WorkItemStatus::InProgress);
        assert_eq!(changes.unwrap().len(), changed);
    });
}

#[test]
fn projects_completed_with_success_as_done() {
    projects(RunStatus::Completed, Some(RunOutcome::Success), WorkItemStatus::Done);
}

#[test]
fn projects_completed_with_failure_as_failed() {
    projects(RunStatus::Completed, Some(RunOutcome::Failure), WorkItemStatus::Failed);
}

#[test]
fn projects_failed_as_failed() {
    projects(RunStatus::Failed, None, WorkItemStatus::Failed);
}

#[test]
fn projects_cancelled_as_cancelled() {
    projects(RunStatus::Cancelled, None, WorkItemStatus::Cancelled);
}

#[test]
fn projects_running_as_in_progress() {
    projects(RunStatus::Running, None, WorkItemStatus::InProgress);
}

#[test]
fn projects_paused_as_in_progress() {
    projects(RunStatus::Paused, None, WorkItemStatus::InProgress);
}

#[test]
fn projects_waiting_as_in_progress() {
    projects(RunStatus::Waiting, None, WorkItemStatus::InProgress);
}
