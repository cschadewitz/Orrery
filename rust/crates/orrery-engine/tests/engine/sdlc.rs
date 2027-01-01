//! The shipped ai-sdlc workflow driven by the scripted agent: artifacts handed from step to step,
//! decisions on their front matter, the build and test loop, review rounds, asking again for a missing
//! artifact, and the gate that approves by itself. From packages/engine/test/sdlc.e2e.test.ts.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{Json, Promise, Result, json};

use orrery_model::{
    Artifact, OrreryEventPayload, Request, RequestSource, RequestSourceManual, RunOutcome, RunState, RunStatus,
    WorkItem,
};
use orrery_run::human_input::{HumanAnswer, HumanInputPort, HumanInputQuery};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_schema::Parse;
use orrery_testkit::{ScriptedAgent, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::support::starting;

fn work_item() -> Json {
    json!({
        "id": "wi_1",
        "requestId": "req_1",
        "slug": "auth-api",
        "title": "Auth API",
        "description": "Add login endpoint",
        "kind": "task",
        "acceptanceCriteria": ["POST /login returns a token"],
        "dependsOn": [],
        "status": "pending",
        "createdAt": "t",
        "updatedAt": "t",
    })
}

pub fn sdlc() -> StartRunOptions {
    starting("ai-sdlc", json!({ "workItem": work_item() }))
}

/// The nodes a run went through.
pub fn path(state: &RunState) -> Vec<&str> {
    let steps = state.step_order.iter().map(|id| &state.steps[id]);
    steps.map(|step| step.node_id.as_str()).collect()
}

#[test]
fn runs_plan_design_build_test_review_deploy_and_passes_artifacts_along() {
    local(async {
        let h = Harness::new(json!({ "kinds": {
            "spec": [{
                "data": { "status": "ready", "risk": "low" },
                "body": "# Spec\n\nRequirements: R1 login endpoint. Design: token service. Test strategy: unit + integration tests.",
            }],
            "implementation": [{ "data": { "status": "done", "branch": "orrery/auth-api" }, "body": "Implemented login." }],
            "test-report": [
                { "data": { "status": "done", "passed": false, "failures": 1 }, "body": "1 failing test" },
                { "data": { "status": "done", "passed": true, "failures": 0 }, "body": "all green" },
            ],
            "review": [
                { "data": { "status": "done", "verdict": "changes-requested" }, "body": "Please add rate limiting." },
                { "data": { "status": "done", "verdict": "approve" }, "body": "LGTM" },
            ],
        } }));
        let stores = h.orchestrator.stores();
        let [id, title, at] = ["req_1", "Auth request", "t"].map(str::to_owned);
        let request = Request::new(
            id,
            title,
            String::new(),
            RequestSource::Manual(RequestSourceManual {}),
            at.clone(),
            at,
        );
        stores.requests.put(request).await.unwrap();
        stores
            .work_items
            .put(WorkItem::parse(&work_item()).unwrap())
            .await
            .unwrap();
        let state = h
            .start_and_run(StartRunOptions {
                work_item_id: Some("wi_1".to_owned()),
                ..sdlc()
            })
            .await;

        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(state.run.outcome, Some(RunOutcome::Success));
        let expected = [
            "start",
            "plan",
            "design",
            "spec-gate",
            "await-deps",
            "bump-build",
            "build",
            "test",
            "tests-passed", // The tests fail: build again.
            "bump-build",
            "build",
            "test",
            "tests-passed",
            "bump-review",
            "review",
            "review-verdict", // Changes requested: build again.
            "bump-build",
            "build",
            "test",
            "tests-passed",
            "bump-review",
            "review",
            "review-verdict", // Approved.
            "deploy",
            "delivery-status",
            "done",
        ];
        assert_eq!(path(&state), expected);
        assert_includes(&state.run.vars, json!({ "buildAttempt": 3, "reviewRound": 2 }));

        let named = |name: &str| {
            let mut named = Vec::from_iter(state.artifacts.values().filter(|artifact| artifact.name == name));
            named.sort_by_key(|artifact| artifact.version);
            named
        };
        let data = |artifacts: Vec<&Artifact>, field: &str| {
            Vec::from_iter(artifacts.into_iter().map(|artifact| artifact.data[field].clone()))
        };
        assert_eq!(
            data(named("testReport"), "passed"),
            [json!(false), json!(true), json!(true)]
        );
        assert_eq!(
            data(named("review"), "verdict"),
            [json!("changes-requested"), json!("approve")]
        );
        let versions = named("implementation").into_iter().map(|artifact| artifact.version);
        assert_eq!(Vec::from_iter(versions), [1, 2, 3]);
        assert_eq!(named("deployReport").len(), 1);
        let spec = named("spec")[0];
        let attempt = format!(
            "{}/.orrery/work/auth-api/.orrery-attempts/{}/{}/spec.md",
            h.workspace.path().display(),
            state.run.id,
            spec.produced_by.step_run_id.as_ref().unwrap()
        );
        let written = spec.path.as_ref().unwrap();
        assert_eq!(written.replace('\\', "/"), attempt.replace('\\', "/"));

        // The prompt for the second build contained the failing test report; the third contained the
        // review.
        let prompts = h.prompts();
        let builds = prompts
            .iter()
            .filter(|text| text.contains("You are the **build agent**"));
        let [first, second, third] = &Vec::from_iter(builds)[..] else {
            panic!("three builds")
        };
        assert!(!first.contains("Previous test report"));
        assert!(second.contains("Previous test report (attempt 2)") && second.contains("1 failing test"));
        assert!(third.contains("Review feedback (round 1)") && third.contains("rate limiting"));
        // The design prompt embeds the intent artifact the plan step produced.
        let design = prompts
            .iter()
            .find(|text| text.contains("You are the **design agent**"));
        assert!(design.unwrap().contains("Generated by the scripted agent"));
        // Every prompt carries the machine-readable block of its deliverables.
        assert!(prompts.iter().all(|text| text.contains("<!-- orrery:deliverables")));

        // The event log tells the whole story.
        let events = h.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        let types = HashSet::<&str>::from_iter(events.iter().map(|event| event.event_type().as_str()));
        for expected in [
            "run.created",
            "run.started",
            "step.scheduled",
            "agent.session.opened",
            "agent.turn.started",
            "agent.update",
            "agent.turn.completed",
            "artifact.recorded",
            "decision.resolved",
            "vars.set",
            "run.completed",
        ] {
            assert!(types.contains(expected), "{expected}");
        }
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            OrreryEventPayload::DecisionResolved(decided) if decided.source == "gate:auto"
        )));
    });
}

#[test]
fn asks_again_for_a_missing_artifact_then_fails_the_run_without_repeating_a_prompted_attempt() {
    local(async {
        let h = Harness::new(json!({ "kinds": {
            "spec": [{
                "data": { "status": "ready", "risk": "low" },
                "body": "# Spec\n\nEnough words to satisfy the minimum body length requirement of the design step.",
            }],
            // The build never delivers implementation.md.
            "implementation": [{ "skip": true }],
        } }));
        let state = h.start_and_run(sdlc()).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(state.run.error.as_ref().unwrap().code, "ARTIFACT_MISSING");
        // completion.maxAttempts is 2, but the first attempt sent the agent prompts, so it may have
        // changed the workspace: it is not repeated automatically and waits for review (#357).
        let builds = state.steps.values().filter(|step| step.node_id == "build");
        let builds = Vec::from_iter(builds.map(|step| (step.attempt, step.dispatched)));
        assert_eq!(builds, [(1, true)]);
        let events = h.orchestrator.stores().events.read(&state.run.id).await.unwrap();
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            OrreryEventPayload::StepFailed(failed) if !failed.will_retry
        )));
        let prompts = h.prompts();
        let again = prompts
            .iter()
            .filter(|text| text.contains("deliverables are missing or invalid"));
        assert_eq!(again.count(), 2); // maxFollowUps: 2
    });
}

/// Rejects a high risk and approves anything else.
struct Careful;

impl HumanInputPort for Careful {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let answer = if query.question.contains("risk: high") {
            "reject"
        } else {
            "approve"
        };
        Ok(Promise::resolved(Ok(Some(answer.to_owned()))))
    }
}

#[test]
fn routes_high_risk_specs_to_the_human_gate_and_honours_a_rejection() {
    local(async {
        let playbook = json!({ "kinds": { "spec": [{
            "data": { "status": "ready", "risk": "high" },
            "body": "# Risky spec\n\nA sufficiently long body for the validation rules configured in the workflow.",
        }] } });
        let h = Harness::with(ScriptedAgent::new(playbook), |options| {
            options.human_input = Some(Rc::new(Careful));
        });
        let state = h.start_and_run(sdlc()).await;
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        assert_eq!(state.run.outcome, Some(RunOutcome::Failure));
        assert!(path(&state).ends_with(&["spec-gate", "rejected"]));
        let answers = state.human_inputs.values().map(|asked| asked.answer.clone().unwrap());
        assert_eq!(Vec::from_iter(answers), [json!("reject")]);
    });
}
