//! A checkpoint attempt of a failed run, driven through the shipped ai-sdlc workflow and the scripted
//! agent (#357 phase 2). From packages/engine/test/checkpoint-attempt.e2e.test.ts, whose other case is in
//! orrery-admission's tests.

use orrery_admission::checkpoint_attempts::{CheckpointAttempt, checkpoint_attempts};
use orrery_base::{ErrorCode, json};
use orrery_model::{EffectReviewDecision, RunCheckpoint, RunOutcome, RunState, RunStatus, StepRun};
use orrery_run::orchestrator::{CheckpointAttemptOptions, Orchestrator as _, OrchestratorControl as _, ReviewOptions};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::Harness;
use crate::sdlc::{path, sdlc};
use crate::support::step;

/// A run whose build never delivers: three prompts, which are one and two that ask again. The build of
/// the checkpoint attempt does.
async fn failed_build() -> (Harness, RunState) {
    let h = Harness::new(json!({ "kinds": {
        "spec": [{
            "data": { "status": "ready", "risk": "low" },
            "body": "# Spec\n\nEnough words to satisfy the minimum body length requirement of the design step.",
        }],
        "implementation": [
            { "skip": true },
            { "skip": true },
            { "skip": true },
            { "data": { "status": "done", "branch": "b" } },
        ],
        "test-report": [{ "data": { "status": "done", "passed": true, "failures": 0 }, "body": "all green" }],
        "review": [{ "data": { "status": "done", "verdict": "approve" }, "body": "LGTM" }],
    } }));
    let state = h.start_and_run(sdlc()).await;
    assert_eq!(state.run.status, RunStatus::Failed);
    (h, state)
}

fn spec(state: &RunState) -> &str {
    let spec = state.artifacts.values().find(|artifact| artifact.kind == "spec");
    &spec.expect("a spec").id
}

#[test]
fn refuses_until_the_failed_step_is_reviewed_then_reuses_everything_up_to_the_checkpoint() {
    local(async {
        let (h, source) = failed_build().await;
        let (o, source_id) = (&h.orchestrator, source.run.id.as_str());
        let of = |checkpoint: Option<&str>| CheckpointAttemptOptions {
            run_id: source_id.to_owned(),
            checkpoint: checkpoint.map(str::to_owned),
            ..CheckpointAttemptOptions::default()
        };
        let attempts = async || checkpoint_attempts(&*o.stores().execution, source_id).await.unwrap();
        let events = async |run_id: &str| o.stores().events.read(run_id).await.unwrap().len();
        let build = step(&source, "build");
        assert_eq!(build.dispatched, Some(true));

        // The build may have changed the workspace: no checkpoint may run it again unreviewed.
        let refused = o.start_checkpoint_attempt(of(None)).await.unwrap_err();
        assert_eq!(refused.code(), ErrorCode::RecoveryBlocked);
        assert_eq!(refused.details().unwrap()["blockers"], json!(["effect-unreviewed"]));
        assert_eq!(attempts().await, []);

        let run_again = EffectReviewDecision::RunAgain;
        let reviewed = o.review_effect(source_id, &build.id, run_again, ReviewOptions::default());
        reviewed.await.unwrap();
        let source_log = events(source_id).await;
        let prompts_before = h.prompts().len();

        let attempt_id = o.start_checkpoint_attempt(of(None)).await.unwrap();
        let bump = step(&source, "bump-build");
        let first = CheckpointAttempt {
            run_id: attempt_id.clone(),
            checkpoint_step_run_id: bump.id.clone(),
        };
        assert_eq!(attempts().await, [first]);
        // Another attempt while this one has not finished would share its workspace.
        let refused = o.start_checkpoint_attempt(of(None)).await.unwrap_err();
        assert_eq!(refused.code(), ErrorCode::RunState);

        let attempt = o.run(&attempt_id).await.unwrap();
        assert_eq!(attempt.run.status, RunStatus::Completed, "{:?}", attempt.run.error);
        assert_eq!(attempt.run.outcome, Some(RunOutcome::Success));
        let checkpoint = RunCheckpoint {
            run_id: source_id.to_owned(),
            step_run_id: bump.id.clone(),
        };
        assert_eq!(attempt.run.checkpoint, Some(checkpoint));
        assert_eq!(attempt.run.workspace, source.run.workspace);

        let steps = attempt.step_order.iter().map(|id| &attempt.steps[id]);
        let (reused, fresh): (Vec<_>, Vec<_>) = steps.partition(|step| step.reused_from.is_some());
        let nodes = |steps: &[&StepRun]| Vec::from_iter(steps.iter().map(|step| step.node_id.clone()));
        let up_to_the_checkpoint = ["start", "plan", "design", "spec-gate", "await-deps", "bump-build"];
        assert_eq!(nodes(&reused), up_to_the_checkpoint);
        for step in reused {
            let from = step.reused_from.as_ref().unwrap();
            assert_eq!(from.run_id, source_id);
            assert_eq!(step.started_at, None);
            assert_eq!(source.steps[&from.step_run_id].node_id, step.node_id);
        }
        let after_it = [
            "build",
            "test",
            "tests-passed",
            "bump-review",
            "review",
            "review-verdict",
            "deploy",
            "delivery-status",
            "done",
        ];
        assert_eq!(nodes(&fresh), after_it);
        // The vars go on from the checkpoint, not from the launch.
        assert_includes(&attempt.run.vars, json!({ "buildAttempt": 1, "reviewRound": 1 }));
        // The spec was reused as recorded: the same artifact, and no new prompt for plan or design.
        assert_eq!(spec(&attempt), spec(&source));
        let prompts = &h.prompts()[prompts_before..];
        let to = |agent: &str| prompts.iter().filter(|text| text.contains(agent)).count();
        assert_eq!(to("You are the **design agent**"), 0);
        assert_eq!(to("You are the **build agent**"), 1);

        // The source is history: nothing was appended to it.
        assert_eq!(events(source_id).await, source_log);
        // Once the attempt has finished, another may start.
        let second = o.start_checkpoint_attempt(of(Some("design"))).await.unwrap();
        let started = attempts().await.into_iter().map(|attempt| attempt.run_id);
        assert_eq!(Vec::from_iter(started), [attempt_id, second.clone()]);
        let state = o.get_state(&second).await.unwrap();
        assert_eq!(path(&state), ["start", "plan", "design"]);
    });
}
