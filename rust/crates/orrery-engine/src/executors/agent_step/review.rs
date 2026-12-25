//! A code review step (#1176).

use std::rc::Rc;

use orrery_base::{ErrorCode, Result, caught, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, CodeReviewTarget, PromptOptions, TurnResult};
use orrery_core::util::hash::sha256;
use orrery_js::{json as js, string};
use orrery_model::{
    AgentSelector, AgentTurnCompleted, AgentTurnStarted, ArtifactSpec, CompletionPolicy, StepReview, StepWaiting,
};
use orrery_run::step::{RecordArtifact, StepContext, StepError, StepSession, StepSessionOptions};

use super::AgentTurnOutcome;
use super::recorder::UpdateRecorder;
use super::turn::{append_failed, check, turn_context};
use crate::executors::seams::StepSeams;
use crate::executors::usage_hold::hold_for_usage;

/// The agent session's review target for a step's `review` (#1176).
pub fn code_review_target(review: &StepReview) -> CodeReviewTarget {
    match review {
        StepReview::UncommittedChanges(_) => CodeReviewTarget::UncommittedChanges,
        StepReview::BaseBranch(review) => CodeReviewTarget::BaseBranch {
            branch: review.branch.clone(),
        },
        StepReview::Commit(review) => CodeReviewTarget::Commit {
            sha: review.sha.clone(),
            title: review.title.clone().filter(|title| !title.is_empty()),
        },
    }
}

/// Run a code review step (#1176): the agent's own review of `review`'s target, in a session of
/// the step's own that cannot write. No prompt is sent and nothing is asked again: the findings,
/// as the agent wrote them up, are recorded (redacted) as the step's artifact, and a review that
/// gave none fails the step.
pub async fn run_review_turn(
    ctx: &Rc<dyn StepContext>,
    agent: &AgentSelector,
    review: &StepReview,
    completion: &CompletionPolicy,
) -> Result<AgentTurnOutcome> {
    // A revision is delivered as part of a prompt, and a review sends none.
    let seams = StepSeams::of(&**ctx);
    if seams.revision_input.is_some() {
        let node_id = ctx.node_id();
        return Ok(unsupported(
            &**ctx,
            format!("step {node_id} is a code review step (review), which cannot take a revision"),
        ));
    }
    if let Some(turns) = &seams.turn_limit {
        turns.hold().await?;
    }
    // A review uses the agent's login as much as a prompt does: the workflow's usage hold applies
    // (#1179).
    if let Some(error) = hold_for_usage(&**ctx, agent).await? {
        return Ok(AgentTurnOutcome::refused(error));
    }
    ctx.emit(StepWaiting::new(ctx.step_id().to_owned(), "agent-turn".to_owned()).into())
        .await?;
    let options = StepSessionOptions {
        read_only: Some(true),
        ..StepSessionOptions::default()
    };
    let StepSession { session, release } = ctx.open_session(agent, options).await?;
    let recorder = UpdateRecorder::new(ctx.clone(), session.id(), session.agent_id());
    let updates = {
        let recorder = recorder.clone();
        session.on_update(Box::new(move |event| recorder.handle(event)))
    };
    // The session closes even after a bug, or its agent and its place would be kept for good.
    let outcome = caught(reviewed(ctx, agent, review, completion, &*session, &recorder)).await;
    drop(updates);
    release().await?;
    outcome
}

fn unsupported(ctx: &dyn StepContext, message: String) -> AgentTurnOutcome {
    let details = json!({ "nodeId": ctx.node_id() });
    AgentTurnOutcome::failed(StepError::new(ErrorCode::NotSupported, message, details))
}

async fn reviewed(
    ctx: &Rc<dyn StepContext>,
    agent: &AgentSelector,
    review: &StepReview,
    completion: &CompletionPolicy,
    session: &dyn AgentSession,
    recorder: &UpdateRecorder,
) -> Result<AgentTurnOutcome> {
    let node_id = ctx.node_id();
    let agent = ctx.agents().resolve(agent)?.agent;
    // A factory that opened a session at all opened it read-only; one that cannot review is
    // refused here.
    if !session.code_review() {
        let message = format!(
            "step {node_id} is a code review step (review), but agent {}'s session cannot run one; only the \
             codex-app-server driver can",
            agent.id
        );
        return Ok(unsupported(&**ctx, message));
    }
    check(ctx.signal())?;
    let target = code_review_target(review);
    let described = format!("code review: {}", js::stringify(&target));
    let started = AgentTurnStarted::new(
        ctx.step_id().to_owned(),
        session.id().to_owned(),
        sha256(&described),
        described.clone(),
        0,
    );
    if let Some(turns) = &StepSeams::of(&**ctx).turn_limit {
        turns.take().await?;
    }
    ctx.emit(started.into()).await?;
    let options = PromptOptions {
        signal: Some(ctx.signal().clone()),
        timeout_ms: Some(completion.timeout_ms.unwrap_or(agent.turn_timeout_ms)),
        review: Some(target),
        turn: Some(Rc::new(turn_context(&**ctx, 0, described))),
        ..PromptOptions::default()
    };
    let turn = session.prompt("".into(), options).await;
    recorder.flush().await;
    let TurnResult {
        stop_reason,
        duration_ms,
        final_answer,
        ..
    } = turn?;
    let completed = AgentTurnCompleted::new(
        ctx.step_id().to_owned(),
        session.id().to_owned(),
        stop_reason.as_str().to_owned(),
        duration_ms as f64,
    );
    let recorded = ctx.emit(completed.into()).await;
    recorder.flush().await;
    recorded?;
    if let Some(failure) = recorder.drain().await {
        return Ok(AgentTurnOutcome::failed(append_failed(&**ctx, session, &failure)));
    }
    check(ctx.signal())?;
    let findings = final_answer.filter(|findings| !string::trim(findings).is_empty());
    let Some(findings) = findings.filter(|_| stop_reason == StopReason::EndTurn) else {
        let stop_reason = stop_reason.as_str();
        return Ok(AgentTurnOutcome::failed(StepError::new(
            ErrorCode::ArtifactMissing,
            format!("step {node_id}: the code review ended ({stop_reason}) without its findings"),
            json!({ "nodeId": node_id, "stopReason": stop_reason }),
        )));
    };
    // Stored in the run's redacted form (#336), as every agent output is.
    let spec = ArtifactSpec {
        kind: review.kind().to_owned(),
        name: Some(review.name().unwrap_or(node_id).to_owned()),
        path: String::new(),
        media_type: Some("text/markdown".to_owned()),
        required: true,
        validate: None,
    };
    let extra = RecordArtifact {
        parents: Some(Vec::new()),
        agent_session_id: Some(session.id().to_owned()),
        agent_id: Some(session.agent_id().to_owned()),
        ..RecordArtifact::default()
    };
    let recorded = ctx.record_artifact(&spec, &findings, extra).await?;
    Ok(AgentTurnOutcome::Completed {
        artifacts: vec![recorded],
        stop_reason: stop_reason.as_str().to_owned(),
    })
}
