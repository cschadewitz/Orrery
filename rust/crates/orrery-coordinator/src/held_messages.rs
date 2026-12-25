//! How a `message_agent` that waited for the step's next prompt came out (#1888; incubating flag
//! `coordinator`, ADR 0014).
//!
//! A step whose route has no native steer (ACP) takes a person's words only at its next prompt, and
//! a step may end before it sends one. The engine says which, in the run's log, for each message
//! with the approver it carries (`agent.session.controlled` with `guidance`): `held` on the steer,
//! then `sent` (the next prompt took it) or `dropped` (the step let go of its session first). The
//! coordinator's journal marks the action `held` when it was answered `next-prompt`; at the start
//! of a later turn the service reads the run's log here and tells the agent how it came out, once
//! (`action.delivery`).
//!
//! Fail closed, no guessing. A message is `sent` only on its own `sent` record, which the engine
//! writes once the prompt that carried it was answered. Its `dropped` record (no prompt sent it) is
//! `dropped`. Everything ambiguous is `unconfirmed`, never sent and never dropped: its `unconfirmed`
//! record (the prompt was interrupted after it may have reached the agent), the step or run moving
//! on past it with no outcome record (a record that failed, or a daemon that stopped), a steer the
//! agent's route held itself (no `guidance` on its record), a run on a linked daemon, or a log too
//! long to read here. Anything else is still waiting and is told nothing yet.
//!
//! The outcome is not the telling: the service journals it (`action.delivery`) and records it told
//! (`action.notified`) only once the prompt that carried the notice was answered.
//!
//! From packages/daemon/src/coordinator/held-messages.ts.

use orrery_base::{Json, Result};
use orrery_model::{
    ActorVia, AgentSessionControlledControl, AgentSessionControlledGuidance as Guidance,
    CoordinatorEventActionDeliveryOutcome, OrreryEvent, OrreryEventPayload as Payload,
};

use crate::value::path;
use crate::watches::{CoordinatorWatchSource, WATCH_REPLAY_PAGE};

pub type HeldMessageOutcome = CoordinatorEventActionDeliveryOutcome;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldMessageResolution {
    pub outcome: HeldMessageOutcome,
    /// The run-log event it was read from; absent for `unconfirmed` with no record.
    pub event_seq: Option<i64>,
}

/// The most pages of a run's log one read takes; a longer log is `unconfirmed`, never guessed.
pub const HELD_MESSAGE_PAGES_MAX: usize = 200;

/// Whether a step's held words can no longer reach a prompt of that visit after `event`: the run or
/// the step ended, or a new visit or attempt began. Not `step.waiting`, which a running step writes for
/// a turn or a person's answer while it still holds its session.
fn moved_on(event: &OrreryEvent, step_run_id: &str) -> bool {
    let step = match &event.payload {
        Payload::RunCompleted(_) | Payload::RunFailed(_) | Payload::RunCancelled(_) | Payload::RunPaused(_) => {
            return true;
        }
        Payload::StepStarted(p) => &p.step_run_id,
        Payload::StepCompleted(p) => &p.step_run_id,
        Payload::StepFailed(p) => &p.step_run_id,
        Payload::StepCancelled(p) => &p.step_run_id,
        Payload::StepSkipped(p) => &p.step_run_id,
        _ => return false,
    };
    step == step_run_id
}

/// The `guidance` of the event, when it is the steer of `action_id`: `Some(None)` for a steer that
/// records none.
fn of_action(event: &OrreryEvent, step_run_id: &str, action_id: &str) -> Option<Option<Guidance>> {
    let Payload::AgentSessionControlled(steer) = &event.payload else {
        return None;
    };
    let via = steer.actor.as_ref()?.via.as_ref()?;
    let mine = steer.step_run_id == step_run_id
        && steer.control == AgentSessionControlledControl::Steer
        && matches!(via, ActorVia::CoordinatorVia(via) if via.action == action_id);
    mine.then_some(steer.guidance)
}

/// How the message of action `action_id` to step `step_run_id` came out, from the run's log in order;
/// `None` while it still waits (or its steer is not in the log yet).
pub fn resolve_held_message(
    events: &[OrreryEvent],
    step_run_id: &str,
    action_id: &str,
) -> Option<HeldMessageResolution> {
    let mut held = false;
    for event in events {
        let mine = of_action(event, step_run_id, action_id);
        let resolved = |outcome| {
            Some(HeldMessageResolution {
                outcome,
                event_seq: Some(event.seq),
            })
        };
        if !held {
            match mine {
                None => {}
                Some(Some(Guidance::Held)) => held = true,
                // The route held the words itself: nothing in the log will say how they came out.
                Some(_) => return resolved(HeldMessageOutcome::Unconfirmed),
            }
            continue;
        }
        match mine.flatten() {
            Some(Guidance::Sent) => return resolved(HeldMessageOutcome::Sent),
            Some(Guidance::Dropped) => return resolved(HeldMessageOutcome::Dropped),
            Some(Guidance::Unconfirmed) => return resolved(HeldMessageOutcome::Unconfirmed),
            Some(Guidance::Held) | None => {}
        }
        // Moved on with no outcome record: ambiguous, so unconfirmed.
        if moved_on(event, step_run_id) {
            return resolved(HeldMessageOutcome::Unconfirmed);
        }
    }
    None
}

/// Reads `run_id`'s log in pages and resolves the message; `unconfirmed` past `HELD_MESSAGE_PAGES_MAX`.
pub async fn read_held_message(
    source: &dyn CoordinatorWatchSource,
    run_id: &str,
    step_run_id: &str,
    action_id: &str,
) -> Result<Option<HeldMessageResolution>> {
    let mut events: Vec<OrreryEvent> = Vec::new();
    let mut after = None;
    for _ in 0..HELD_MESSAGE_PAGES_MAX {
        let read = source.events_range(run_id, after, Some(WATCH_REPLAY_PAGE)).await?;
        let last = read.last().map(|event| event.seq);
        let whole = read.len() < WATCH_REPLAY_PAGE;
        events.extend(read);
        if whole {
            return Ok(resolve_held_message(&events, step_run_id, action_id));
        }
        after = last;
    }
    Ok(Some(HeldMessageResolution {
        outcome: HeldMessageOutcome::Unconfirmed,
        event_seq: None,
    }))
}

/// Whether a `message_agent` answer says the words wait for the step's next prompt.
pub fn held_for_next_prompt(tool: &str, result: Option<&Json>) -> bool {
    tool == "message_agent"
        && result
            .and_then(|result| path(result, &["delivery", "outcome"]))
            .is_some_and(|outcome| outcome == "next-prompt")
}
