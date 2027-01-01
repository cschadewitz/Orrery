//! #357 acceptance, from packages/daemon/test/recovery-safe-failures-357.test.ts: recovery fails safely.
//! A checkpoint attempt (`runs.recover`) or a Resume (`runs.resume`) that cannot be carried out is
//! refused before anything is written, claimed or run, with an error that says why and what to do
//! instead: another principal's run, a stale checkpoint, a missing artifact, a workflow or configuration
//! version the run can no longer continue on, and a permission revoked since the run started.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::credentials::Issued;
use orrery_auth::errors::auth_forbidden;
use orrery_base::{Json, OrreryError, json};
use orrery_js::json::from_value;
use orrery_model::{OrreryEventPayload, RecoveryBlocker, RecoveryKind, RunStatus, StepStatus};
use orrery_protocol::{ProtocolError, RunsRecoveryResult};
use orrery_run::orchestrator::{AnswerInput, Orchestrator, OrchestratorControl};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::parked::Parked;
use crate::support::recovery::{Fixture, accepted, fixture, step};
use crate::support::{code, refusal};

/// A failed run whose uncertain step was reviewed, so a checkpoint attempt is otherwise allowed.
async fn recoverable(principal: &str) -> Fixture {
    let f = fixture(principal).await;
    let step = &step(&f.source, "b").id;
    let decision = orrery_model::EffectReviewDecision::RunAgain;
    let reviewed = f.runs.review_effect(f.run_id(), step, decision, Default::default());
    reviewed.await.unwrap();
    f
}

/// The refusal, after which nothing was written, claimed or run for the source, and no attempt exists.
async fn refused_recover(f: &Fixture, checkpoint: Option<&str>) -> ProtocolError {
    let seq = f.last_seq(f.run_id()).await;
    let refused = refusal(f.recover(f.run_id(), "k1", checkpoint).await);
    assert_eq!(f.last_seq(f.run_id()).await, seq);
    assert_eq!(f.attempts().await, 0);
    assert_eq!(*f.executed.borrow(), Vec::<String>::new());
    refused
}

/// The refused key left no claim behind: the same key starts the attempt once the cause is gone.
async fn key_still_free(f: &Fixture) {
    accepted(f.recover(f.run_id(), "k1", None).await.unwrap());
}

/// `RECOVERY_BLOCKED`, with this blocker among those of the details and its sentence in the message.
#[track_caller]
fn blocked(error: &ProtocolError, blocker: RecoveryBlocker) {
    assert_eq!(error.code, "RECOVERY_BLOCKED");
    let details = error.details.as_ref().unwrap();
    let blockers = details["blockers"].as_array().unwrap();
    assert!(blockers.contains(&json!(blocker)), "{blockers:?}");
    assert!(error.message.contains(blocker.text()), "{}", error.message);
}

#[test]
fn refuses_another_principals_run_naming_the_reason_and_what_to_do() {
    local(async {
        let f = recoverable("mallory").await;
        let error = refused_recover(&f, None).await;
        blocked(&error, RecoveryBlocker::CrossPrincipal);
        assert_includes(&error.details, json!({ "blockers": ["cross-principal"] }));
    });
}

#[test]
fn refuses_a_stale_or_unknown_checkpoint_and_a_checkpoint_that_is_not_a_completed_step() {
    local(async {
        let f = recoverable("owner").await;
        let failed = step(&f.source, "b").id.clone();
        for checkpoint in ["step_gone", &failed] {
            let error = refused_recover(&f, Some(checkpoint)).await;
            assert_eq!(error.code, "CONFIG_INVALID");
            let message = format!("no completed step '{checkpoint}' to recover from");
            assert!(error.message.contains(&message), "{}", error.message);
        }
        // The newest checkpoint still starts with the same key.
        key_still_free(&f).await;
    });
}

#[test]
fn refuses_a_checkpoint_whose_artifact_is_gone_and_points_to_an_earlier_one() {
    local(async {
        // Named explicitly: left to choose, recovery picks the latest checkpoint that is not blocked.
        let f = recoverable("owner").await;
        let a = step(&f.source, "a").id.clone();
        f.stores.artifacts.get.always(async |_, _| Ok(None));
        f.stores
            .artifacts
            .bytes
            .always(async |_, _| Err(OrreryError::plain("gone")));
        // `a` produced no artifact in this workflow: pretend it recorded one that is now missing.
        let state = f.runs.get_state(f.run_id()).await.unwrap();
        let (source, produced) = (f.run_id().to_owned(), a.clone());
        f.stores.events.read.always(move |run_id, read| {
            let (mine, produced) = (run_id == source, produced.clone());
            async move {
                let mut events = read.await?;
                for event in events.iter_mut().filter(|_| mine) {
                    if let OrreryEventPayload::StepCompleted(completed) = &mut event.payload
                        && completed.step_run_id == produced
                    {
                        completed.result.artifact_ids = vec!["art_gone".to_owned()];
                    }
                }
                Ok(events)
            }
        });
        assert_eq!(state.steps[&a].status, StepStatus::Completed);
        let error = refused_recover(&f, Some(&a)).await;
        blocked(&error, RecoveryBlocker::MissingArtifact);
    });
}

#[test]
fn refuses_when_the_configuration_generation_or_the_workflow_version_the_run_used_cannot_be_continued() {
    local(async {
        let f = recoverable("owner").await;
        let provenance = f.source.run.provenance.as_ref().unwrap();
        let generation = provenance.config_generation.clone();
        f.stores.execution.get_generation.always(move |id, get| {
            let gone = id == generation;
            async move { if gone { Ok(None) } else { get.await } }
        });
        let error = refused_recover(&f, None).await;
        blocked(&error, RecoveryBlocker::GenerationMissing);
        f.stores.execution.get_generation.restore();

        f.stores.workflows.get.always(async |_, get| {
            let mut definition = get.await?;
            if let Some(definition) = &mut definition {
                definition.name.push_str(" (edited in place)");
            }
            Ok(definition)
        });
        let error = refused_recover(&f, None).await;
        blocked(&error, RecoveryBlocker::WorkflowRevisionMismatch);
        f.stores.workflows.get.restore();

        key_still_free(&f).await;
    });
}

#[test]
fn refuses_when_permission_to_run_the_workflow_was_revoked_since_the_run_started() {
    local(async {
        let f = recoverable("owner").await;
        let granted = Rc::new(Cell::new(false));
        let now = granted.clone();
        f.caller.authorize_workflow.always(move |workflow, _| {
            let allowed = now.get() || workflow != "flow";
            async move { if allowed { Ok(()) } else { Err(auth_forbidden()) } }
        });
        let error = refused_recover(&f, None).await;
        assert_eq!(error.code, "AUTH_FORBIDDEN");
        granted.set(true);
        key_still_free(&f).await;
    });
}

#[test]
fn refuses_resume_and_effect_review_of_a_parked_run_to_another_principal_a_read_only_credential_and_a_revoked_one() {
    local(async {
        let h = Parked::new().await;
        let run_id = &h.run_id;
        let events = &h.stores.stores.events;
        let seq = events.last_seq(run_id).await.unwrap();
        let attempt = async |caller: &Issued| {
            let resumed = h.rpc(caller, "runs.resume", json!({ "runId": run_id })).await;
            let review = json!({ "runId": run_id, "stepRunId": "any", "decision": "abandon" });
            let reviewed = h.rpc(caller, "runs.reviewEffect", review).await;
            [code(resumed), code(reviewed)]
        };
        // bob's credential is scoped to the runs bob owns: alice's run does not exist for them.
        assert_eq!(attempt(&h.bob).await, ["RUN_NOT_FOUND"; 2]);
        // alice's read-only credential may read their run but not drive it.
        assert_eq!(attempt(&h.runs_only).await, ["AUTH_FORBIDDEN"; 2]);
        // alice's own client credential, revoked since they started the run.
        h.people.revoke(&h.alice).await;
        assert_eq!(attempt(&h.alice).await, ["AUTH_INVALID"; 2]);
        assert_eq!(events.last_seq(run_id).await.unwrap(), seq);
        let state = h.runs.get_state(run_id).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Paused);
    });
}

fn assessed(result: Json) -> RunsRecoveryResult {
    from_value(result).unwrap()
}

#[test]
fn refuses_resume_of_a_parked_run_whose_workflow_version_can_no_longer_be_read_saying_what_to_do() {
    local(async {
        let h = Parked::new().await;
        let run = json!({ "runId": h.run_id });
        let answer = AnswerInput {
            request_id: h.gate.clone(),
            answer: "ship".to_owned(),
            run_id: Some(h.run_id.clone()),
            ..AnswerInput::default()
        };
        h.runs.answer(answer).await.unwrap();
        let events = &h.stores.stores.events;
        let seq = events.last_seq(&h.run_id).await.unwrap();
        assessed(h.rpc(&h.alice, "runs.recovery", run.clone()).await.unwrap());
        h.stores.workflows.get.always(async |_, _| Ok(None));
        let assessment = assessed(h.rpc(&h.alice, "runs.recovery", run.clone()).await.unwrap()).assessment;
        let mut options = assessment.options.into_iter();
        let resume = options.find(|option| option.kind == RecoveryKind::Resume).unwrap();
        let error = refusal(h.rpc(&h.alice, "runs.resume", run).await);
        assert_eq!(events.last_seq(&h.run_id).await.unwrap(), seq);
        h.stores.workflows.get.restore();
        assert_eq!(resume.blockers, [RecoveryBlocker::WorkflowMissing]);
        assert_includes(
            &error,
            json!({ "code": "WORKFLOW_VERSION_NOT_FOUND", "details": { "blockers": ["workflow-missing"] } }),
        );
        let sentence = RecoveryBlocker::WorkflowMissing.text();
        assert!(error.message.contains(sentence), "{}", error.message);
    });
}
