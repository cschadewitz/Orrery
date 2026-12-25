//! The planning layer end to end, with the shipped program workflow and the scripted ACP agent: decisions
//! made by matrix before dependants run, stage-level and build-phase dependencies pipelining item runs,
//! risks lifted from artifacts, and a second request that depends on the first one's work (deferred, then
//! picked up by `plan-resume`). From packages/engine/test/plan.e2e.test.ts.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

use orrery_admission::program::{FinishedRequest, ProgramOptions, ProgramService};
use orrery_base::{Json, json};
use orrery_js::json::to_value;
use orrery_js::regexp::RegExp;
use orrery_model::{
    PlanEventPayload, PlanOriginKind, RequestStatus, RunOutcome, RunState, RunStatus, StepRun, StepStatus,
    SubmissionCommand, WorkItem, WorkItemStatus,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, Orchestrator as _, OrchestratorControl as _};
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, shipped_workflows};
use crate::support::{starting, step, workflow};

const LONG_SPEC: &str =
    "# Spec\n\nLong enough body to satisfy the design validation rule of eighty characters minimum.";

/// Answers that bring each work item to its end, with these beside them.
fn playbook(more: Json) -> Json {
    let mut kinds = json!({
        "spec": [{
            "data": {
                "status": "ready",
                "risk": "low",
                "risks": [{ "key": "flaky-tests", "title": "Flaky integration tests", "likelihood": 2, "impact": 2 }],
            },
            "body": LONG_SPEC,
        }],
        "implementation": [{ "data": { "status": "done", "branch": "b" } }],
        "test-report": [{ "data": { "status": "done", "passed": true } }],
        "review": [{ "data": { "status": "done", "verdict": "approve" } }],
    });
    let more = more.as_object().unwrap().clone();
    kinds.as_object_mut().unwrap().extend(more);
    json!({ "kinds": kinds })
}

fn program(h: &Harness) -> ProgramService {
    ProgramService::new(h.orchestrator.clone(), ProgramOptions::default()).unwrap()
}

async fn submit_and_run(program: &ProgramService, title: &str, body: &str) -> FinishedRequest {
    let command = SubmissionCommand::new(title.to_owned(), body.to_owned());
    program.submit_and_run(command).await.unwrap()
}

#[track_caller]
fn assert_completed(state: &RunState) {
    assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
}

/// The nodes a run went through.
fn path(state: &RunState) -> Vec<&str> {
    let steps = state.step_order.iter().map(|id| state.steps[id].node_id.as_str());
    steps.collect()
}

/// Each run that a step started.
async fn children(h: &Harness, step: &StepRun) -> Vec<RunState> {
    let mut children = Vec::new();
    for id in &step.child_run_ids {
        children.push(h.orchestrator.get_state(id).await.unwrap());
    }
    children
}

/// The items of the plan `default`, by slug.
async fn planned(h: &Harness) -> HashMap<String, WorkItem> {
    let plan = h.orchestrator.plan.get_plan("default").await.unwrap().unwrap();
    let snapshot = h.orchestrator.plan.snapshot(&plan.id).await.unwrap();
    let items = snapshot.items.into_iter();
    items.map(|item| (item.slug.clone(), item)).collect()
}

fn sorted(texts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut texts = Vec::from_iter(texts);
    texts.sort();
    texts
}

#[track_caller]
fn assert_matches(text: &str, pattern: &str) {
    let found = RegExp::new(pattern, "").unwrap().test(text);
    assert!(found, "{text:?} does not match {pattern}");
}

const PROGRAM: [&str; 10] = [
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
];

fn three_slices() -> Json {
    playbook(json!({
        "decomposition": [{ "data": {
            "items": [
                { "slug": "core", "title": "Core", "estimate": "M" },
                { "slug": "api", "title": "API", "dependsOn": ["core@spec", "decision:store"], "priority": "high" },
                { "slug": "ui", "title": "UI", "dependsOn": ["api#build"] },
            ],
            "decisions": [{
                "key": "store",
                "title": "Session store",
                "question": "Cookie or Redis?",
                "options": [{ "key": "cookie", "name": "Cookie" }, { "key": "redis", "name": "Redis" }],
                "blocks": ["api"],
            }],
            "rationale": "three slices",
        } }],
        "risk-register": [{ "data": {
            "status": "done",
            "risks": [
                { "key": "ui-regressions", "title": "UI regressions", "likelihood": 3, "impact": 3, "affects": ["ui"] },
            ],
            "summary": "one medium risk",
        } }],
        "decision-matrix": [{ "data": {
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
        } }],
    }))
}

#[test]
fn decides_then_dispatches_in_dependency_order_with_stage_level_pipelining_and_build_phase_waits() {
    local(async {
        let h = Harness::new(three_slices());
        let FinishedRequest { request, state } = submit_and_run(&program(&h), "Sessions", "Add sessions.").await;
        assert_completed(&state);
        assert_eq!(path(&state), PROGRAM);

        let plan = h.orchestrator.plan.get_plan("default").await.unwrap().unwrap();
        let snapshot = h.orchestrator.plan.snapshot(&plan.id).await.unwrap();
        let item = |slug: &str| snapshot.items.iter().find(|item| item.slug == slug).unwrap();
        assert_eq!(snapshot.items.len(), 3);
        for slug in ["core", "api", "ui"] {
            assert_eq!(item(slug).status, WorkItemStatus::Done, "{slug}");
        }

        // Decision: made by the matrix inside the decide loop, before api ran.
        assert_includes(
            &snapshot.decisions,
            json!([{
                "key": "store",
                "status": "decided",
                "chosen": "cookie",
                "decidedBy": "matrix",
                "rationale": "v1 favours simplicity",
            }]),
        );
        let decides = children(&h, step(&state, "decide")).await;
        assert_eq!(decides.len(), 1);
        let decides = &decides[0];
        assert_eq!(path(decides), ["start", "matrix", "resolve", "done"]);
        let written: PathBuf = [
            ".orrery",
            "program",
            &request.id,
            "decisions",
            ".orrery-attempts",
            &decides.run.id,
            &step(decides, "matrix").id,
            "store.md",
        ]
        .iter()
        .collect();
        assert_eq!(
            decides.artifacts[0].path.as_deref(),
            h.workspace.path().join(written).to_str()
        );
        let prompts = h.prompts();
        let prompt = |text: &str| prompts.iter().find(|prompt| prompt.contains(text)).unwrap();
        let waiting = "Work items waiting on this decision: api";
        assert!(prompt("You are the **architect**").contains(waiting));

        // Risks: from the register (affects ui) and from every spec (attached to the producing item).
        let risks = |key: &str| Vec::from_iter(snapshot.risks.iter().filter(move |risk| risk.key == key));
        let of_ui = risks("ui-regressions")[0];
        assert_eq!(of_ui.affects, [item("ui").id.clone()]);
        assert_eq!(of_ui.origin.kind, PlanOriginKind::Artifact);
        // One record per key, however many item runs declared it concurrently, and one journal entry per
        // dependency.
        assert_eq!(risks("flaky-tests").len(), 1);
        assert_eq!(
            sorted(risks("flaky-tests")[0].affects.clone()),
            sorted(["api", "core", "ui"].map(|slug| item(slug).id.clone()))
        );

        // Dispatch order and pipelining: api started after core's spec existed but before core finished.
        let runs = children(&h, step(&state, "dispatch")).await;
        let run_of = |slug: &str| {
            let wanted = Some(item(slug).id.clone());
            runs.iter().find(|run| run.run.work_item_id == wanted).unwrap()
        };
        let (core, api, ui) = (run_of("core"), run_of("api"), run_of("ui"));
        let core_spec = core
            .artifacts
            .values()
            .find(|artifact| artifact.kind == "spec")
            .unwrap();
        assert!(api.run.created_at >= core_spec.created_at);
        assert!(Some(&api.run.created_at) < core.run.completed_at.as_ref());
        // ui could only start once api was underway, held its build until api was done, and its build prompt
        // carried api's artifacts.
        assert!(ui.run.created_at >= api.run.created_at);
        let ui_await = step(ui, "await-deps");
        assert_eq!(ui_await.status, StepStatus::Completed);
        assert_includes(
            &ui_await.result.as_ref().unwrap().data,
            json!({ "phase": "build", "satisfied": ["api is done"] }),
        );
        assert!(ui_await.completed_at.is_some() && ui_await.completed_at >= api.run.completed_at);
        let builds = prompts
            .iter()
            .filter(|prompt| prompt.contains("You are the **build agent**"));
        let ui_build = builds.into_iter().find(|prompt| prompt.contains("(`ui`)")).unwrap();
        assert!(ui_build.contains("Upstream work this item depends on"));
        assert_matches(ui_build, r"`api` \(done; blocks, required by build\)");
        let artifacts = &h.orchestrator.stores().artifacts;
        let implementation = &item("api").produced["implementation"];
        let implementation = artifacts.get(implementation).await.unwrap().unwrap();
        assert!(ui_build.contains(implementation.path.as_deref().unwrap()));

        // Schedule artifact + gate + journal.
        assert!(state.artifacts.values().any(|artifact| artifact.kind == "schedule"));
        assert_includes(
            &state.run.vars["schedule"],
            json!({
                "ready": [{ "slug": "core" }],
                "waiting": [{ "slug": "api" }, { "slug": "ui" }],
                "criticalPath": ["core", "api", "ui"],
            }),
        );
        assert_eq!(state.run.vars["dispatchOutcome"], "complete");
        let journal = h.orchestrator.plan.journal_of(&plan.id).await.unwrap();
        let slug_of = |id: &str| {
            let item = snapshot.items.iter().find(|item| item.id == id);
            item.unwrap().slug.as_str()
        };
        let started = journal.iter().filter_map(|entry| match &entry.payload {
            PlanEventPayload::DispatchStarted(started) => Some(slug_of(&started.work_item_id)),
            _ => None,
        });
        assert_eq!(Vec::from_iter(started), ["core", "api", "ui"]);
        let resolved = journal.iter().filter_map(|entry| match &entry.payload {
            PlanEventPayload::DependencyResolved(resolved) => Some(resolved.dependency_id.as_str()),
            _ => None,
        });
        let resolved = Vec::from_iter(resolved);
        assert_eq!(
            HashSet::<&str>::from_iter(resolved.iter().copied()).len(),
            resolved.len()
        );
        // The decision was resolved once, although the artifact was ingested at `artifact.recorded` and then
        // handed to `custom:decision-matrix` (#79).
        let decided = journal
            .iter()
            .filter(|entry| matches!(entry.payload, PlanEventPayload::DecisionResolved(_)));
        assert_eq!(decided.count(), 1);
        // Every status `orrery plan show` reports is backed by a `work-item.updated` entry the run-log
        // projection wrote: the plan side no longer sets the field alongside it, so the journal and the read
        // model cannot drift apart when a run dies mid-dispatch.
        let mut last_status = HashMap::new();
        for entry in &journal {
            if let PlanEventPayload::WorkItemUpdated(updated) = &entry.payload
                && let Some(status) = updated.changes.get("status")
            {
                last_status.insert(slug_of(&updated.work_item_id), status.clone());
                assert_eq!(entry.origin.kind, PlanOriginKind::System);
                assert_eq!(entry.origin.run_id.as_ref(), Some(&state.run.id));
            }
        }
        let done = ["core", "api", "ui"].map(|slug| (slug, json!("done")));
        assert_eq!(last_status, HashMap::from(done));
        assert!(prompt("Summarise the program").contains("Critical path: core -> api -> ui"));
    });
}

#[test]
fn defers_work_that_depends_on_another_request_and_plan_resume_picks_it_up_once_that_delivered() {
    local(async {
        let h = Harness::new(playbook(json!({ "decomposition": [
            { "data": {
                "items": [{ "slug": "a1", "title": "A1" }, { "slug": "a2", "title": "A2", "dependsOn": ["b1"] }],
                "rationale": "A",
            } },
            { "data": { "items": [{ "slug": "b1", "title": "B1" }], "rationale": "B" } },
        ] })));
        let program = program(&h);
        let a = submit_and_run(&program, "A", "first").await;
        assert_completed(&a.state);
        assert_eq!(a.state.run.vars["dispatchOutcome"], "partial");
        let plans = &h.orchestrator.plan;
        let plan = plans.get_plan("default").await.unwrap().unwrap();
        let items = planned(&h).await;
        assert_eq!(items["a1"].status, WorkItemStatus::Done);
        assert_eq!(items["a2"].status, WorkItemStatus::Pending);
        assert_matches(items["a2"].deferred_reason.as_deref().unwrap(), "external 'b1'");
        assert_includes(
            &a.state.run.vars["dispatched"],
            json!([{ "slug": "a1", "status": "done" }, { "slug": "a2", "status": "deferred" }]),
        );

        let b = submit_and_run(&program, "B", "second").await;
        assert_completed(&b.state);
        let items = planned(&h).await;
        assert_eq!(items["b1"].status, WorkItemStatus::Done);
        // A request-scoped dispatch does not run A's items.
        assert_eq!(items["a2"].status, WorkItemStatus::Pending);
        let again = plans.get_plan("default").await.unwrap().unwrap();
        assert_eq!(again.id, plan.id);
        assert_eq!(again.request_ids, [a.request.id, b.request.id]);

        let resume = h
            .start_and_run(starting("plan-resume", json!({ "plan": "default" })))
            .await;
        assert_completed(&resume);
        let items = planned(&h).await;
        assert_eq!(items["a2"].status, WorkItemStatus::Done);
        assert_eq!(items["a2"].deferred_reason, None);
        let journal = plans.journal_of(&plan.id).await.unwrap();
        let types: HashSet<String> = journal
            .iter()
            .map(|entry| to_value(entry)["type"].as_str().unwrap().to_owned())
            .collect();
        for wanted in [
            "dispatch.deferred",
            "dependency.bound",
            "dependency.resolved",
            "dispatch.started",
        ] {
            assert!(types.contains(wanted), "{wanted} in {types:?}");
        }
        assert_eq!(plans.explain(&plan.id, "a2").await.unwrap()[0], "a2: done");
    });
}

const MY_SDLC: &str = r#"
id: my-sdlc
name: "Minimal item workflow"
version: "1"
start: start
nodes:
  start: { type: start }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: done }
"#;

#[test]
fn plan_resume_dispatches_deferred_items_to_the_configured_item_workflow_and_not_a_pinned_ai_sdlc() {
    local(async {
        let mut workflows = shipped_workflows();
        workflows.register(workflow(MY_SDLC));
        let agent = ScriptedAgent::new(playbook(json!({ "decomposition": [
            { "data": { "items": [{ "slug": "a1", "title": "A1", "dependsOn": ["b1"] }], "rationale": "A" } },
            { "data": { "items": [{ "slug": "b1", "title": "B1" }], "rationale": "B" } },
        ] })));
        let h = Harness::with(agent, |options| options.workflows = Rc::new(workflows));
        let program = program(&h);
        let a = submit_and_run(&program, "A", "first").await;
        assert_eq!(a.state.run.vars["dispatchOutcome"], "partial");
        let b = submit_and_run(&program, "B", "second").await;
        assert_completed(&b.state);

        // What `orrery plan dispatch` does: seed `vars.itemWorkflow` from `program.itemWorkflow`.
        let vars = json!({ "plan": "default", "itemWorkflow": "my-sdlc" });
        let resume = h.start_and_run(starting("plan-resume", vars)).await;
        assert_completed(&resume);
        let children = children(&h, step(&resume, "dispatch")).await;
        let workflows = children.iter().map(|child| child.run.workflow_id.as_str());
        assert_eq!(Vec::from_iter(workflows), ["my-sdlc"]);
    });
}

#[test]
fn parks_the_program_when_an_items_gate_needs_a_human_and_resumes_into_the_same_child_runs() {
    local(async {
        // The first spec is high-risk, so `one`'s spec gate asks a human; the second (for `two`)
        // auto-approves.
        let spec = |risk: &str| json!({ "data": { "status": "ready", "risk": risk }, "body": LONG_SPEC });
        let agent = ScriptedAgent::new(playbook(json!({
            "spec": [spec("high"), spec("low")],
            "decomposition": [{ "data": {
                "items": [{ "slug": "one", "title": "One" }, { "slug": "two", "title": "Two", "dependsOn": ["one"] }],
                "rationale": "two slices",
            } }],
            "risk-register": [{ "data": { "status": "done", "risks": [], "summary": "nothing to report" } }],
        })));
        let h = Harness::with(agent, |options| options.human_input = Some(Rc::new(PausingHumanInput)));
        let program = program(&h);
        let FinishedRequest { request, state: parked } = submit_and_run(&program, "Gated", "x").await;
        let items = async || {
            let items = h.orchestrator.stores().work_items.list().await.unwrap();
            let own = items.into_iter().filter(|item| item.request_id == request.id);
            sorted(own.map(|item| format!("{}:{}", item.slug, item.status)))
        };

        // The program run is parked, not failed: `one` is still in progress and `two` has not started.
        assert_eq!(parked.run.status, RunStatus::Paused, "{:?}", parked.run.error);
        assert_eq!(items().await, ["one:in-progress", "two:pending"]);
        let first_attempt = step(&parked, "dispatch");
        let branches = first_attempt.children.iter().map(|child| child.branch.as_deref());
        assert_eq!(Vec::from_iter(branches), [Some("one")]);
        let query = h.orchestrator.pending_inputs(None, None).await.unwrap().remove(0);
        assert_matches(&query.question, "Approve the spec for One");

        h.orchestrator
            .answer(AnswerInput {
                request_id: query.id,
                answer: "approve".to_owned(),
                ..AnswerInput::default()
            })
            .await
            .unwrap();
        let state = program.resume(&parked.run.id).await.unwrap();
        assert_completed(&state);
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        assert_eq!(items().await, ["one:done", "two:done"]);

        // The re-attempted dispatch step resumed `one`'s existing child run instead of spawning another, then
        // ran `two`.
        let steps = state.step_order.iter().map(|id| &state.steps[id]);
        let attempts = Vec::from_iter(steps.filter(|step| step.node_id == "dispatch"));
        assert_eq!(Vec::from_iter(attempts.iter().map(|step| step.attempt)), [1, 2]);
        let links = attempts[1].children.iter();
        let links = links.map(|child| (child.branch.as_deref().unwrap(), child.resumed.unwrap_or(false)));
        assert_eq!(Vec::from_iter(links), [("one", true), ("two", false)]);
        assert_eq!(attempts[1].child_run_ids[0], first_attempt.child_run_ids[0]);
        let request = h.orchestrator.stores().requests.get(&request.id).await.unwrap();
        assert_eq!(request.unwrap().status, RequestStatus::Completed);
    });
}
