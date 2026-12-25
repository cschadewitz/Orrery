//! A workflow's usage hold (#1179), from packages/engine/src/executors/usage-hold.ts: before an
//! agent step starts, while a usage window of its agent's login has less left than the workflow's
//! `usageLimits.holdBelowPercentLeft`, the step is held and the person asked. It starts on their
//! say ("start"); any other answer stops it.
//!
//! The limits are the last ones the agent's sessions reported (`AgentHealth.usageLimits`); an
//! agent that reports none is never held. A window whose reset time has passed holds nothing.
//! A run that parks on the question (pause mode) asks once: the resumed attempt takes the answer
//! the held attempt recorded, as a gate does, before it looks at the usage again: a recorded stop
//! holds even when the window has since reset. An answer serves only the attempt right after the
//! one that asked, for the same agent and threshold, so it is used at most once.

use orrery_base::{ErrorCode, Json, Result, json};
use orrery_contracts::agents::{AgentUsageWindow, usage_windows_below};
use orrery_js::number;
use orrery_model::{AgentSelector, GateOption, RunState, StepRun, StepStatus};
use orrery_run::human_input::{AskHumanInput, HumanInputKind, ask_human_input};
use orrery_run::step::{StepContext, StepError};

/// The option that starts a held step; the other one stops it.
pub const USAGE_HOLD_START: &str = "start";
pub const USAGE_HOLD_STOP: &str = "stop";

fn options() -> Vec<GateOption> {
    let start = GateOption::new(USAGE_HOLD_START.to_owned(), "Start the step now".to_owned());
    let stop = GateOption {
        destructive: Some(true),
        ..GateOption::new(USAGE_HOLD_STOP.to_owned(), "Stop the step".to_owned())
    };
    vec![start, stop]
}

/// What a person reads: the lowest window, how much is left, when it resets, and the threshold.
/// `low` has at least one window.
pub fn usage_hold_question(agent_id: &str, low: &[AgentUsageWindow], percent_left: f64) -> String {
    let window = &low[0];
    let left = number::to_string(number::round(100.0 - window.used_percent).max(0.0));
    let more = match low.len() {
        1 => String::new(),
        2 => " (and 1 more window)".to_owned(),
        windows => format!(" (and {} more windows)", windows - 1),
    };
    let resets_at = window.resets_at.as_deref().filter(|at| !at.is_empty());
    let resets = resets_at.map_or_else(String::new, |at| format!(", resetting at {at}"));
    format!(
        "Agent {agent_id}'s {} has {left}% left{resets}{more}. This workflow holds a step while a window has less \
         than {}% left. Start the step now?",
        window.name,
        number::to_string(percent_left),
    )
}

/// Hold the step on its agent's usage, when the workflow asks for it. `None` when the step may go
/// ahead, or why it was stopped.
pub async fn hold_for_usage(ctx: &dyn StepContext, selector: &AgentSelector) -> Result<Option<StepError>> {
    let Some(limits) = &ctx.definition().usage_limits else {
        return Ok(None);
    };
    let percent_left = limits.hold_below_percent_left;
    let agent = ctx.agents().resolve(selector)?.agent;
    // A person's answer to this hold, recorded by the attempt that parked on it, decides first.
    let mut answer = held_attempt_answer(&ctx.run().state.borrow(), &ctx.step(), &agent.id, percent_left);
    if answer.is_none() {
        let reported = ctx.agents().health.get(&agent.id).usage_limits;
        let low = usage_windows_below(reported.as_ref(), percent_left, ctx.clock().now());
        if low.is_empty() {
            return Ok(None);
        }
        let run = ctx.run().clone();
        let question = usage_hold_question(&agent.id, &low, percent_left);
        let mut ask = AskHumanInput::new(
            ctx.human_input().clone(),
            move |event| {
                let run = run.clone();
                Box::pin(async move { run.emit(event).await })
            },
            ctx.clock().clone(),
            (&ctx.run().id, ctx.step_id()),
            HumanInputKind::Decision,
            question,
        );
        ask.options = options();
        let hold = json!({
            "agentId": agent.id,
            "holdBelowPercentLeft": orrery_js::json::number(percent_left),
            "windows": low,
        });
        ask.context.insert("usageHold".to_owned(), hold);
        answer = ask_human_input(ask).await?;
    }
    if answer.as_deref() == Some(USAGE_HOLD_START) {
        return Ok(None);
    }
    let node_id = ctx.node_id();
    let answer = answer.as_deref().unwrap_or("undefined");
    let details = json!({ "nodeId": node_id, "agentId": agent.id, "reason": "usage-hold" });
    Ok(Some(StepError::new(
        ErrorCode::Cancelled,
        format!(
            "step {node_id} was held on agent {}'s usage limits and not started (answer: {answer})",
            agent.id
        ),
        details,
    )))
}

/// The answer to the usage hold of the previous attempt of `step`'s node, when that attempt was
/// cancelled on it (a resumed pause) and the hold was for the same agent and threshold. Steps of
/// other nodes may sit between the two attempts (parallel branches). Only a usage hold's own
/// question counts: a permission answer of that attempt is not an answer to this.
pub fn held_attempt_answer(state: &RunState, step: &StepRun, agent_id: &str, percent_left: f64) -> Option<String> {
    let at = state.step_order.iter().position(|id| *id == step.id)?;
    let mut earlier = state.step_order[..at].iter().rev();
    let previous = earlier.find_map(|id| state.steps.get(id).filter(|earlier| earlier.node_id == step.node_id))?;
    if previous.attempt != step.attempt - 1 || previous.status != StepStatus::Cancelled {
        return None;
    }
    let mut asked = state.human_inputs.values();
    let answered = asked.find(|request| {
        let hold = request.context.get("usageHold");
        let field = |name: &str| hold.and_then(|hold| hold.get(name));
        request.step_run_id == previous.id
            && request.answer.is_some()
            && field("agentId").and_then(Json::as_str) == Some(agent_id)
            && field("holdBelowPercentLeft").and_then(Json::as_f64) == Some(percent_left)
    });
    answered?.answer.clone()
}
