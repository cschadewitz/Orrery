//! Which remote run a turn follows, from the delegation's receipt: submitting only what the receipt proves
//! safe to submit (see `receipts`), and settling cancellations without ever creating work.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::agents::TurnContext;
use orrery_model::{RunCollaboration, RunOrigin};
use orrery_protocol::{
    AdmissionRetryResult, AdmissionsFindResult, CLIENT_PROTOCOL_WINDOW, HelloResult, RunsAdmitResult, RunsGetResult,
    daemon_relation,
};
use orrery_schema::Parse;

use super::follow::ended;
use super::remote::{Bound, busy};
use super::{CLIENT, DelegatedTask, DelegationRefusalReason as Reason, Session, takes_sensitive_vars};
use crate::enrollment::hello_params;
use crate::receipts::{
    DelegationReceipt, DelegationReceiptOutcome as Outcome, DelegationReceiptState as State, ReceiptConflict,
    delegation_key,
};
use crate::remote_client::{RemoteFault, js_string};

type BeforeAdmit = Rc<dyn Fn() -> Result<()>>;

/// What an idempotency key came to when it was fenced.
enum Fence {
    /// No admission under it can ever make a run.
    Holds,
    /// An admission still being prepared, a recoverable one whose reserved run does not exist, or no answer.
    Pending,
    /// The run an admission under it is seen to have made.
    Run(String),
}

/// An admission under way: its receipt, as last written.
struct Sending<'a> {
    session: &'a Session,
    receipt: RefCell<DelegationReceipt>,
    /// Set for a fresh pool pick (#1237): the receipt is still `reserved`, and becomes `submitting` only once
    /// this check passes, immediately before the first `runs.admit` is written (for a protected task, after
    /// its hello). Until then nothing was ever sent under the receipt, so a refusal, or any other way out
    /// before that send, releases it; once promoted, the receipt is kept and settled as any other.
    before_admit: Option<BeforeAdmit>,
    /// Still reserved: nothing was sent under it yet.
    reserved: Cell<bool>,
}

impl Sending<'_> {
    fn receipt(&self) -> DelegationReceipt {
        self.receipt.borrow().clone()
    }

    fn release(&self) -> Result<()> {
        match self.reserved.replace(false) {
            true => self.session.receipts.unreserve(&self.receipt()),
            false => Ok(()),
        }
    }

    /// Promotes a still-reserved receipt right before the first send; nothing otherwise.
    fn promote(&self) -> Result<()> {
        let Some(before_admit) = self.before_admit.as_ref().filter(|_| self.reserved.get()) else {
            return Ok(());
        };
        if let Err(refused) = before_admit() {
            self.release()?;
            return Err(refused);
        }
        let promoted = self.session.receipts.write(submitting(self.receipt()))?;
        *self.receipt.borrow_mut() = promoted;
        self.reserved.set(false);
        Ok(())
    }
}

fn submitting(reserved: DelegationReceipt) -> DelegationReceipt {
    DelegationReceipt {
        state: State::Submitting,
        previous: None,
        ..reserved
    }
}

/// `receipt`, settled.
fn settled(receipt: DelegationReceipt, outcome: Outcome) -> DelegationReceipt {
    DelegationReceipt {
        state: State::Settled,
        outcome: Some(outcome),
        ..receipt
    }
}

/// The workspace and principal every remote mutation for a receipt is scoped to.
fn scope_of(receipt: &DelegationReceipt) -> Json {
    json!({ "workspaceId": receipt.binding.workspace_id, "principalId": receipt.binding.principal_id })
}

/// Whether a recoverable-looking admission result is in fact final on the remote (#956): its pinned git ref
/// moved, and no run will ever be created under that key.
fn refused_finally(code: Option<&str>) -> bool {
    code == Some("GIT_REF_MOVED")
}

/// Another session moving a receipt on is no failure where the receipt is read again next.
fn unless_moved_on(done: Result<()>) -> Result<()> {
    match done {
        Err(error) if ReceiptConflict::is(&error) => Ok(()),
        done => done,
    }
}

fn cancelled_early() -> OrreryError {
    OrreryError::new(ErrorCode::Cancelled, "cancelled before the remote run was admitted")
}

impl Session {
    /// The remote run this turn follows: an `admitted` receipt, or a `settled` one whose run succeeded. Reads
    /// the delegation's receipt and submits only what it proves safe to submit: never while an earlier
    /// admission's fate is unknown, and never to settle a cancellation.
    pub(super) async fn resolve(
        &self,
        turn: &TurnContext,
        task: &DelegatedTask,
        bound: &Bound,
    ) -> Result<DelegationReceipt> {
        loop {
            if bound.aborted() {
                return Err(cancelled_early());
            }
            let receipt = self.receipts.read(&turn.run_id, &turn.delegation_id)?;
            let foreign = |receipt: &&DelegationReceipt| {
                receipt.profile != self.remote.profile || receipt.binding != self.binding
            };
            if let Some(foreign) = receipt.as_ref().filter(foreign) {
                // A reservation made under another binding was never sent under: back it out, then decide.
                if foreign.state == State::Reserved {
                    unless_moved_on(self.receipts.unreserve(foreign))?;
                    continue;
                }
                let message = format!(
                    "This step was delegated under remote {} as it was enrolled and configured then, and that has changed since (the remote, its enrollment, or the agent's workflow). Nothing was sent; cancel the run and start it again to delegate under the new one.",
                    foreign.profile
                );
                let more = json!({ "delegatedTo": foreign.profile });
                return Err(self.remote.refusal(Reason::ScopeChanged, message, more));
            }
            match self.step(receipt, turn, task, bound).await {
                Ok(Some(receipt)) => return Ok(receipt),
                Ok(None) => {}
                // Another session moved the receipt on: read it again and decide anew.
                Err(error) if ReceiptConflict::is(&error) => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Waits one poll for `what`, within the turn.
    async fn wait(&self, what: &str, bound: &Bound) -> Result<()> {
        if self.now() > bound.deadline {
            let message = format!("{what} did not settle within the turn timeout");
            return Err(self.failure(ErrorCode::StepTimeout, message));
        }
        bound.sleep(self.remote.poll_ms).await;
        Ok(())
    }

    fn failure(&self, code: ErrorCode, message: impl Into<String>) -> OrreryError {
        OrreryError::new(code, message.into()).with_details(json!({ "profile": self.remote.profile }))
    }

    /// The receipt of a new generation: reserved first, so not submittable by anyone until it passes the
    /// enrollment gate.
    fn reservation(&self, turn: &TurnContext, generation: i64) -> DelegationReceipt {
        DelegationReceipt {
            revision: 0,
            instance: None,
            profile: self.remote.profile.clone(),
            binding: self.binding.clone(),
            parent_run_id: turn.run_id.clone(),
            delegation_id: turn.delegation_id.clone(),
            generation,
            key: delegation_key(&turn.run_id, &turn.delegation_id, generation),
            state: State::Reserved,
            remote_run_id: None,
            origin: self.origin_of(turn),
            collaboration: self.collaboration_of(turn),
            outcome: None,
            previous: None,
            updated_at: String::new(),
        }
    }

    /// The origin a new generation states (#883): this daemon's workspace, the parent run and the step's
    /// first attempt, which stays the same across retries of the step. Only for a remote that takes it; a 2.5
    /// daemon refuses the unknown field.
    fn origin_of(&self, turn: &TurnContext) -> Option<RunOrigin> {
        let workspace_id = self.origin_workspace_id.as_ref().filter(|_| self.takes.origin)?;
        // Canonical ids only, as the remote checks them; an origin that is not one is left out.
        RunOrigin::parse(&json!({
            "workspaceId": workspace_id, "runId": turn.run_id, "stepRunId": turn.delegation_id,
        }))
        .ok()
    }

    /// The collaboration a new generation's admission names (#376): the step's group, this daemon's workspace
    /// (the origin of every mirror it registers there) and the step's scope. Only for a step in a group;
    /// `check_turn` has already refused a remote that cannot take it.
    fn collaboration_of(&self, turn: &TurnContext) -> Option<RunCollaboration> {
        let collaboration = turn.collaboration.as_ref()?;
        Some(RunCollaboration {
            group: collaboration.group.clone(),
            workspace_id: self.origin_workspace_id.clone()?,
            scope_id: collaboration.scope.scope_id.clone(),
        })
    }

    /// One decision on a delegation's receipt: the receipt to follow, or `None` to read again.
    async fn step(
        &self,
        receipt: Option<DelegationReceipt>,
        turn: &TurnContext,
        task: &DelegatedTask,
        bound: &Bound,
    ) -> Result<Option<DelegationReceipt>> {
        let Some(receipt) = receipt else {
            let fresh = self.receipts.create(self.reservation(turn, 0))?;
            return self.promote(fresh, task, bound).await;
        };
        match (receipt.state, &receipt.remote_run_id) {
            // Another session's reservation, or one a crash left: nothing was sent under it.
            (State::Reserved, _) => self.promote(receipt, task, bound).await,
            (State::Admitted, run_id) => {
                // Reattach only to a run that may still go on; one that ended is settled first.
                let run: RunsGetResult = self.remote.read("runs.get", json!({ "runId": run_id }), bound).await?;
                let Some(outcome) = ended(run.run.status) else {
                    return Ok(Some(receipt));
                };
                self.receipts.write(settled(receipt, outcome))?;
                Ok(None)
            }
            // The answer was never learned. The same key replays the admission if it was made.
            (State::Submitting, _) => self.submit(receipt, None, task, bound).await.map(Some),
            (State::CancelPending, _) => {
                // A cancellation still being settled. Nothing here submits: the key is fenced or its run is
                // cancelled, and only once that is authoritative may a new generation start.
                if !self.settle_cancel(receipt, bound).await? {
                    self.wait("an earlier cancellation", bound).await?;
                }
                Ok(None)
            }
            (State::Settled, Some(_)) if receipt.outcome == Some(Outcome::Succeeded) => Ok(Some(receipt)),
            (State::Settled, _) => {
                // The earlier run is verified ended without success, or verified never admitted.
                let next = self.receipts.write(DelegationReceipt {
                    previous: Some(receipt.as_previous()?),
                    revision: receipt.revision,
                    instance: receipt.instance,
                    ..self.reservation(turn, receipt.generation + 1)
                })?;
                self.promote(next, task, bound).await
            }
        }
    }

    /// After a new generation's receipt is durable and before anything is sent under it: proceed only while no
    /// enrollment of the remote is running and the record is still the one this session is bound to. An
    /// enrollment checks for unsettled receipts after taking its lock, and this checks its lock after writing
    /// the receipt, so one of the two always sees the other. Otherwise the receipt is backed out (nothing was
    /// sent under it), the enrollment is waited out, and the turn goes on only if the record did not change.
    async fn enrollment_gate(&self, stored: &DelegationReceipt, bound: &Bound) -> Result<bool> {
        let Some(gate) = &self.enrollment else { return Ok(true) };
        if !gate.in_progress() && gate.current() {
            return Ok(true);
        }
        self.receipts.unreserve(stored)?;
        let name = &self.remote.name;
        while gate.in_progress() {
            self.wait(&format!("the enrollment of remote {name}"), bound).await?;
        }
        if !gate.current() {
            let message = format!(
                "Remote {name} was enrolled again while this step was starting. Nothing was sent; retry the step to delegate under the new enrollment."
            );
            return Err(self.refusal(Reason::ScopeChanged, message));
        }
        Ok(false)
    }

    /// A `reserved` receipt becomes `submitting` (and is submitted) only through the enrollment gate, and only
    /// by the one session whose compare-and-swap promotes that exact revision; every other session reads it
    /// again. Backed out instead when the gate is closed.
    async fn promote(
        &self,
        reserved: DelegationReceipt,
        task: &DelegatedTask,
        bound: &Bound,
    ) -> Result<Option<DelegationReceipt>> {
        if !self.enrollment_gate(&reserved, bound).await? {
            return Ok(None);
        }
        // A fresh pool pick (#1237) stays reserved until `before_admit` has passed, immediately before the
        // first send (after a protected task's hello): see `submit`.
        let receipt = match &self.before_admit {
            Some(_) => reserved,
            None => self.receipts.write(submitting(reserved))?,
        };
        let submitted = self.submit(receipt, self.before_admit.clone(), task, bound).await?;
        Ok(Some(submitted))
    }

    /// One step towards settling a `cancel-pending` receipt; true once it is `settled`. Without a run, the key
    /// is fenced (`admissions.fence`): then no admission under it can ever make one, or the run it already made
    /// is named. With a run, the run is cancelled and read until it is seen ended. Anything less leaves the
    /// receipt as it is.
    async fn settle_cancel(&self, mut receipt: DelegationReceipt, bound: &Bound) -> Result<bool> {
        let run_id = match receipt.remote_run_id.clone() {
            Some(run_id) => run_id,
            None => match self.fence(&receipt, bound).await? {
                Fence::Pending => return Ok(false),
                Fence::Holds => {
                    self.receipts.write(settled(receipt, Outcome::NeverAdmitted))?;
                    return Ok(true);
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
            return Ok(false);
        };
        self.receipts.write(settled(receipt, outcome))?;
        Ok(true)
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
        let answer = match remote
            .client
            .call("admissions.fence", params, remote.within(bound))
            .await
        {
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

    /// Settle what earlier sessions left cancel-pending for this remote, one step each. Best effort; never
    /// fails the open.
    pub(super) async fn sweep(&self) {
        for receipt in self.receipts.cancel_pending(&self.binding) {
            let bound = Bound {
                deadline: self.now() + 10_000,
                signal: None,
            };
            if let Err(error) = self.settle_cancel(receipt, &bound).await {
                let fields = json!({ "profile": self.remote.profile, "error": js_string(&error) });
                let logger = &self.logger;
                logger.warn("delegation sweep could not settle a cancelled admission", fields);
            }
        }
    }

    // ------------------------------------------------------------------ admission

    /// Send a protected task (#363) only on a connection whose daemon was just checked, on that same
    /// connection: its `hello` must positively name the enrolled workspace (no identity is not a match), speak
    /// a protocol this daemon delegates to, and list both protected-input fields. The admission then goes on
    /// that connection or not at all: once it breaks, the client fails the admission before sending a byte, and
    /// the attempt starts over with a new connection and a new check. As a backstop the admission's params are
    /// strict, so a daemon that does not know `protectedValues` refuses it rather than admitting it.
    async fn admit_protected(&self, sending: &Sending<'_>, params: Json, bound: &Bound) -> Result<Json> {
        let (remote, name) = (&self.remote, &self.remote.name);
        let connection = remote.client.one_connection();
        let hello = connection
            .call_with("hello", hello_params(CLIENT), remote.within(bound))
            .await?;
        let hello = HelloResult::parse(&hello)?;
        let shown = hello.identity.as_ref().map(|identity| &identity.workspace_id);
        if shown != Some(&self.binding.workspace_id) {
            let message = format!(
                "The daemon on {name} did not show itself as the enrolled workspace. This step's protected task was not sent."
            );
            return Err(self.refusal(Reason::ScopeChanged, message));
        }
        if daemon_relation(&hello.protocol, &CLIENT_PROTOCOL_WINDOW).is_none() || !takes_sensitive_vars(&hello) {
            let message = format!(
                "The daemon on {name} no longer takes a protected task (its hello does not list `sensitiveVars` and `protectedValues` in admitFields). Nothing was sent; update Orrery there."
            );
            return Err(self.refusal(Reason::Protocol, message));
        }
        sending.promote()?;
        connection.call_with("runs.admit", params, remote.within(bound)).await
    }

    /// Send the receipt's admission (same key every time) until it is accepted; `admitted` after. With
    /// `before_admit`, the receipt is still `reserved` (see [`Sending`]).
    async fn submit(
        &self,
        receipt: DelegationReceipt,
        before_admit: Option<BeforeAdmit>,
        task: &DelegatedTask,
        bound: &Bound,
    ) -> Result<DelegationReceipt> {
        let sending = Sending {
            session: self,
            receipt: RefCell::new(receipt),
            reserved: Cell::new(before_admit.is_some()),
            before_admit,
        };
        let admitted = self.admit(&sending, task, bound).await;
        if admitted.is_err() {
            // Leaving before the first send: nothing was sent under the reservation.
            unless_moved_on(sending.release())?;
        }
        admitted
    }

    /// The parameters of a receipt's admission. It is replayed exactly as it was first sent: an origin it
    /// carries is part of that command. A remote that no longer takes one is refused, never sent less.
    fn admit_params(&self, receipt: &DelegationReceipt, task: &DelegatedTask) -> Result<Json> {
        let name = &self.remote.name;
        let refused = |message: String| Err(self.refusal(Reason::Protocol, message));
        if task.sensitive && !self.takes.sensitive {
            return refused(format!(
                "The daemon on {name} cannot take this step's task as a protected input. Nothing was sent; update Orrery there."
            ));
        }
        if receipt.origin.is_some() && !self.takes.origin {
            return refused(format!(
                "The daemon on {name} no longer takes a run origin, which this step's earlier admission stated. Nothing was sent; update Orrery there to settle the step."
            ));
        }
        if receipt.collaboration.is_some() && !self.takes.bridge {
            return refused(format!(
                "The daemon on {name} no longer takes the collaboration admit field, which this step's earlier admission stated. Nothing was sent; update Orrery there to settle the step."
            ));
        }
        let prompt_var = self.agent.prompt_var.as_deref().unwrap_or("prompt");
        let mut params = json!({ "workflowId": receipt.binding.workflow_id, "vars": { prompt_var: task.text } });
        // The worker protects the prompt variable as it would a declared sensitive input, and redacts each
        // original protected value it holds wherever it appears (#363).
        if task.sensitive {
            params["sensitiveVars"] = json!([prompt_var]);
            if !task.protected_values.is_empty() {
                params["protectedValues"] = json!(task.protected_values);
            }
        }
        params["idempotencyKey"] = json!(receipt.key);
        params["expectedScope"] = scope_of(receipt);
        if let Some(origin) = &receipt.origin {
            params["origin"] = json!(origin);
        }
        if let Some(collaboration) = &receipt.collaboration {
            params["collaboration"] = json!(collaboration);
        }
        if let Some(git_ref) = &self.agent.git_ref {
            params["gitRef"] = json!(git_ref);
        }
        Ok(params)
    }

    async fn admit(&self, sending: &Sending<'_>, task: &DelegatedTask, bound: &Bound) -> Result<DelegationReceipt> {
        let remote = &self.remote;
        let params = self.admit_params(&sending.receipt(), task)?;
        for attempt in 0.. {
            if !bound.aborted() {
                let error = match self.admit_once(sending, &params, task, bound).await {
                    Ok(Some(receipt)) => return Ok(receipt),
                    Ok(None) => return Err(self.abandon(sending.receipt(), bound).await),
                    // Another session moved the receipt on: back to the outer re-read before anything else is
                    // sent.
                    Err(error) if ReceiptConflict::is(&error) || error.is_orrery() => return Err(error),
                    Err(error) => error,
                };
                if !bound.aborted() {
                    self.check_retry(error, bound)?;
                    let fields = json!({ "profile": remote.profile, "attempt": attempt });
                    self.logger.warn("delegation admission retrying", fields);
                    bound.sleep(remote.backoff(attempt)).await;
                    continue;
                }
            }
            return Err(match sending.reserved.get() {
                true => cancelled_early(),
                false => self.abandon(sending.receipt(), bound).await,
            });
        }
        unreachable!("an attempt ends the loop")
    }

    /// Whether an admission that failed with `error` may be sent again under the same key.
    fn check_retry(&self, error: OrreryError, bound: &Bound) -> Result<()> {
        let remote = &self.remote;
        if let Some(fault) = RemoteFault::of(&error) {
            if fault.code == "AUTH_FORBIDDEN" && fault.to_string().to_ascii_lowercase().contains("scope") {
                let message = "The remote daemon's credential or workspace changed since this session opened; the run was not admitted.";
                return Err(self.refusal(Reason::ScopeChanged, message));
            }
            // The same key while the first admission is still in flight, or the remote's admission catalog busy
            // with another parent's admission (`STORE_LOCK_TIMEOUT`, #1018): send the same key again, which can
            // only ever admit the one run.
            if fault.code != "RUN_STATE" && !busy(fault) {
                return Err(remote.fault(error));
            }
        } else if remote.transport.failed().is_some() {
            return Err(remote.fault(error));
        }
        if self.now() > bound.deadline {
            let message = "the remote daemon could not be reached to admit the run";
            return Err(self.failure(ErrorCode::AgentTransport, message));
        }
        Ok(())
    }

    /// One admission, followed until the remote settles it; `None` when the turn was cancelled before it did.
    async fn admit_once(
        &self,
        sending: &Sending<'_>,
        params: &Json,
        task: &DelegatedTask,
        bound: &Bound,
    ) -> Result<Option<DelegationReceipt>> {
        let remote = &self.remote;
        // The capability seen at open may not be the daemon's now (a restart, an update or a downgrade since):
        // a protected task goes only on a connection whose daemon has just said, on that connection, that it is
        // the enrolled one and takes it.
        let answer = if task.sensitive {
            self.admit_protected(sending, params.clone(), bound).await?
        } else {
            sending.promote()?;
            remote
                .client
                .call("runs.admit", params.clone(), remote.within(bound))
                .await?
        };
        let mut answer = RunsAdmitResult::parse(&answer)?;
        // A prepared or recoverable admission settles through its receipt, never a new submit; a recoverable
        // failure's reserved run id is followed only once reconcile accepts it.
        let run_id = loop {
            let method = match &answer {
                RunsAdmitResult::Accepted(accepted) => break accepted.run_id.clone(),
                RunsAdmitResult::Prepared(_) => "admissions.get",
                // A ref that moved after the remote checked it (#956) is final: nothing will ever be created
                // under this key, so the receipt is settled and the step refused at once.
                RunsAdmitResult::RecoverableFailure(refused) if refused_finally(Some(&refused.failure.code)) => {
                    self.receipts
                        .write(settled(sending.receipt(), Outcome::NeverAdmitted))?;
                    let message = format!("The remote daemon refused the run: {}", refused.failure.message);
                    let mut more = json!({ "remoteCode": refused.failure.code });
                    if let Some(git_ref) = params.get("gitRef") {
                        more["gitRef"] = git_ref.clone();
                    }
                    return Err(remote.refusal(Reason::GitRef, message, more));
                }
                RunsAdmitResult::RecoverableFailure(_) => "admissions.reconcile",
            };
            bound.sleep(remote.poll_ms).await;
            if bound.aborted() {
                return Ok(None);
            }
            if self.now() > bound.deadline {
                let message = "the remote daemon did not settle the admission within the turn timeout";
                return Err(self.failure(ErrorCode::StepTimeout, message));
            }
            let operation_id = answer.operation_id();
            let asked = json!({ "operationId": operation_id, "expectedScope": params["expectedScope"] });
            let found = remote.client.call(method, asked, remote.within(bound)).await?;
            if found.is_null() {
                return Err(OrreryError::plain(format!("{method} answered nothing")));
            }
            if found["state"] == "resolved" {
                // The retained result carries no operation id; the receipt's is the same operation.
                let mut result = JsonObject::new();
                result.insert("operationId".into(), json!(operation_id));
                result.extend(found["result"].as_object().cloned().unwrap_or_default());
                answer = RunsAdmitResult::parse(&Json::Object(result))?;
            }
        };
        let admitted = self.receipts.write(DelegationReceipt {
            state: State::Admitted,
            remote_run_id: Some(run_id),
            ..sending.receipt()
        })?;
        Ok(Some(admitted))
    }

    /// Cancelled while an admission's answer is unknown; what the turn then fails with. Nothing is sent that
    /// could admit work: the receipt becomes `cancel-pending`, the key is fenced (or the run it made is
    /// cancelled), and what cannot be settled now is settled by a later session to this remote.
    async fn abandon(&self, receipt: DelegationReceipt, bound: &Bound) -> OrreryError {
        let pending = self.receipts.write(DelegationReceipt {
            state: State::CancelPending,
            ..receipt
        });
        let pending = match pending {
            Ok(pending) => pending,
            Err(error) => return error,
        };
        let bound = Bound {
            deadline: bound.deadline.min(self.now() + 10_000),
            signal: None,
        };
        // Otherwise the receipt stays cancel-pending; the next session to this remote looks again.
        let _ = self.settle_cancel(pending, &bound).await;
        OrreryError::new(ErrorCode::Cancelled, "cancelled while the remote run was admitted")
    }
}
