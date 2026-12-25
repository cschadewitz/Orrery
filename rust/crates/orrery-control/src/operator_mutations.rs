//! The operator's own mutations, from packages/daemon/src/operator-mutations.ts. They compose the
//! authenticated services that exist and own no durable lifecycle.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::method::{
    Method, MethodContext, MethodTable, OperatorDecisionKind, OperatorDecisionTarget, params_of,
};
use orrery_auth::principal::Permission;
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_js::date::now_iso;
use orrery_js::json::{from_value, to_value};
use orrery_model::RunCoordinator;
use orrery_model::SubmissionCommand;
use orrery_model::admission_retry::{RetryAuthority, RetryOptions, RetryResult};
use orrery_model::continuation_admission::ContinuationCommand;
use orrery_model::revision_input::RevisionCommand;
use orrery_model::submission::{DirectAdmissionCommand, SubmissionAuthority, SubmissionResult};
use orrery_protocol::generated::operator_mutations::{
    Admitted, AdmittedResolvedResult, ContinuationLookup, Decision, DecisionDurable, Lookup,
    OPERATOR_MUTATION_CONTRACTS, OperatorMutationOperatorAnswerParams, OperatorMutationOperatorCancelParams, Receipt,
    Request, Retry,
};
use orrery_protocol::{
    OperatorCommandOutcome, OperatorCommandStatusParams, OperatorCommandStatusParamsCommand, OperatorTarget,
};
use orrery_run::orchestrator::{AnswerGuard, CancelGuard};
use orrery_schema::{Parse as _, Schema};
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::admission_retry::{AdmissionAuthorities, AdmissionRetryModel, new_admission_fence};
use crate::admit_field::coordinator_to_record;
use crate::continuation_admission::{ContinuationAccess, ContinuationAdmissionModel};
use crate::faults::merged;
use crate::maintenance::Maintenance;
use crate::operator_commands::{
    OperatorAnswerCommand, OperatorCancelCommand, OperatorCommandEffects, OperatorCommandKind, OperatorCommandModel,
    assert_presentation,
};
use crate::request_submission::RequestSubmissionModel;
use crate::revision_input::{RevisionAuthority, RevisionInputs};

#[async_trait(?Send)]
pub trait OperatorMutationComposition {
    /// Refreshes the invocation's original credential. Never accepts caller authority.
    async fn current(&self, invocation: &MethodContext, method: &str) -> Result<MethodContext>;
    /// Uses the installed guarded legacy method, with current authentication and resource checks and
    /// what `invocation` says of the decision it answers and the guard of its cancel.
    async fn invoke_legacy(&self, method: &str, params: Json, invocation: MethodContext) -> Result<Json>;
}

/// Makes what a model needs of the caller of one invocation.
pub type OfCaller<T> = Rc<dyn Fn(MethodContext) -> LocalBoxFuture<'static, Result<T>>>;

/// The same, for the authority over a run that a command needs with a permission.
pub type CommandAuthority =
    Rc<dyn Fn(MethodContext, Permission) -> LocalBoxFuture<'static, Result<Rc<dyn RetryAuthority>>>>;

/// The models of a daemon with an identity, each with how its callers are authenticated. One that is
/// absent leaves its methods out of the table.
#[derive(Clone)]
pub struct OperatorMutationSources {
    pub composition: Rc<dyn OperatorMutationComposition>,
    pub identity: OperatorTarget,
    /// Whether the daemon controls runs, and not only reads them.
    pub control: bool,
    pub reads: bool,
    pub requests: Option<(Rc<RequestSubmissionModel>, OfCaller<Rc<dyn SubmissionAuthority>>)>,
    pub admissions: Option<(Rc<AdmissionRetryModel>, OfCaller<Rc<dyn AdmissionAuthorities>>)>,
    pub commands: Option<(Rc<OperatorCommandModel>, CommandAuthority)>,
    pub continuations: Option<(Rc<ContinuationAdmissionModel>, OfCaller<ContinuationAccess>)>,
    pub revisions: Option<OfCaller<RevisionInputs>>,
    pub maintenance: Option<Maintenance>,
}

/// A command and the key it is retried under. The commands of the wire are among those of the models.
#[derive(Deserialize)]
struct Keyed<C> {
    command: C,
    retry: RetryOptions,
}

fn unavailable_command() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Operator command is unavailable")
}

fn options(retry: Retry) -> RetryOptions {
    RetryOptions {
        idempotency_key: Some(retry.idempotency_key),
    }
}

/// A keyed command's envelope as the receipt; contention is the admissions' typed refusal.
fn settled(response: RetryResult<OperatorCommandOutcome>) -> Result<Receipt> {
    match response {
        RetryResult::Resolved {
            operation_id,
            replayed,
            result,
        } => Ok(Receipt {
            run_id: result.run_id,
            request_id: result.request_id,
            as_of: now_iso(),
            operation_id: Some(operation_id),
            replayed: Some(replayed),
            outcome: Some(result.outcome),
            status: result.status,
        }),
        response => {
            Err(OrreryError::new(ErrorCode::RunState, "The command is in progress").with_details(to_value(&response)))
        }
    }
}

/// The installed guarded methods, called for one invocation.
struct Legacy {
    composition: Rc<dyn OperatorMutationComposition>,
    call: MethodContext,
}

impl Legacy {
    async fn invoke(&self, method: &str, params: Json, invocation: MethodContext) -> Result<()> {
        self.composition
            .invoke_legacy(method, params, invocation)
            .await
            .map(drop)
    }

    async fn cancel(&self, run_id: &str, reason: Option<&str>, guard: Option<CancelGuard>) -> Result<()> {
        let mut params = json!({ "runId": run_id });
        if let Some(reason) = reason {
            params["reason"] = Json::from(reason);
        }
        let mut invocation = self.call.clone();
        if let Some(guard) = guard {
            invocation.operator_cancel_guard = Some(Rc::new(guard));
        }
        self.invoke("runs.cancel", params, invocation).await
    }

    async fn answer(&self, params: Json, target: OperatorDecisionTarget) -> Result<()> {
        let mut invocation = self.call.clone();
        invocation.operator_decision_target = Some(Rc::new(target));
        self.invoke("inputs.answer", params, invocation).await
    }

    async fn answer_durable(&self, command: &OperatorAnswerCommand, guard: Option<AnswerGuard>) -> Result<()> {
        let mut params = json!({
            "runId": command.run_id,
            "requestId": command.request_id,
            "optionId": command.option_id,
            "resume": false,
        });
        if let Some(note) = &command.note {
            params["note"] = Json::from(note.as_str());
        }
        let target = OperatorDecisionTarget {
            run_id: command.run_id.clone(),
            request_id: command.request_id.clone(),
            step_run_id: command.step_run_id.clone(),
            kind: OperatorDecisionKind::Decision,
            guard,
        };
        self.answer(params, target).await
    }
}

/// The effect of a keyed answer. It cancels nothing.
struct Answers(Legacy);

#[async_trait(?Send)]
impl OperatorCommandEffects for Answers {
    async fn answer(&self, command: &OperatorAnswerCommand, guard: AnswerGuard) -> Result<()> {
        self.0.answer_durable(command, Some(guard)).await
    }

    async fn cancel(&self, _: &OperatorCancelCommand, _: CancelGuard) -> Result<()> {
        Err(unavailable_command())
    }
}

/// The effect of a keyed cancel. It answers nothing.
struct Cancels(Legacy);

#[async_trait(?Send)]
impl OperatorCommandEffects for Cancels {
    async fn answer(&self, _: &OperatorAnswerCommand, _: AnswerGuard) -> Result<()> {
        Err(unavailable_command())
    }

    async fn cancel(&self, command: &OperatorCancelCommand, guard: CancelGuard) -> Result<()> {
        self.0
            .cancel(&command.run_id, command.reason.as_deref(), Some(guard))
            .await
    }
}

fn answer_command(decision: DecisionDurable) -> OperatorAnswerCommand {
    OperatorAnswerCommand {
        run_id: decision.run_id,
        step_run_id: decision.step_run_id,
        request_id: decision.request_id,
        option_id: decision.option_id,
        note: decision.note,
        presentation_revision: decision.presentation_revision,
    }
}

impl OperatorMutationSources {
    fn legacy(&self, call: MethodContext) -> Legacy {
        Legacy {
            composition: self.composition.clone(),
            call,
        }
    }

    /// The coordinator record (#1893), added after the public input was checked: the public command
    /// never carries one. Only a call this daemon makes for an approved coordinator action (the guard
    /// bound `via`) records one, as `verified`, from `via` alone.
    fn coordinator(&self, invocation: &MethodContext) -> Result<Option<RunCoordinator>> {
        let actor = invocation.mutation_actor.as_ref();
        coordinator_to_record(None, actor, Some(&self.identity.workspace_id))
    }

    fn keyed(&self) -> Result<&(Rc<OperatorCommandModel>, CommandAuthority)> {
        self.commands.as_ref().ok_or_else(|| {
            OrreryError::new(
                ErrorCode::NotSupported,
                "Retry keys for answers and cancels need the retry journal",
            )
        })
    }

    async fn cancel(&self, params: OperatorMutationOperatorCancelParams, call: MethodContext) -> Result<Receipt> {
        let Some(retry) = params.retry else {
            let legacy = self.legacy(call);
            legacy.cancel(&params.run_id, params.reason.as_deref(), None).await?;
            return Ok(Receipt::new(params.run_id, now_iso()));
        };
        let (commands, authority) = self.keyed()?;
        let authority = authority(call.clone(), Permission::RunsControl).await?;
        let command = OperatorCancelCommand {
            run_id: params.run_id,
            reason: params.reason,
        };
        let effects = Rc::new(Cancels(self.legacy(call)));
        settled(commands.cancel(&command, options(retry), authority, effects).await?)
    }

    async fn answer(&self, params: OperatorMutationOperatorAnswerParams, call: MethodContext) -> Result<Receipt> {
        let decision = match params.decision {
            Decision::Durable(decision) => decision,
            Decision::Live(decision) => {
                // A live answer is delivered into a turn that does not outlive its process: there is
                // nothing a retry could recover, so a key is refused rather than journaled (#474).
                if params.retry.is_some() {
                    return Err(OrreryError::new(
                        ErrorCode::NotSupported,
                        "Retry keys apply to durable decisions, not live asks",
                    ));
                }
                let live = decision.live;
                let mut answer = json!({
                    "runId": live.run_id,
                    "requestId": live.request_id,
                    "optionId": decision.option_id,
                    "live": to_value(&live),
                    "resume": true,
                });
                if let Some(note) = decision.note {
                    answer["note"] = Json::from(note);
                }
                let target = OperatorDecisionTarget {
                    run_id: live.run_id.clone(),
                    request_id: live.request_id.clone(),
                    step_run_id: live.step_run_id,
                    // It goes into an agent's turn: a permission ask or its question (#1133).
                    kind: OperatorDecisionKind::Live,
                    guard: None,
                };
                self.legacy(call).answer(answer, target).await?;
                return Ok(Receipt {
                    request_id: Some(live.request_id),
                    ..Receipt::new(live.run_id, now_iso())
                });
            }
        };
        let command = answer_command(decision);
        if let Some(retry) = params.retry {
            let (commands, authority) = self.keyed()?;
            let authority = authority(call.clone(), Permission::InputsAnswer).await?;
            let effects = Rc::new(Answers(self.legacy(call)));
            return settled(commands.answer(&command, options(retry), authority, effects).await?);
        }
        let shown = command.presentation_revision.is_some();
        let guard = shown.then(|| self.shown_answer(command.clone(), call.clone()));
        self.legacy(call).answer_durable(&command, guard).await?;
        Ok(Receipt {
            request_id: Some(command.request_id),
            ..Receipt::new(command.run_id, now_iso())
        })
    }

    /// Under the run's writer lease: the credential as it is now, then the request as it is now
    /// against the revision the caller was shown (#474).
    fn shown_answer(&self, command: OperatorAnswerCommand, call: MethodContext) -> AnswerGuard {
        let composition = self.composition.clone();
        AnswerGuard {
            command_id: None,
            before_answer: Some(Rc::new(move |request, _| {
                let (composition, command, call) = (composition.clone(), command.clone(), call.clone());
                Box::pin(async move {
                    composition.current(&call, "operator.answer").await?;
                    assert_presentation(&command, &request)
                })
            })),
        }
    }

    async fn reconcile_admission(
        &self,
        admissions: &AdmissionRetryModel,
        operation_id: &str,
        authorities: &dyn AdmissionAuthorities,
        call: MethodContext,
    ) -> Result<Admitted> {
        // Refused before the effectful reconcile: its result contract has no checkpoint variant.
        admissions.refuse_checkpoint_receipt(operation_id, authorities).await?;
        let fence = new_admission_fence(self.maintenance.as_ref());
        let receipt = admissions.reconcile(operation_id, authorities, &fence, None).await?;
        let response = Admitted::parse(&to_value(&receipt))?;
        let Admitted::Resolved(resolved) = &response else {
            return Ok(response);
        };
        let AdmittedResolvedResult::Request(Request::Accepted(accepted)) = &resolved.result else {
            return Ok(response);
        };
        let Some((requests, authority)) = &self.requests else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "Request execution reconciliation is unavailable",
            ));
        };
        let execution_authority = call.execution_resume_authority.clone();
        let authority = authority(call).await?;
        let settled = requests
            .reconcile(&accepted.admission_id, authority, execution_authority)
            .await?;
        match settled {
            SubmissionResult::Accepted { run_id, request_id, .. }
                if run_id == accepted.run_id && request_id == accepted.request_id =>
            {
                Ok(response)
            }
            _ => Err(OrreryError::new(
                ErrorCode::RunState,
                "Request admission could not be verified",
            )),
        }
    }
}

/// The operator's methods, as far as the table has them.
struct Mutations {
    sources: Rc<OperatorMutationSources>,
    table: MethodTable,
}

/// The schema of what a method answers.
fn result_of(method: &str) -> Schema {
    OPERATOR_MUTATION_CONTRACTS
        .get(&format!("{method}/result"))
        .unwrap_or_else(|| panic!("no schema for the result of '{method}'"))
}

impl Mutations {
    /// `action` runs with the credential as it is now, against the store the caller named, and what it
    /// answers is given to a caller that may still call the method.
    fn add<P, R, F, Fut>(&mut self, name: &'static str, action: F)
    where
        P: DeserializeOwned + 'static,
        R: Serialize + 'static,
        F: Fn(P, MethodContext) -> Fut + 'static,
        Fut: Future<Output = Result<R>> + 'static,
    {
        let (sources, action, result) = (self.sources.clone(), Rc::new(action), result_of(name));
        let params = params_of(&OPERATOR_MUTATION_CONTRACTS, name);
        let method = Method::json(&params, move |raw, invocation| {
            let (sources, action, result) = (sources.clone(), action.clone(), result.clone());
            async move {
                let composition = &sources.composition;
                let current = composition.current(&invocation, name).await?;
                if raw.get("target") != Some(&to_value(&sources.identity)) {
                    let message = "Target changed; discover the deployment again";
                    return Err(OrreryError::new(ErrorCode::RunState, message));
                }
                let params = from_value(raw).map_err(OrreryError::foreign)?;
                let answered = action(params, current).await?;
                composition.current(&invocation, name).await?;
                result.parse(&to_value(&answered))
            }
        });
        self.table.insert(name.to_owned(), method);
    }

    fn add_admissions(&mut self) {
        let sources = &self.sources;
        let Some((admissions, authorities)) = sources.admissions.clone().filter(|_| sources.control) else {
            return;
        };
        if let Some((requests, authority)) = sources.requests.clone().filter(|(model, _)| model.can_submit_retry()) {
            let own = sources.clone();
            self.add(
                "operator.submitRequest",
                move |params: Keyed<SubmissionCommand>, call| {
                    let (own, requests, authority) = (own.clone(), requests.clone(), authority.clone());
                    async move {
                        let authority = authority(call.clone()).await?;
                        let command = SubmissionCommand {
                            coordinator: own.coordinator(&call)?,
                            ..params.command
                        };
                        requests.submit_retry(command, authority, params.retry).await
                    }
                },
            );
        }
        let (own, model, caller) = (self.sources.clone(), admissions.clone(), authorities.clone());
        self.add(
            "operator.admitRun",
            move |params: Keyed<DirectAdmissionCommand>, call| {
                let (own, model, caller) = (own.clone(), model.clone(), caller.clone());
                async move {
                    let authorities = caller(call.clone()).await?;
                    let command = DirectAdmissionCommand {
                        coordinator: own.coordinator(&call)?,
                        ..params.command
                    };
                    model
                        .admit_retry(&command, params.retry, authorities.direct().await?)
                        .await
                }
            },
        );
        let (model, caller) = (admissions.clone(), authorities.clone());
        self.add("operator.admission", move |params: Lookup, call| {
            let (model, caller) = (model.clone(), caller.clone());
            async move {
                let authorities = caller(call).await?;
                model
                    .refuse_checkpoint_receipt(&params.operation_id, &*authorities)
                    .await?;
                model.inspect(&params.operation_id, &*authorities).await
            }
        });
        let own = self.sources.clone();
        self.add("operator.reconcileAdmission", move |params: Lookup, call| {
            let (own, model, caller) = (own.clone(), admissions.clone(), authorities.clone());
            async move {
                let authorities = caller(call.clone()).await?;
                own.reconcile_admission(&model, &params.operation_id, &*authorities, call)
                    .await
            }
        });
    }

    fn add_commands(&mut self) {
        if !self.sources.control {
            return;
        }
        let own = self.sources.clone();
        self.add("operator.cancel", move |params, call| {
            let own = own.clone();
            async move { own.cancel(params, call).await }
        });
        if self.sources.reads {
            let own = self.sources.clone();
            self.add("operator.answer", move |params, call| {
                let own = own.clone();
                async move { own.answer(params, call).await }
            });
        }
        let Some((commands, authority)) = self.sources.commands.clone() else {
            return;
        };
        self.add(
            "operator.commandStatus",
            move |params: OperatorCommandStatusParams, call| {
                let (commands, authority) = (commands.clone(), authority.clone());
                async move {
                    let (kind, permission) = match params.command {
                        OperatorCommandStatusParamsCommand::Answer => {
                            (OperatorCommandKind::Answer, Permission::InputsAnswer)
                        }
                        OperatorCommandStatusParamsCommand::Cancel => {
                            (OperatorCommandKind::Cancel, Permission::RunsControl)
                        }
                    };
                    let authority = authority(call, permission).await?;
                    let found = commands.status(kind, &params.idempotency_key, &*authority).await?;
                    let as_of = JsonObject::from_iter([("asOf".to_owned(), Json::from(now_iso()))]);
                    Ok(merged(to_value(&found), Some(&as_of)))
                }
            },
        );
    }

    fn add_continuations(&mut self) {
        let Some((continuations, access)) = self.sources.continuations.clone() else {
            return;
        };
        let (model, caller) = (continuations.clone(), access.clone());
        self.add("operator.continuation", move |params: ContinuationLookup, call| {
            let (model, caller) = (model.clone(), caller.clone());
            async move { model.inspect(&params.continuation_id, caller(call).await?).await }
        });
        if !self.sources.control {
            return;
        }
        let (model, caller) = (continuations.clone(), access.clone());
        self.add(
            "operator.continueRun",
            move |params: Keyed<ContinuationCommand>, call| {
                let (model, caller) = (model.clone(), caller.clone());
                async move { model.admit(params.command, params.retry, caller(call).await?).await }
            },
        );
        self.add(
            "operator.reconcileContinuation",
            move |params: ContinuationLookup, call| {
                let (model, caller) = (continuations.clone(), access.clone());
                async move { model.reconcile(&params.continuation_id, caller(call).await?).await }
            },
        );
    }

    fn add_revisions(&mut self) {
        let Some(revisions) = self.sources.revisions.clone().filter(|_| self.sources.control) else {
            return;
        };
        self.add("operator.revise", move |params: Keyed<RevisionCommand>, call| {
            let revisions = revisions.clone();
            async move {
                let RevisionInputs { service, access } = revisions(call).await?;
                let authority = Rc::new(RevisionAuthority(access));
                service.submit(&params.command, params.retry, authority).await
            }
        });
    }
}

/// `createOperatorMutationMethods`: none without the sources, which need the daemon's identity and its
/// operator reads.
pub fn operator_mutation_methods(sources: Option<OperatorMutationSources>) -> MethodTable {
    let Some(sources) = sources else {
        return MethodTable::new();
    };
    let mut mutations = Mutations {
        sources: Rc::new(sources),
        table: MethodTable::new(),
    };
    mutations.add_admissions();
    mutations.add_commands();
    mutations.add_continuations();
    mutations.add_revisions();
    mutations.table
}
