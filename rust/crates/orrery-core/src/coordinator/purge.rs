//! Purging a closed coordinator thread (incubating flag `coordinator`; ADR 0014), from
//! packages/core/src/coordinator/purge.ts: every event of its journal becomes a content-free
//! `thread.redacted` event at the same `seq`, `id` and `at`, so the journal stays gap-free and still
//! replays, to the closed thread with nothing in it (`purged_coordinator_thread`). Only the opening
//! keeps the thread's id and owner, so a purged id is never opened again. Every other event keeps
//! its id, sequence number, time and the type it was, and its writer becomes the daemon that purged
//! it: no person's principal or agent session is left. The shape and timing of the conversation (how
//! many events of each type, and when) do remain. The store rewrites the journal with this.
//!
//! A thread whose actions are not all settled is never purged (`coordinator_purge_blocker`): an
//! action that may still run, or that ran with no record of what it came to, keeps the journal that
//! will reconcile it. Settled is an allowlist, so a status this code does not know blocks until it is
//! added here on purpose. The action gate (#1885, #2129) records a started call as `approved` with a
//! `startedAt` (`action.started`) until its `action.executed` lands, so a started call blocks. An
//! action `executed` with outcome `unknown` is terminal for retries (it is never made again) but is
//! not reconciled: the journal holds the only evidence of it (tool, effect, args digest, receipt,
//! approver, times) that an operator reconciles it from, so its thread is kept too
//! (`action-unreconciled`). Nothing records a reconciliation yet, so such a thread stays until an
//! event that does is added and this check learns it; keeping it is the fail-closed side.

use orrery_base::{ErrorCode, JsonObject, OrreryError, Result};
use orrery_model::coordinator::*;
use orrery_model::*;

use super::reduce::{CoordinatorThreadState, reduce_coordinator_thread};

/// Whether nothing more is written for an action of this status: refused (`denied`), timed out
/// before running (`expired`, including an approval that lapsed), withdrawn by a close, or
/// `executed` with its outcome recorded (a `failed` call refused before dispatch, `attempted:
/// false`, included). Every other status blocks a purge, `approved` among them, so an approved call
/// that started (`action.started`) and has no `action.executed` yet blocks; so does an `executed`
/// action whose outcome is `unknown`, which is settled for retries but not reconciled. An approval
/// that lapsed at `executeBy` is `expired` (with `lapsedAt`): settled.
///
/// A started call must never be added here: it is settled only by its `executed` record (outcome
/// `unknown` included).
pub fn coordinator_action_status_settled(status: CoordinatorActionStatus) -> bool {
    use CoordinatorActionStatus::{Approved, Denied, Executed, Expired, Proposed, Withdrawn};
    match status {
        Denied | Expired | Withdrawn | Executed => true,
        Proposed | Approved => false,
    }
}

/// Executed outcomes that keep a thread: the call was made and what it did is not known. The journal
/// is the evidence an operator reconciles it from, so a purge waits for a reconciliation (none is
/// recorded yet, so it waits indefinitely).
pub fn coordinator_action_outcome_unreconciled(outcome: CoordinatorActionOutcome) -> bool {
    match outcome {
        CoordinatorActionOutcome::Unknown => true,
        CoordinatorActionOutcome::Ok | CoordinatorActionOutcome::Failed => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoordinatorPurgeBlockerReason {
    Open,
    TurnRunning,
    ActionUnsettled,
    ActionUnreconciled,
}

impl CoordinatorPurgeBlockerReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::TurnRunning => "turn-running",
            Self::ActionUnsettled => "action-unsettled",
            Self::ActionUnreconciled => "action-unreconciled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinatorPurgeBlocker {
    pub reason: CoordinatorPurgeBlockerReason,
    pub action_id: Option<String>,
}

/// Why `thread` may not be purged now, or `None` when it may: it is open, a turn still runs, an
/// action is not settled (an executed action needs its outcome), or an action executed with an
/// `unknown` outcome that has not been reconciled.
pub fn coordinator_purge_blocker(thread: &CoordinatorThread) -> Option<CoordinatorPurgeBlocker> {
    use CoordinatorPurgeBlockerReason as Reason;
    let blocked = |reason, action_id: Option<&String>| {
        Some(CoordinatorPurgeBlocker {
            reason,
            action_id: action_id.cloned(),
        })
    };
    if thread.status != CoordinatorThreadStatus::Closed {
        return blocked(Reason::Open, None);
    }
    if thread.running_turn.is_some() {
        return blocked(Reason::TurnRunning, None);
    }
    for action in thread.actions.values() {
        let executed = action.status == CoordinatorActionStatus::Executed;
        let settled = coordinator_action_status_settled(action.status) && (!executed || action.outcome.is_some());
        if !settled {
            return blocked(Reason::ActionUnsettled, Some(&action.id));
        }
        if executed && action.outcome.is_some_and(coordinator_action_outcome_unreconciled) {
            return blocked(Reason::ActionUnreconciled, Some(&action.id));
        }
    }
    None
}

/// `events` with every event redacted, or `None` when the journal was already purged. Refuses with
/// `COORDINATOR_INVALID` a journal whose thread is not closed, or that still holds an action that is
/// not settled (`coordinator_purge_blocker`).
pub fn purge_coordinator_events(events: &[CoordinatorEvent], purged_at: &str) -> Result<Option<Vec<CoordinatorEvent>>> {
    let invalid = |message: &str| OrreryError::new(ErrorCode::CoordinatorInvalid, message);
    let Some(thread) = reduce_coordinator_thread(events, CoordinatorThreadState::default())?.thread else {
        return Err(invalid("no thread to purge"));
    };
    if thread.purged_at.is_some() {
        return Ok(None);
    }
    let mut details = JsonObject::new();
    details.insert("threadId".to_owned(), thread.id.clone().into());
    if thread.status != CoordinatorThreadStatus::Closed {
        return Err(
            invalid(&format!("thread {} is open; close it before purging it", thread.id)).with_details(details),
        );
    }
    if let Some(blocked) = coordinator_purge_blocker(&thread) {
        details.insert("reason".to_owned(), blocked.reason.as_str().into());
        if let Some(action_id) = &blocked.action_id {
            details.insert("actionId".to_owned(), action_id.clone().into());
        }
        let message = match (&blocked.action_id, blocked.reason) {
            (Some(action), CoordinatorPurgeBlockerReason::ActionUnreconciled) => format!(
                "thread {} holds action {action}, which ran with an unknown outcome; it is kept until that is reconciled",
                thread.id
            ),
            (Some(action), _) => format!(
                "thread {} holds action {action}, which is not settled; it is kept until it is",
                thread.id
            ),
            (None, reason) => format!("thread {} cannot be purged yet ({})", thread.id, reason.as_str()),
        };
        return Err(invalid(&message).with_details(details));
    }
    let redacted = events.iter().map(|event| {
        let (origin, payload) = match &event.payload {
            CoordinatorEventPayload::ThreadOpened(p) => (
                event.origin.clone(),
                CoordinatorEventThreadRedacted::ThreadOpened(CoordinatorEventThreadRedactedThreadOpened {
                    thread_id: p.thread_id.clone(),
                    owner: p.owner.clone(),
                    purged_at: purged_at.to_owned(),
                }),
            ),
            CoordinatorEventPayload::ThreadRedacted(_) => return Ok(event.clone()),
            // Who wrote it is not needed to replay it, and may name someone other than the owner.
            payload => {
                let kind = payload.event_type();
                let was = CoordinatorEventThreadRedactedOtherWas::parse(kind.as_str())
                    .ok_or_else(|| invalid(&format!("{kind} is no event a purge redacts")))?;
                (
                    CoordinatorOrigin::Daemon(CoordinatorOriginDaemon {}),
                    CoordinatorEventThreadRedacted::Other(CoordinatorEventThreadRedactedOther {
                        was,
                        purged_at: purged_at.to_owned(),
                    }),
                )
            }
        };
        Ok(CoordinatorEvent {
            id: event.id.clone(),
            seq: event.seq,
            at: event.at.clone(),
            origin,
            payload: CoordinatorEventPayload::ThreadRedacted(payload),
        })
    });
    redacted.collect::<Result<_>>().map(Some)
}
