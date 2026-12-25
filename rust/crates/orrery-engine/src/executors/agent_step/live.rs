//! What reaches a running turn beside its prompt, and what the run's log says of it.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Result, Subscription};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, TurnResult};
use orrery_model::{
    AgentPeerDelivered, AgentPeerDeliveredMode, AgentSessionControlled, AgentSessionControlledControl,
    AgentSessionControlledGuidance,
};
use orrery_peers::checkpoint::{CheckpointClaim, prompt_may_have_reached};
use orrery_run::live_delivery::{EndLiveTurn, LiveAuditEntry, LiveDelivery, QueuedGuidance};
use orrery_run::live_sessions::{GUIDANCE_SENT_RECORD, GUIDANCE_UNCONFIRMED_RECORD};
use orrery_run::step::StepContext;
use orrery_sys::crypto::random_uuid;

/// At most this many message ids are named in one event.
const MAX_IDS: usize = 64;

fn count(items: usize) -> i64 {
    i64::try_from(items).unwrap_or(i64::MAX)
}

/// Live delivery opened for one turn.
pub(super) struct LiveTurn {
    updates: Option<Subscription>,
    end: Rc<RefCell<Option<EndLiveTurn>>>,
}

impl LiveTurn {
    /// The turn's end, which waits for a steer in flight.
    pub async fn end(self) {
        drop(self.updates);
        let end = self.end.take();
        if let Some(end) = end {
            end().await;
        }
    }
}

/// Opens live delivery (#1854) for the turn being sent, once the session reports it under way, so
/// a steer never races the prompt.
pub(super) fn open_live_turn(
    ctx: &Rc<dyn StepContext>,
    live: Option<&Rc<dyn LiveDelivery>>,
    session: &Rc<dyn AgentSession>,
) -> LiveTurn {
    let end: Rc<RefCell<Option<EndLiveTurn>>> = Rc::default();
    let updates = live.map(|live| {
        let turn_id = random_uuid();
        let steered = {
            let (ctx, session_id) = (ctx.clone(), session.id().to_owned());
            Rc::new(move |entry: &LiveAuditEntry| {
                let Some(participant_id) = entry.participant_id.clone().filter(|id| !id.is_empty()) else {
                    return;
                };
                let delivered = AgentPeerDelivered {
                    step_run_id: ctx.step_id().to_owned(),
                    session_id: session_id.clone(),
                    participant_id,
                    mode: AgentPeerDeliveredMode::Steer,
                    message_ids: entry.message_ids.iter().take(MAX_IDS).cloned().collect(),
                    redeliveries: count(entry.redeliveries.unwrap_or(0)),
                };
                let ctx = ctx.clone();
                orrery_base::spawn(async move { ctx.emit(delivered.into()).await });
            })
        };
        let (live, end) = (live.clone(), end.clone());
        let turning = session.clone();
        session.on_update(Box::new(move |_| {
            if end.borrow().is_none() {
                let ended = live.turn(turning.clone(), &turn_id, Some(steered.clone()));
                *end.borrow_mut() = Some(ended);
            }
        }))
    });
    LiveTurn { updates, end }
}

/// Sends a prompt that carries a person's guidance (#1888) and records, for each piece, only what
/// the send's own boundary shows (`agent.session.controlled` `guidance`, with its approver and
/// route, never the words):
///
/// - `sent` once the prompt's turn completed as its answer (any stop but `cancelled`): the session
///   took the prompt and answered it.
/// - `unconfirmed` when the turn was cancelled, or the send failed after the prompt may have reached
///   the session ([`prompt_may_have_reached`]): it may or may not have been read, and is never
///   re-sent.
/// - Put back (`requeue`) when Orrery says the prompt was never sent, so the step's let-go logs it
///   `dropped`.
///
/// Nothing is recorded before the send. A record that fails is skipped, not retried: a piece with no
/// outcome is read as unconfirmed by whoever follows it, never as sent.
pub(super) async fn send_guided(
    ctx: &dyn StepContext,
    live: Option<&Rc<dyn LiveDelivery>>,
    session_id: &str,
    items: Vec<QueuedGuidance>,
    send: impl Future<Output = Result<TurnResult>>,
) -> Result<TurnResult> {
    let sent = send.await;
    match &sent {
        Ok(turn) if turn.stop_reason == StopReason::Cancelled => {
            record_guidance(ctx, session_id, items, AgentSessionControlledGuidance::Unconfirmed).await;
        }
        Ok(_) => record_guidance(ctx, session_id, items, AgentSessionControlledGuidance::Sent).await,
        Err(error) if prompt_may_have_reached(error) => {
            record_guidance(ctx, session_id, items, AgentSessionControlledGuidance::Unconfirmed).await;
        }
        Err(_) => {
            if let Some(live) = live {
                live.requeue(items);
            }
        }
    }
    sent
}

async fn record_guidance(
    ctx: &dyn StepContext,
    session_id: &str,
    items: Vec<QueuedGuidance>,
    guidance: AgentSessionControlledGuidance,
) {
    let record = if guidance == AgentSessionControlledGuidance::Sent {
        GUIDANCE_SENT_RECORD
    } else {
        GUIDANCE_UNCONFIRMED_RECORD
    };
    for item in items {
        let controlled = AgentSessionControlled {
            guidance: Some(guidance),
            actor: item.actor,
            route: item.route,
            ..AgentSessionControlled::new(
                ctx.step_id().to_owned(),
                session_id.to_owned(),
                AgentSessionControlledControl::Steer,
                record.to_owned(),
            )
        };
        let _ = ctx.emit(controlled.into()).await;
    }
}

/// `agent.peer.delivered` (#376): what was handed to the step's agent, by id and count only.
pub(super) async fn record_peer_delivery(
    ctx: &dyn StepContext,
    session_id: &str,
    claim: &CheckpointClaim,
    mode: AgentPeerDeliveredMode,
) -> Result<()> {
    let ids = claim.messages.iter().take(MAX_IDS);
    let repeats = claim.messages.iter().filter(|message| message.redelivery);
    let delivered = AgentPeerDelivered {
        step_run_id: ctx.step_id().to_owned(),
        session_id: session_id.to_owned(),
        participant_id: claim.caller.participant_id.clone(),
        mode,
        message_ids: ids.map(|message| message.message_id.clone()).collect(),
        redeliveries: count(repeats.count()),
    };
    ctx.emit(delivered.into()).await?;
    Ok(())
}
