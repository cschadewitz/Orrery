//! The level above a run: a Request, its decomposition, a run of the shipped ai-sdlc workflow for each
//! work item with dependencies between them, and a summary. From
//! packages/engine/test/program.e2e.test.ts.

use orrery_admission::program::{FinishedRequest, ProgramOptions, ProgramService};
use orrery_base::{Json, json};
use orrery_js::json::from_value;
use orrery_model::{RequestStatus, RunOutcome, RunState, RunStatus, SubmissionCommand, WorkItem, WorkItemStatus};
use orrery_plan::project_work_items;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::ArtifactQuery;
use orrery_testkit::{ScriptedAgent, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, shipped_workflows};
use crate::support::{step, workflow};

/// Answers that bring each work item to its end, with these beside them.
fn playbook(more: Json) -> Json {
    let mut kinds = json!({
        "spec": [{
            "data": { "status": "ready", "risk": "low" },
            "body": "# Spec\n\nLong enough body to satisfy the design validation rule of eighty characters minimum.",
        }],
        "implementation": [{ "data": { "status": "done", "branch": "b" } }],
        "test-report": [{ "data": { "status": "done", "passed": true } }],
        "review": [{ "data": { "status": "done", "verdict": "approve" } }],
    });
    let more = more.as_object().unwrap().clone();
    kinds.as_object_mut().unwrap().extend(more);
    json!({ "kinds": kinds })
}

async fn submit_and_run(h: &Harness, options: ProgramOptions, command: Json) -> FinishedRequest {
    let program = ProgramService::new(h.orchestrator.clone(), options).unwrap();
    let command: SubmissionCommand = from_value(command).unwrap();
    program.submit_and_run(command).await.unwrap()
}

async fn items(h: &Harness) -> Vec<WorkItem> {
    let mut items = h.orchestrator.stores().work_items.list().await.unwrap();
    items.sort_by(|a, b| a.slug.cmp(&b.slug));
    items
}

fn statuses(items: &[WorkItem]) -> Vec<(&str, WorkItemStatus)> {
    items.iter().map(|item| (item.slug.as_str(), item.status)).collect()
}

async fn children(h: &Harness, state: &RunState) -> Vec<RunState> {
    let mut children = Vec::new();
    for id in &step(state, "dispatch").child_run_ids {
        children.push(h.orchestrator.get_state(id).await.unwrap());
    }
    children
}

#[test]
fn decomposes_a_request_and_runs_the_sdlc_loop_per_work_item_honouring_dependencies() {
    local(async {
        let h = Harness::new(playbook(json!({ "decomposition": [{
            "data": {
                "items": [
                    {
                        "slug": "db-schema",
                        "title": "DB schema",
                        "kind": "task",
                        "description": "tables",
                        "acceptanceCriteria": ["migration applies"],
                        "dependsOn": [],
                    },
                    {
                        "slug": "auth-api",
                        "title": "Auth API",
                        "kind": "feature",
                        "description": "login",
                        "dependsOn": ["db-schema"],
                    },
                    { "slug": "docs", "title": "Docs", "kind": "task", "description": "write docs", "dependsOn": [] },
                ],
                "rationale": "vertical slices",
            },
            "body": "Breakdown narrative.",
        }] })));
        let command = json!({ "title": "Add authentication", "body": "Users must be able to log in." });
        let FinishedRequest { request, state } = submit_and_run(&h, ProgramOptions::default(), command).await;

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        let path = state.step_order.iter().map(|id| state.steps[id].node_id.as_str());
        assert_eq!(
            path.collect::<Vec<_>>(),
            [
                "start",
                "decompose",
                "register",
                "assess-risks",
                "decide",
                "schedule",
                "plan-gate",
                "dispatch",
                "summarize",
                "done",
            ]
        );

        let all_done = [
            ("auth-api", WorkItemStatus::Done),
            ("db-schema", WorkItemStatus::Done),
            ("docs", WorkItemStatus::Done),
        ];
        let work_items = items(&h).await;
        assert_eq!(statuses(&work_items), all_done);
        let stores = h.orchestrator.stores();
        let stored = stores.requests.get(&request.id).await.unwrap().unwrap();
        assert_eq!(stored.status, RequestStatus::Completed);

        // Dependency order: auth-api's child run must have been created after db-schema's finished.
        let children = children(&h, &state).await;
        assert_eq!(children.len(), 3);
        let item_of = |child: &RunState| {
            let item = child.run.work_item_id.as_ref().unwrap();
            work_items.iter().find(|own| own.id == *item).unwrap()
        };
        let by_slug = |slug: &str| children.iter().find(|child| item_of(child).slug == slug).unwrap();
        let finished = by_slug("db-schema").run.completed_at.as_ref().unwrap();
        assert!(by_slug("auth-api").run.created_at >= *finished);
        let dir = h.workspace.path().to_string_lossy();
        for child in &children {
            assert_eq!(child.run.workspace.cwd, dir);
        }
        assert_eq!(by_slug("docs").run.status, RunStatus::Completed);

        // Each child run produced its own artifacts under its slug and the summary prompt saw dispatch results.
        let reports = ArtifactQuery {
            kind: Some("deploy-report".to_owned()),
            ..ArtifactQuery::default()
        };
        let artifacts = stores.artifacts.list(reports).await.unwrap();
        assert_eq!(artifacts.len(), 3);
        for artifact in &artifacts {
            let from = &artifact.produced_by;
            let child = children.iter().find(|child| child.run.id == from.run_id).unwrap();
            assert_eq!(
                artifact.path.as_ref().unwrap().replace('\\', "/"),
                format!(
                    "{}/.orrery/work/{}/.orrery-attempts/{}/{}/deploy-report.md",
                    dir.replace('\\', "/"),
                    item_of(child).slug,
                    child.run.id,
                    from.step_run_id.as_ref().unwrap()
                )
            );
        }
        let prompts = h.prompts();
        let summary = prompts.iter().find(|text| text.contains("Summarise the program"));
        let summary = summary.expect("the prompt of the summary");
        assert!(summary.contains("`auth-api`: done"), "{summary}");
        assert!(summary.contains("vertical slices"), "{summary}");

        // Work-item status is a projection, not a side-write: scribble over the documents the way a
        // crash mid-dispatch would and the program run's own log puts every one of them back.
        for item in work_items.clone() {
            let scribbled = WorkItem {
                status: WorkItemStatus::InProgress,
                ..item
            };
            stores.work_items.put(scribbled).await.unwrap();
        }
        project_work_items(stores, &state, "2020-01-01T00:00:00.000Z")
            .await
            .unwrap();
        assert_eq!(statuses(&items(&h).await), all_done);
    });
}

#[test]
fn blocks_dependants_when_a_prerequisite_fails_and_fails_the_program() {
    local(async {
        let h = Harness::new(playbook(json!({
            // Every build fails its tests.
            "test-report": [{ "data": { "status": "done", "passed": false } }],
            "decomposition": [{ "data": { "items": [
                { "slug": "a", "title": "A", "dependsOn": [] },
                { "slug": "b", "title": "B", "dependsOn": ["a"] },
            ] } }],
        })));
        let command = json!({ "title": "x", "body": "y", "vars": { "maxBuildAttempts": 1 } });
        let FinishedRequest { state, .. } = submit_and_run(&h, ProgramOptions::default(), command).await;

        assert_eq!(state.run.status, RunStatus::Failed);
        let items = items(&h).await;
        assert_eq!(
            statuses(&items),
            [("a", WorkItemStatus::Failed), ("b", WorkItemStatus::Blocked)]
        );
        let reason = items[1].deferred_reason.as_deref().unwrap();
        assert!(reason.contains("a is failed"), "{reason}");
    });
}

#[test]
fn dispatches_work_items_to_the_configured_item_workflow() {
    local(async {
        let mut workflows = shipped_workflows();
        workflows.register(workflow(
            r#"
id: my-sdlc
name: "Minimal item workflow"
version: "1"
start: start
nodes:
  start: { type: start }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: done }
"#,
        ));
        let playbook = playbook(json!({
            "decomposition": [{ "data": { "items": [{ "slug": "only", "title": "Only", "dependsOn": [] }] } }],
        }));
        let h = Harness::with(ScriptedAgent::new(playbook), |options| {
            options.workflows = workflows.into();
        });
        let options = ProgramOptions {
            item_workflow_id: Some("my-sdlc".to_owned()),
            ..ProgramOptions::default()
        };
        let FinishedRequest { state, .. } = submit_and_run(&h, options, json!({ "title": "x", "body": "y" })).await;

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let ran = children(&h, &state).await;
        let ran = ran.iter().map(|child| child.run.workflow_id.as_str());
        assert_eq!(ran.collect::<Vec<_>>(), ["my-sdlc"]);
    });
}
