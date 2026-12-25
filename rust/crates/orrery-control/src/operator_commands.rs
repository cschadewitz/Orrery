//! Keyed operator answer and cancel (#474): `operator.answer` and `operator.cancel` with a retry
//! key, claimed in the shared admission retry journal under the kinds `input.answer` and
//! `run.cancel`, and looked up by that key through `operator.commandStatus`. From
//! packages/daemon/src/operator-commands.ts.
//!
//! The journal is the receipt. A claim is bound to its run before any effect, so a crash after
//! binding is recovered by the next submission under the same key, never by answering or cancelling
//! a second time on inference:
//!
//! - An answer finds its own `human.answered` by the `commandId` it recorded (the claim's operation
//!   id). Found: the receipt is `recorded`. Not found and the request still waits: the answer is
//!   applied again, with every check. Answered by anything else: the ordinary `INPUT_ANSWERED`
//!   refusal, every time.
//! - A cancel finds its own `run.cancelled` by the `commandId` it recorded, written with the event
//!   under the run's lease (or carried by the live context it aborted to the event its interpreter
//!   writes). Found: the receipt is `cancelled`, and nothing is cancelled again. Not found and the
//!   run has not ended: this operation's cancellation never took effect on the run (a parked run's
//!   marker is the effect; a live run's abort does not outlive its process and, within it, a second
//!   abort does nothing), so it is applied, with every check. Not found and the run has ended: the
//!   outcome of the interrupted attempt cannot be read from the log, so the receipt is `unknown`,
//!   never an inferred `ended` or `cancelled`. Only a first attempt that found the run already ended
//!   says `ended`.
//!
//! Effects go through the installed, guarded methods with the invocation's current credential; this
//! model holds no authority of its own and no effect outside a call under the same key.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_base::{AsyncLocal, ErrorCode, Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::util::hash::sha256;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryLookup, RetryOperation, RetryOperationKind, RetryOptions,
    RetryResult,
};
use orrery_model::{HumanInputRequest, OrreryEvent, OrreryEventPayload, RunState};
use orrery_protocol::errors::ProtocolOnlyErrorCode as Code;
use orrery_protocol::{OperatorCommandOutcome, OperatorCommandOutcomeOutcome as Outcome};
use orrery_run::orchestrator::{AnswerGuard, CancelGuard};
use orrery_schema::Parse;

use crate::control::is_finished;
use crate::faults::fault;
use crate::generated::operator_commands::Binding;
pub use crate::generated::operator_commands::{OperatorAnswerCommand, OperatorCancelCommand};

#[async_trait(?Send)]
pub trait OperatorCommandEffects {
    /// The guarded durable answer. `guard` is passed through to the run's writer lease.
    async fn answer(&self, command: &OperatorAnswerCommand, guard: AnswerGuard) -> Result<()>;
    /// The guarded cancel. `guard` is passed through to the run's lease or live context.
    async fn cancel(&self, command: &OperatorCancelCommand, guard: CancelGuard) -> Result<()>;
}

#[async_trait(?Send)]
pub trait OperatorCommandRuns {
    async fn get_state(&self, run_id: &str) -> Result<RunState>;
    /// The run's public log, where an answer's or a cancel's `commandId` is recorded.
    async fn events(&self, run_id: &str) -> Result<Vec<OrreryEvent>>;
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Operator command is unavailable")
}

/// The revision of a pending input as it was asked (#474): its identity and when it was asked.
///
/// A request asked again (with the same id or not) has a new `requestedAt`, so a revision shown
/// before names a question that is no longer the one that waits. It is made only of fields that the
/// public and the protected projections share, so `inputs.list`, `operator.page` and the writer
/// agree.
pub fn presentation_revision(request: &HumanInputRequest) -> String {
    let identity = json!([
        "presentation-v1",
        request.run_id,
        request.step_run_id,
        request.id,
        request.kind,
        request.requested_at,
    ]);
    let digest = sha256(&stringify(&identity));
    format!("pr1_{}", &digest[..40])
}

/// Refuse an answer to a request that is not the one its revision names.
pub fn assert_presentation(command: &OperatorAnswerCommand, request: &HumanInputRequest) -> Result<()> {
    let shown = command.presentation_revision.as_ref();
    if shown.is_none_or(|shown| *shown == presentation_revision(request)) {
        return Ok(());
    }
    Err(fault(
        Code::InputStale,
        "The input changed after it was shown; read it again before answering",
        json!({ "runId": command.run_id, "requestId": command.request_id }),
    ))
}

type Effects = AsyncLocal<Rc<dyn OperatorCommandEffects>>;

/// What both operations share.
struct Commands {
    runs: Rc<dyn OperatorCommandRuns>,
    effects: Effects,
}

impl Commands {
    /// A generic reconciliation (`admissions.reconcile`) has no effects: it never applies these.
    fn effects(&self) -> Result<Rc<dyn OperatorCommandEffects>> {
        self.effects
            .get()
            .map(|effects| (*effects).clone())
            .ok_or_else(unavailable)
    }

    async fn status(&self, run_id: &str) -> Result<(String, bool)> {
        let state = self.runs.get_state(run_id).await?;
        Ok((state.run.status.to_string(), is_finished(&state)))
    }
}

async fn bound(context: &dyn RetryContext, fresh: bool, binding: Binding) -> Result<()> {
    if fresh {
        context
            .bind(to_value(&binding).as_object().cloned().unwrap_or_default())
            .await?;
    }
    let stored = context.read_binding().await?.map(Json::Object).unwrap_or_default();
    match Binding::parse(&stored) {
        Ok(stored) if stored == binding => Ok(()),
        _ => Err(unavailable()),
    }
}

fn read<T: serde::de::DeserializeOwned>(command: Json) -> Result<T> {
    from_value(command).map_err(OrreryError::foreign)
}

struct AnswerOperation(Rc<Commands>);

impl AnswerOperation {
    async fn apply(&self, command: Json, context: Rc<dyn RetryContext>, fresh: bool) -> Result<Json> {
        let command: OperatorAnswerCommand = read(command)?;
        let effects = self.0.effects()?;
        let binding = Binding {
            request_id: Some(command.request_id.clone()),
            ..Binding::new(command.run_id.clone())
        };
        bound(&*context, fresh, binding).await?;
        if !self.is_answered_by(&command, context.operation_id()).await? {
            context.reauthorize().await?;
            // Under the run's writer lease, right before the answer is appended: a revoked
            // credential, or a question asked again since it was shown, is refused here, with no
            // effect.
            let before_answer = {
                let (command, context) = (command.clone(), context.clone());
                move |request: HumanInputRequest, _: RunState| -> LocalBoxFuture<'static, Result<()>> {
                    let (command, context) = (command.clone(), context.clone());
                    Box::pin(async move {
                        context.reauthorize().await?;
                        assert_presentation(&command, &request)
                    })
                }
            };
            let guard = AnswerGuard {
                command_id: Some(context.operation_id().to_owned()),
                before_answer: Some(Rc::new(before_answer)),
            };
            effects.answer(&command, guard).await?;
        }
        Ok(to_value(&OperatorCommandOutcome {
            request_id: Some(command.request_id),
            ..OperatorCommandOutcome::new(command.run_id, Outcome::Recorded)
        }))
    }

    async fn is_answered_by(&self, command: &OperatorAnswerCommand, command_id: &str) -> Result<bool> {
        let events = self.0.runs.events(&command.run_id).await?;
        Ok(events.iter().any(|event| match &event.payload {
            OrreryEventPayload::HumanAnswered(answered) => {
                answered.request_id == command.request_id && answered.command_id.as_deref() == Some(command_id)
            }
            _ => false,
        }))
    }
}

#[async_trait(?Send)]
impl RetryOperation for AnswerOperation {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::InputAnswer
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        match OperatorAnswerCommand::parse(command) {
            Ok(command) => Ok(to_value(&command)),
            Err(_) => Err(OrreryError::new(
                ErrorCode::WorkflowInputInvalid,
                "Invalid answer command",
            )),
        }
    }

    fn validates_fresh(&self) -> bool {
        true
    }

    /// Effect-free: a refusal here publishes no claim, so the key is not spent on it.
    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let command: OperatorAnswerCommand = read(command)?;
        let state = self.0.runs.get_state(&command.run_id).await?;
        let waiting = state.human_inputs.get(&command.request_id);
        let exact =
            waiting.filter(|request| request.run_id == command.run_id && request.step_run_id == command.step_run_id);
        let Some(request) = exact else {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "The exact decision is no longer available",
            ));
        };
        if request.answer.is_some() || request.answered_at.is_some() {
            return Err(fault(
                Code::InputAnswered,
                format!("'{}' was already answered", command.request_id),
                json!({ "requestId": command.request_id, "runId": command.run_id }),
            ));
        }
        assert_presentation(&command, request)
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.apply(command, context, true).await
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.apply(command, context, false).await
    }
}

struct CancelOperation(Rc<Commands>);

impl CancelOperation {
    async fn apply(&self, command: Json, context: Rc<dyn RetryContext>, fresh: bool) -> Result<Json> {
        let command: OperatorCancelCommand = read(command)?;
        let effects = self.0.effects()?;
        bound(&*context, fresh, Binding::new(command.run_id.clone())).await?;
        let run_id = &command.run_id;
        let outcome = |outcome, status: &str| {
            to_value(&OperatorCommandOutcome {
                status: Some(status.to_owned()),
                ..OperatorCommandOutcome::new(run_id.clone(), outcome)
            })
        };
        // Ended without this operation's marker: only a first attempt, which has done nothing yet,
        // may say that the run had already ended. After an interrupted attempt that cannot be told
        // apart.
        let ended = if fresh { Outcome::Ended } else { Outcome::Unknown };
        if self.is_cancelled_by(run_id, context.operation_id()).await? {
            return Ok(outcome(Outcome::Cancelled, "cancelled"));
        }
        let (before, finished) = self.0.status(run_id).await?;
        if finished {
            return Ok(outcome(ended, &before));
        }
        context.reauthorize().await?;
        // At the point of change: under the run's lease before `run.cancelled` is appended, or
        // before a live run's abort. A revoked credential is refused here, with no effect.
        let before_cancel = {
            let context = context.clone();
            move || -> LocalBoxFuture<'static, Result<()>> {
                let context = context.clone();
                Box::pin(async move { context.reauthorize().await })
            }
        };
        let guard = CancelGuard {
            command_id: Some(context.operation_id().to_owned()),
            before_cancel: Some(Rc::new(before_cancel)),
        };
        effects.cancel(&command, guard).await?;
        if self.is_cancelled_by(run_id, context.operation_id()).await? {
            return Ok(outcome(Outcome::Cancelled, "cancelled"));
        }
        let (after, finished) = self.0.status(run_id).await?;
        Ok(outcome(if finished { ended } else { Outcome::Requested }, &after))
    }

    async fn is_cancelled_by(&self, run_id: &str, command_id: &str) -> Result<bool> {
        let events = self.0.runs.events(run_id).await?;
        Ok(events.iter().any(|event| match &event.payload {
            OrreryEventPayload::RunCancelled(cancelled) => cancelled.command_id.as_deref() == Some(command_id),
            _ => false,
        }))
    }
}

#[async_trait(?Send)]
impl RetryOperation for CancelOperation {
    fn kind(&self) -> RetryOperationKind {
        RetryOperationKind::RunCancel
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        match OperatorCancelCommand::parse(command) {
            Ok(command) => Ok(to_value(&command)),
            Err(_) => Err(OrreryError::new(
                ErrorCode::WorkflowInputInvalid,
                "Invalid cancel command",
            )),
        }
    }

    fn validates_fresh(&self) -> bool {
        true
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        let command: OperatorCancelCommand = read(command)?;
        self.0.runs.get_state(&command.run_id).await.map(drop)
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.apply(command, context, true).await
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        self.apply(command, context, false).await
    }
}

/// Which command `operator.commandStatus` asks about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperatorCommandKind {
    Answer,
    Cancel,
}

pub struct OperatorCommandModel {
    claims: Rc<RegisteredRetryClaims>,
    commands: Rc<Commands>,
    answers: Rc<dyn RetryOperation>,
    cancels: Rc<dyn RetryOperation>,
}

impl OperatorCommandModel {
    pub fn new(claims: Rc<RegisteredRetryClaims>, runs: Rc<dyn OperatorCommandRuns>) -> Result<Self> {
        let commands = Rc::new(Commands {
            runs,
            effects: AsyncLocal::new(),
        });
        let answers = claims.register(Rc::new(AnswerOperation(commands.clone())), None)?;
        let cancels = claims.register(Rc::new(CancelOperation(commands.clone())), None)?;
        Ok(OperatorCommandModel {
            claims,
            commands,
            answers,
            cancels,
        })
    }

    async fn execute(
        &self,
        operation: &Rc<dyn RetryOperation>,
        command: Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
        effects: Rc<dyn OperatorCommandEffects>,
    ) -> Result<RetryResult<OperatorCommandOutcome>> {
        let executed = self.claims.execute(operation.clone(), command, retry, authority);
        self.commands
            .effects
            .run(Rc::new(effects), executed)
            .await?
            .try_map(read)
    }

    pub async fn answer(
        &self,
        command: &OperatorAnswerCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
        effects: Rc<dyn OperatorCommandEffects>,
    ) -> Result<RetryResult<OperatorCommandOutcome>> {
        self.execute(&self.answers, to_value(command), retry, authority, effects)
            .await
    }

    pub async fn cancel(
        &self,
        command: &OperatorCancelCommand,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
        effects: Rc<dyn OperatorCommandEffects>,
    ) -> Result<RetryResult<OperatorCommandOutcome>> {
        self.execute(&self.cancels, to_value(command), retry, authority, effects)
            .await
    }

    /// A keyed command's receipt by its key, or `Absent` (a fact about this moment only). It only
    /// reads: it never claims, publishes, repairs or recovers anything, and never applies the
    /// command.
    pub async fn status(
        &self,
        command: OperatorCommandKind,
        idempotency_key: &str,
        authority: &dyn RetryAuthority,
    ) -> Result<RetryLookup<OperatorCommandOutcome>> {
        let kind = match command {
            OperatorCommandKind::Answer => RetryOperationKind::InputAnswer,
            OperatorCommandKind::Cancel => RetryOperationKind::RunCancel,
        };
        Ok(match self.claims.find(kind, idempotency_key, authority).await? {
            RetryLookup::Absent => RetryLookup::Absent,
            RetryLookup::Found(found) => RetryLookup::Found(found.try_map(read)?),
        })
    }
}
