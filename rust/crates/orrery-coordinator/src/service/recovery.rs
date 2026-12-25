//! What a restart left behind is settled first; threads closed long enough are purged.

use std::collections::HashSet;

use orrery_base::{OrreryError, Promise, Result, json};
use orrery_core::coordinator::{CoordinatorPurgeBlockerReason, coordinator_purge_blocker};
use orrery_js::date;
use orrery_model::coordinator::*;
use orrery_model::*;

use super::actions::CallAnswer;
use super::mandates::idempotency_key;
use super::{CoordinatorService, by_daemon};
use crate::coordinator_model::CoordinatorChange;

const DEFAULT_RETENTION_DAYS: i64 = 30;
const DAY_MS: i64 = 24 * 60 * 60_000;

/// What one retention sweep did: the threads it purged, and those past retention it kept, with why.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoordinatorRetentionSweep {
    pub purged: Vec<String>,
    pub kept: Vec<CoordinatorKeptThread>,
}

/// A closed thread past retention that was not purged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorKeptThread {
    pub thread_id: String,
    pub reason: KeptReason,
    pub action_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptReason {
    /// The journal would refuse: something in it is not settled.
    Blocked(CoordinatorPurgeBlockerReason),
    /// The service still holds the thread's session or turn.
    Live,
}

/// Whether a journaled result carries an answer the gateway produced, so its delivery is recorded: not one
/// the daemon wrote on a result it withheld before anything was produced.
fn produced(result: &CoordinatorToolCallResult) -> bool {
    let withheld = ["turn-ended", "session-ended", "interrupted"];
    match result.outcome {
        CoordinatorToolOutcome::Waiting => false,
        CoordinatorToolOutcome::Error => !result.code.as_deref().is_some_and(|code| withheld.contains(&code)),
        CoordinatorToolOutcome::Ok | CoordinatorToolOutcome::Denied => true,
    }
}

/// The result an action's call answers with, as the action stands; `waiting` while it is open.
fn result_for(action: &CoordinatorAction) -> Option<CallAnswer> {
    Some(match action.status {
        CoordinatorActionStatus::Proposed | CoordinatorActionStatus::Approved => CallAnswer::waiting(),
        CoordinatorActionStatus::Denied => CallAnswer::denied("denied"),
        CoordinatorActionStatus::Expired if action.lapsed_at.is_some() => CallAnswer::denied("lapsed"),
        CoordinatorActionStatus::Expired => CallAnswer::denied("expired"),
        CoordinatorActionStatus::Executed => {
            let code = action.code.as_deref();
            match action.outcome {
                Some(CoordinatorActionOutcome::Ok) => CallAnswer::new(CoordinatorToolOutcome::Ok, code),
                Some(CoordinatorActionOutcome::Unknown) => {
                    CallAnswer::new(CoordinatorToolOutcome::Error, Some("outcome-unknown"))
                }
                _ => CallAnswer::new(CoordinatorToolOutcome::Error, code.or(Some("failed"))),
            }
        }
        _ => return None,
    })
}

impl CoordinatorService {
    // ------------------------------------------------------------------------------- retention

    /// Purge every closed thread whose `closed_at` is at least `coordinator.retentionDays` ago, except one
    /// with an action not settled. Runs on its own schedule; exposed for tests. A sweep asked for while one
    /// runs gets that one's answer.
    pub fn sweep_retention(&self) -> Promise<CoordinatorRetentionSweep> {
        let mut sweeping = self.0.sweeping.borrow_mut();
        let sweep = sweeping.get_or_insert_with(|| {
            let me = self.clone();
            Promise::spawn(async move {
                let done = me.purge_expired().await;
                me.0.sweeping.take();
                done
            })
        });
        sweep.clone()
    }

    async fn purge_expired(&self) -> CoordinatorRetentionSweep {
        let mut done = CoordinatorRetentionSweep::default();
        if self.closed() || !self.options().retention {
            return done;
        }
        let days = self.config().and_then(|config| config.retention_days);
        let days = days.unwrap_or(DEFAULT_RETENTION_DAYS);
        if days <= 0 {
            return done;
        }
        let cutoff = self.now() - days * DAY_MS;
        let Some(ids) = self.thread_ids("coordinator retention could not list threads").await else {
            return done;
        };
        for thread_id in ids {
            if self.closed() {
                break;
            }
            if let Err(error) = self.purge_if_due(&thread_id, cutoff, &mut done).await {
                self.warn("coordinator retention skipped a thread", &thread_id, &error);
            }
        }
        if !done.kept.is_empty() {
            let kept = json!({ "kept": done.kept.len() });
            let message = "coordinator retention kept closed threads past retention";
            self.options().logger.info(message, kept);
        }
        done
    }

    async fn purge_if_due(&self, thread_id: &str, cutoff: i64, done: &mut CoordinatorRetentionSweep) -> Result<()> {
        let closed =
            |thread: &CoordinatorThread| thread.purged_at.is_none() && thread.status == CoordinatorThreadStatus::Closed;
        let Some(thread) = self.thread(thread_id).await?.filter(closed) else {
            return Ok(());
        };
        // A close time that does not parse is never taken as old enough.
        let closed_at = thread.closed_at.as_deref().and_then(date::parse);
        if closed_at.is_none_or(|closed_at| closed_at > cutoff) {
            return Ok(());
        }
        let blocked = coordinator_purge_blocker(&thread);
        if blocked.is_some() || self.0.live.borrow().contains_key(thread_id) {
            done.kept.push(CoordinatorKeptThread {
                thread_id: thread_id.to_owned(),
                reason: blocked
                    .as_ref()
                    .map_or(KeptReason::Live, |blocked| KeptReason::Blocked(blocked.reason)),
                action_id: blocked.and_then(|blocked| blocked.action_id),
            });
            return Ok(());
        }
        // The journal checks again under its own lock, and refuses a thread that is not settled.
        if self.journal().purge(thread_id).await? == 0 {
            return Ok(());
        }
        done.purged.push(thread_id.to_owned());
        let after = self.journal().state(thread_id).await?;
        let change = CoordinatorChange::Changed {
            thread_id: thread_id.to_owned(),
            seq: (after.next_seq - 1).max(0),
            status: CoordinatorThreadStatus::Closed,
            at: self.iso_now(),
        };
        self.publish(&thread.owner, change);
        Ok(())
    }

    // ------------------------------------------------------------------------------- recovery

    /// Settle what a restart left: every action first (a started call with no outcome is `unknown`, never
    /// made again; a settled action's waiting call gets its result), then a turn still marked running is
    /// written interrupted. No call is made here.
    pub(super) async fn recover(&self) {
        let ids = self.thread_ids("coordinator recovery could not list threads").await;
        for thread_id in ids.unwrap_or_default() {
            if let Err(error) = self.recover_thread(&thread_id).await {
                self.warn("coordinator recovery skipped a thread", &thread_id, &error);
            }
        }
    }

    async fn recover_thread(&self, thread_id: &str) -> Result<()> {
        let Some(thread) = self.open_thread(thread_id).await? else {
            return Ok(());
        };
        self.reconcile_actions(&thread).await?;
        let Some(thread) = self.thread(thread_id).await? else {
            return Ok(());
        };
        let Some(turn_id) = thread.running_turn else {
            return Ok(());
        };
        let gated: HashSet<_> = thread.actions.values().map(|action| &action.call_id).collect();
        for call in thread.tool_calls.values() {
            // A call that became an action was settled with its action above.
            if call.turn_id != turn_id || gated.contains(&call.id) {
                continue;
            }
            let input = match &call.result {
                None => {
                    let mut result = CoordinatorEventToolResult::new(call.id.clone(), CoordinatorToolOutcome::Error);
                    result.code = Some("interrupted".to_owned());
                    by_daemon(result)
                }
                // Produced, and whether it reached the agent was never recorded: say so, not either way.
                Some(result) if call.delivery.is_none() && produced(result) => {
                    let unknown = CoordinatorToolDelivery::Unknown;
                    let mut delivered = CoordinatorEventToolDelivered::new(call.id.clone(), unknown);
                    delivered.code = Some("interrupted".to_owned());
                    by_daemon(delivered)
                }
                Some(_) => continue,
            };
            self.journal().append(thread_id, input).await?;
        }
        let interrupted = CoordinatorEventTurnInterrupted {
            turn_id,
            reason: "daemon-restart".to_owned(),
        };
        self.append_to(thread_id, &thread.owner, by_daemon(interrupted)).await?;
        Ok(())
    }

    /// After a restart: a call that was started (`action.started`) and has no `action.executed` may or may
    /// not have been made, and nothing here can tell which, so it is recorded `unknown` under the
    /// idempotency key it was made under, for a person to reconcile, and never made again. An approval whose
    /// call never started stays approved and lapses at `execute_by` (the sweep). Then every call whose action
    /// settled gets the result that settlement means.
    async fn reconcile_actions(&self, thread: &CoordinatorThread) -> Result<()> {
        for action in thread.actions.values() {
            if action.status != CoordinatorActionStatus::Approved {
                continue;
            }
            let Some(started_at) = action.started_at.clone() else {
                continue;
            };
            let executed = |outcome| CoordinatorEventActionExecuted::new(action.id.clone(), started_at, outcome);
            // A grant's only effect is the journal (#1894): granted if `mandate.granted` landed, else not.
            let executed = if action.tool == COORDINATOR_REQUEST_MANDATE_TOOL {
                let mut mandates = thread.mandates.values();
                match mandates.find(|mandate| mandate.action_id == action.id) {
                    Some(mandate) => CoordinatorEventActionExecuted {
                        receipt: Some(mandate.id.clone()),
                        attempted: Some(true),
                        ..executed(CoordinatorActionOutcome::Ok)
                    },
                    None => CoordinatorEventActionExecuted {
                        receipt: Some(idempotency_key(action)),
                        code: Some("not-granted".to_owned()),
                        attempted: Some(false),
                        ..executed(CoordinatorActionOutcome::Failed)
                    },
                }
            } else {
                CoordinatorEventActionExecuted {
                    receipt: Some(idempotency_key(action)),
                    code: Some("no-receipt".to_owned()),
                    ..executed(CoordinatorActionOutcome::Unknown)
                }
            };
            self.durable(&thread.id, &thread.owner, by_daemon(executed)).await?;
        }
        let Some(now) = self.thread(&thread.id).await? else {
            return Ok(());
        };
        for action in now.actions.values() {
            self.settle_call(&now, action).await?;
        }
        Ok::<_, OrreryError>(())
    }

    /// Give `action`'s call the result its action means, unless it already has it.
    async fn settle_call(&self, thread: &CoordinatorThread, action: &CoordinatorAction) -> Result<()> {
        let (Some(call), Some(answer)) = (thread.tool_calls.get(&action.call_id), result_for(action)) else {
            return Ok(());
        };
        let waiting = CoordinatorToolOutcome::Waiting;
        if let Some(result) = &call.result
            && (result.outcome != waiting || answer.outcome == waiting)
        {
            return Ok(());
        }
        self.answer_call(&thread.id, &thread.owner, &action.call_id, answer)
            .await
    }
}
