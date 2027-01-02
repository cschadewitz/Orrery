//! Settling what a delegation left on its remote: fencing a key, or cancelling a run and seeing it ended. A
//! session does it for its own turn; [`settle_left_delegations`] does it for a parent that has ended (#2606).

use std::rc::Rc;

use orrery_base::{AbortSignal, Clock, Json, Logger, OrreryError, Result, json};
use orrery_protocol::{AdmissionRetryResult, AdmissionsFindResult, DisplayStatus, RunsGetResult};
use orrery_schema::Parse;

use super::remote::{Bound, Remote, busy, sleep};
use super::{DelegationTransport, EnrolledPeer, connect_to, discover, greet};
use crate::receipts::{
    DelegationReceipt, DelegationReceiptOutcome as Outcome, DelegationReceiptState as State, DelegationReceipts,
    ReceiptConflict,
};
use crate::remote_client::{CallOptions, RemoteFault, js_string};

/// How long a cancel is read for before it is left to a later session to confirm.
const CANCEL_CONFIRM_MS: i64 = 30_000;
/// Refusals of `runs.cancel` that say only that the run is busy right now: send it again.
const CANCEL_AGAIN: [&str; 3] = ["RUN_LEASED_ELSEWHERE", "RUN_STATE", "STORE_LOCK_TIMEOUT"];

/// What an idempotency key came to when it was fenced.
enum Fence {
    /// No admission under it can ever make a run.
    Holds,
    /// An admission still being prepared, a recoverable one whose reserved run does not exist, or no answer.
    Pending,
    /// The run an admission under it is seen to have made.
    Run(String),
}

/// `receipt`, settled.
pub(super) fn settled(receipt: DelegationReceipt, outcome: Outcome) -> DelegationReceipt {
    DelegationReceipt {
        state: State::Settled,
        outcome: Some(outcome),
        ..receipt
    }
}

/// The workspace and principal every remote mutation for a receipt is scoped to.
pub(super) fn scope_of(receipt: &DelegationReceipt) -> Json {
    json!({ "workspaceId": receipt.binding.workspace_id, "principalId": receipt.binding.principal_id })
}

/// Whether a recoverable-looking admission result is in fact final on the remote (#956): its pinned git ref
/// moved, and no run will ever be created under that key.
pub(super) fn refused_finally(code: Option<&str>) -> bool {
    code == Some("GIT_REF_MOVED")
}

/// How a run with this status ended; `None` while it may still go on.
pub(super) fn ended(status: DisplayStatus) -> Option<Outcome> {
    match status {
        DisplayStatus::Succeeded => Some(Outcome::Succeeded),
        DisplayStatus::Failed => Some(Outcome::Failed),
        DisplayStatus::Cancelled => Some(Outcome::Cancelled),
        _ => None,
    }
}

/// What settles a delegation's receipt with its remote: no agent, step or parent session.
pub(super) struct Settler {
    pub remote: Rc<Remote>,
    pub receipts: DelegationReceipts,
    pub logger: Rc<dyn Logger>,
}

impl Settler {
    /// Settle a receipt whose parent has moved on: true once it is settled. Its intent to cancel is durable
    /// before anything is sent, so nothing can follow or submit under it any more.
    async fn settle_left(&self, receipt: DelegationReceipt) -> Result<bool> {
        let pending = match receipt.state {
            State::Settled => return Ok(true),
            State::Reserved => {
                self.receipts.unreserve(&receipt)?;
                return Ok(true);
            }
            State::CancelPending => receipt,
            State::Submitting | State::Admitted => self.receipts.write(DelegationReceipt {
                state: State::CancelPending,
                ..receipt
            })?,
        };
        let bound = Bound {
            deadline: self.now() + 10_000,
            signal: None,
        };
        self.settle_cancel(pending, &bound).await
    }

    fn now(&self) -> i64 {
        self.remote.clock.now()
    }

    /// One step towards settling a `cancel-pending` receipt; true once it is `settled`. Without a run, the key
    /// is fenced (`admissions.fence`): then no admission under it can ever make one, or the run it already made
    /// is named. With a run, the run is cancelled and read until it is seen ended. Anything less leaves the
    /// receipt as it is.
    pub(super) async fn settle_cancel(&self, receipt: DelegationReceipt, bound: &Bound) -> Result<bool> {
        let Some(ended) = self.cancel_left(receipt, bound).await? else {
            return Ok(false);
        };
        self.receipts.write(ended)?;
        Ok(true)
    }

    /// The same step, with the settled receipt still to be written: a delegated step that runs again finishes
    /// the ended run's bridge first.
    pub(super) async fn cancel_left(
        &self,
        mut receipt: DelegationReceipt,
        bound: &Bound,
    ) -> Result<Option<DelegationReceipt>> {
        let run_id = match receipt.remote_run_id.clone() {
            Some(run_id) => run_id,
            None => match self.fence(&receipt, bound).await? {
                Fence::Pending => return Ok(None),
                Fence::Holds => {
                    return Ok(Some(settled(receipt, Outcome::NeverAdmitted)));
                }
                Fence::Run(run_id) => {
                    receipt.remote_run_id = Some(run_id.clone());
                    receipt = self.receipts.write(receipt)?;
                    run_id
                }
            },
        };
        let Some(outcome) = self
            .cancel_and_confirm(&run_id, "cancelled by the delegating run")
            .await
        else {
            return Ok(None);
        };
        Ok(Some(settled(receipt, outcome)))
    }

    /// Claim the receipt's key so no admission under it can admit a run, in the receipt's own workspace and
    /// principal and for its own workflow. Nothing here can admit a run.
    async fn fence(&self, receipt: &DelegationReceipt, bound: &Bound) -> Result<Fence> {
        let remote = &self.remote;
        let params = json!({
            "idempotencyKey": receipt.key,
            "workflowId": receipt.binding.workflow_id,
            "expectedScope": scope_of(receipt),
        });
        let answer = match remote.call("admissions.fence", params, remote.within(bound)).await {
            Ok(answer) => answer,
            Err(error) => {
                return match RemoteFault::of(&error) {
                    // A remote whose admission catalog is busy (`STORE_LOCK_TIMEOUT`) has not answered yet.
                    Some(fault) if busy(fault) => Ok(Fence::Pending),
                    None if remote.transport.failed().is_none() => Ok(Fence::Pending),
                    _ => Err(remote.fault(error)),
                };
            }
        };
        let found = AdmissionsFindResult::parse(&answer)?;
        let AdmissionsFindResult::AdmissionRetryResult(AdmissionRetryResult::Resolved(found)) = found else {
            return Ok(Fence::Pending);
        };
        // The retained result, without the wire receipt's operation id.
        let result = &found.result;
        let run_id = result["runId"].as_str();
        Ok(match (result["state"].as_str(), run_id) {
            (Some("fenced"), _) => Fence::Holds,
            // A final refusal (#956): the remote will never create the reserved run under this key.
            (Some("recoverable-failure"), _) if refused_finally(result["failure"]["code"].as_str()) => Fence::Holds,
            // Never reconcile here: reconciling can admit the reserved run. Only a run that already exists
            // under the reserved id is a cancel target; otherwise the outcome stays unknown and the receipt
            // stays cancel-pending until a later look finds the run or none.
            (Some("recoverable-failure"), Some(run_id)) => {
                let params = json!({ "runId": run_id });
                match remote
                    .ask::<RunsGetResult>("runs.get", params, remote.within(bound))
                    .await
                {
                    Ok(state) if state.run.id == run_id => Fence::Run(state.run.id),
                    Err(error) if RemoteFault::of(&error).is_none() && remote.transport.failed().is_some() => {
                        return Err(remote.fault(error));
                    }
                    _ => Fence::Pending,
                }
            }
            (Some("accepted"), Some(run_id)) => Fence::Run(run_id.to_owned()),
            _ => Fence::Pending,
        })
    }

    /// Cancel a remote run and read it until it is seen ended: its terminal status, or `None` when that could
    /// not be seen (the cancel is then not taken as done).
    pub(super) async fn cancel_and_confirm(&self, run_id: &str, reason: &str) -> Option<Outcome> {
        let until = self.now() + CANCEL_CONFIRM_MS;
        // What is left of the bound for one call or wait, capped at `cap`; 0 once it is spent.
        let left = |cap: i64| (until - self.now()).min(cap).max(0);
        let within = |cap: i64| CallOptions {
            timeout_ms: Some(left(cap) as u64),
            signal: None,
        };
        // Sent until the remote takes it or refuses it for good, between reads, within the bound: nothing is
        // sent, read or waited for once it is spent, and each call gets only what is left.
        let mut cancelled = false;
        while left(1) > 0 && !self.remote.lost() {
            if !cancelled {
                cancelled = self.send_cancel(run_id, reason, within(10_000)).await;
            }
            if left(1) == 0 {
                break;
            }
            // A failed read is made again while the bound lasts.
            let params = json!({ "runId": run_id });
            let state = self
                .remote
                .ask::<RunsGetResult>("runs.get", params, within(10_000))
                .await;
            if let Some(outcome) = state.ok().and_then(|state| ended(state.run.status)) {
                return Some(outcome);
            }
            if left(1) == 0 || self.remote.lost() {
                break;
            }
            sleep(left(self.remote.poll_ms)).await;
        }
        let fields = json!({ "profile": self.remote.profile, "runId": run_id });
        let logger = &self.logger;
        logger.warn("could not confirm the remote run's cancellation", fields);
        None
    }

    /// One `runs.cancel`: true once it needs no resending. A refusal that says the run is only busy now is sent
    /// again: its lease held by the remote's own interpreter while it starts the run (`RUN_LEASED_ELSEWHERE`,
    /// as when the cancel lands just after the admission), its log being written (`RUN_STATE`) or a store
    /// briefly locked (`STORE_LOCK_TIMEOUT`). Any other refusal (a run that already ended, say) is final, and
    /// what the run's state says decides.
    async fn send_cancel(&self, run_id: &str, reason: &str, within: CallOptions) -> bool {
        let params = json!({ "runId": run_id, "reason": reason });
        match self.remote.call("runs.cancel", params, within).await {
            Ok(_) => true,
            Err(error) => RemoteFault::of(&error).is_some_and(|fault| !CANCEL_AGAIN.contains(&fault.code.as_str())),
        }
    }
}

pub struct SettleLeft {
    /// The remote profile's id, for messages and refusal details.
    pub profile: String,
    pub remote_name: String,
    pub transport: Rc<dyn DelegationTransport>,
    pub token: String,
    /// What enrollment proved the remote daemon names.
    pub workspace_id: String,
    pub principal_id: String,
    pub receipts: DelegationReceipts,
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    /// How often a cancelled run is read. Default 1 s.
    pub poll_ms: Option<i64>,
    /// Gives up what is under way (a daemon stopping): the receipts stay as they are.
    pub stop: AbortSignal,
}

/// Settle delegations whose parent has moved on (#2606). Everything travels on one connection, on which the
/// daemon first proves to be the enrolled one, as for a session: a cancel names only a run id, so it must never
/// reach a daemon that did not. Once that connection is lost nothing more is sent or concluded, and what is left
/// waits for another look, which proves the daemon anew. Each run is cancelled and seen ended, or its key
/// fenced, and its receipt settled. Returns how many are still not settled. Fails when the remote cannot be
/// reached or refuses. Closes the transport.
pub async fn settle_left_delegations(options: SettleLeft, left: Vec<DelegationReceipt>) -> Result<usize> {
    let SettleLeft {
        receipts, logger, stop, ..
    } = options;
    let remote = connect_to(
        options.transport,
        options.token,
        options.clock,
        options.profile,
        options.remote_name,
        options.poll_ms,
        None,
    );
    let remote = Rc::new(remote.on_one_connection());
    let peer = EnrolledPeer {
        workspace_id: &options.workspace_id,
        principal_id: &options.principal_id,
    };
    // A remote that does not answer never holds up a daemon that is stopping: every write is made in one go,
    // so what is under way can be let go anywhere.
    let settled = stop.race(async {
        let proven = async {
            let call = async |method: &str, params: Json| remote.call(method, params, Default::default()).await;
            greet(&remote, &peer, &call).await?;
            discover(&remote, &peer, &call).await
        };
        if let Err(error) = proven.await {
            // Said before the transport closes, which would forget why it failed.
            return Err(remote.fault(error));
        }
        let settler = Settler {
            remote: remote.clone(),
            receipts,
            logger: logger.clone(),
        };
        let mut open = left.len();
        for receipt in left {
            if remote.lost() {
                break;
            }
            match settler.settle_left(receipt).await {
                Ok(true) => open -= 1,
                Ok(false) => {}
                // Another session moved the receipt on: what it left is looked at again.
                Err(error) if ReceiptConflict::is(&error) => {}
                Err(error) => {
                    let fields = json!({ "profile": remote.profile, "error": js_string(&error) });
                    logger.warn("a delegation left on a remote could not be settled", fields);
                }
            }
        }
        Ok(open)
    });
    let settled = settled.await;
    remote.client.close();
    let _ = remote.transport.close().await;
    settled.unwrap_or_else(|_| Err(OrreryError::plain("stopped")))
}
