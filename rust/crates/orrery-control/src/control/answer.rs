//! Answering a gate, a question or a permission ask.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use orrery_auth::errors::auth_forbidden;
use orrery_auth::method::{OperatorDecisionKind, OperatorDecisionTarget};
use orrery_base::{ErrorCode, JsonObject, LocalBoxFuture, OrreryError, Result, Work, json};
use orrery_guards::permissions::{RecordAlwaysOptions, RecordAlwaysResult, record_always_decision};
use orrery_model::elicitation::elicitation_of;
use orrery_model::{HumanInputRequest, HumanInputRequestKind, MutationActor, RunState, RunStatus};
use orrery_protocol::{
    ConfigDocument, InputsAnswerParams, InputsAnswerResult, PermissionRecordView, PermissionRecordViewRefused,
};
use orrery_run::live_input::{LiveAnswer, LiveAnswerAuthority};
use orrery_run::orchestrator::{AfterAnswer, AnswerGuard, AnswerInput, OrchestratorControl};

use super::{ControlModel, Inner, leased, refuse_if_leased_elsewhere};
use crate::execution_runtime::narrowed_for;
use crate::faults::{code_of, fault, recast};
use crate::live_target::target_from_wire;
use orrery_protocol::errors::ProtocolOnlyErrorCode as Code;

/// How a caller of [`answer_and_resume`] drives the run on. `orrery answer` passes
/// `ProgramService`'s, which also settles the Request of a finished program run.
pub type ResumeWith = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<RunState>>>;

pub struct AnswerAndResume {
    pub actor: Option<MutationActor>,
    pub request_id: String,
    /// An option's id, or the text for a question that offers none.
    pub answer: String,
    /// Recorded on `human.answered` (#238). The run does not branch on it.
    pub note: Option<String>,
    /// Narrows the search to one run and its descendants.
    pub run_id: Option<String>,
    /// Drive the run afterwards, and return once it is parked again or finished.
    pub resume: bool,
    pub resume_with: Option<ResumeWith>,
    /// Runs under the lease once the answer is recorded, before the run goes on.
    pub after_answer: Option<AfterAnswer>,
    pub guard: Option<AnswerGuard>,
}

impl AnswerAndResume {
    pub fn new(request_id: impl Into<String>, answer: impl Into<String>) -> Self {
        AnswerAndResume {
            actor: None,
            request_id: request_id.into(),
            answer: answer.into(),
            note: None,
            run_id: None,
            resume: true,
            resume_with: None,
            after_answer: None,
            guard: None,
        }
    }
}

pub struct AnswerAndResumeResult {
    pub request: HumanInputRequest,
    /// The run once it stopped again. Absent when it was not resumed.
    pub state: Option<RunState>,
}

/// Who answers, and what they were shown. Nothing in it comes from the request's parameters.
#[derive(Clone, Default)]
pub struct AnswerCall {
    pub actor: Option<MutationActor>,
    pub authority: Option<Rc<dyn LiveAnswerAuthority>>,
    pub expected: Option<Rc<OperatorDecisionTarget>>,
}

fn asks_an_agents_turn(request: &HumanInputRequest) -> bool {
    let context: JsonObject = request.context.clone().into_iter().collect();
    request.kind == HumanInputRequestKind::Permission || elicitation_of(Some(&context)).is_some()
}

fn not_empty(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// Answer an open request and continue the run: `orrery answer` and `inputs.answer` both do it with
/// this.
///
/// The refusals have the protocol's codes, because a screen has to tell them apart: an answer that
/// came first hides the card, a wrong option is a fault of the client, and a lease held elsewhere is
/// another machine's business.
pub async fn answer_and_resume(
    orc: &Rc<dyn OrchestratorControl>,
    options: AnswerAndResume,
) -> Result<AnswerAndResumeResult> {
    let request_id = &options.request_id;
    let (request, state) = find_input(&**orc, request_id, options.run_id.as_deref()).await?;
    let run_id = request.run_id.clone();
    if request.answer.is_some() || request.answered_at.is_some() {
        let answer = request.answer.as_deref().unwrap_or_default();
        let mut details = json!({ "requestId": request_id, "runId": run_id });
        if let Some(answer) = &request.answer {
            details["answer"] = json!(answer);
        }
        return Err(fault(
            Code::InputAnswered,
            format!("'{request_id}' was already answered with '{answer}'"),
            details,
        ));
    }
    let ids: Vec<&str> = request.options.iter().map(|option| option.id.as_str()).collect();
    if !ids.is_empty() && !ids.contains(&options.answer.as_str()) {
        return Err(fault(
            Code::InputOptionUnknown,
            format!("'{}' is not one of: {}", options.answer, ids.join(", ")),
            json!({ "requestId": request_id, "runId": run_id, "options": ids }),
        ));
    }
    if asks_an_agents_turn(&request) {
        let message = "answer a live permission or agent question at its owning daemon with its exact identity";
        return Err(undeliverable(&**orc, &run_id, message).await?);
    }
    let status = state.run.status;
    if status != RunStatus::Paused {
        return Err(fault(
            Code::RunNotWaiting,
            format!("run {run_id} is {status}, not parked: it is not waiting for this answer"),
            json!({ "runId": run_id, "status": status }),
        ));
    }
    refuse_if_leased_elsewhere(&**orc, &run_id).await?;

    let input = AnswerInput {
        request_id: options.request_id,
        answer: options.answer,
        run_id: Some(run_id.clone()),
        note: options.note,
        after_answer: options.after_answer,
        actor: options.actor,
        guard: options.guard.unwrap_or_default(),
    };
    let request = leased(&run_id, orc.answer(input)).await?;
    // `resume` walks up to the topmost parked ancestor, so a gate answered inside a child continues
    // the whole tree.
    let state = match (options.resume, options.resume_with) {
        (false, _) => None,
        (true, Some(resume)) => Some(resume(run_id).await?),
        (true, None) => Some(orc.resume(&run_id).await?),
    };
    Ok(AnswerAndResumeResult { request, state })
}

/// Why a question that an agent's turn holds cannot be answered here.
async fn undeliverable(orc: &dyn OrchestratorControl, run_id: &str, message: &str) -> Result<OrreryError> {
    let leases = orc.list_leases().await?;
    let held = leases.iter().any(|lease| lease.run_id == run_id && !lease.lapsed);
    let state = if held { "owner-unavailable" } else { "expired" };
    Ok(OrreryError::new(ErrorCode::RunState, message).with_details(json!({ "liveInputState": state })))
}

/// The request and the state of the run that holds it. It looks through every request a run knows, so
/// "already answered" differs from "never existed".
async fn find_input(
    orc: &dyn OrchestratorControl,
    request_id: &str,
    run_id: Option<&str>,
) -> Result<(HumanInputRequest, RunState)> {
    let scope = run_id.filter(|id| !id.is_empty());
    let mut ids: VecDeque<String> = match scope {
        Some(id) => VecDeque::from([id.to_owned()]),
        None => orc.list_runs().await?.into(),
    };
    while let Some(id) = ids.pop_front() {
        let state = match orc.get_state(&id).await {
            Ok(state) => state,
            // A child its parent still points at, whose own log is gone, must not end the search.
            Err(error) if error.is(ErrorCode::RunNotFound) => continue,
            Err(error) => return Err(error),
        };
        if let Some(request) = state.human_inputs.get(request_id) {
            return Ok((request.clone(), state));
        }
        if scope.is_some() {
            ids.extend(state.steps.values().flat_map(|step| step.child_run_ids.iter().cloned()));
        }
    }
    let mut details = json!({ "requestId": request_id });
    if let Some(run_id) = run_id {
        details["runId"] = json!(run_id);
    }
    let message = format!("no human input '{request_id}' in this store");
    Err(OrreryError::new(ErrorCode::RunState, message).with_details(details))
}

fn permission_view(result: RecordAlwaysResult) -> Result<PermissionRecordView> {
    Ok(PermissionRecordView {
        rules: recast(&result.rules)?,
        added: recast(&result.added)?,
        already_present: recast(&result.already_present)?,
        file: result.file,
        agent_id: result.agent_id,
        refused: result.refused.map(|refused| PermissionRecordViewRefused {
            reason: refused.reason.as_str().to_owned(),
            detail: refused.detail,
        }),
    })
}

/// What an "always" answer wrote, once it has.
type Recorded = Rc<RefCell<Option<RecordAlwaysResult>>>;

impl Inner {
    /// Write the standing rule, and tell the clients that watch the sidecar (#266).
    async fn record(&self, grant: RecordAlwaysOptions, recorded: &Recorded) -> Result<()> {
        let result = record_always_decision(grant).await?;
        let added = !result.added.is_empty();
        *recorded.borrow_mut() = Some(result);
        self.announce(added).await
    }

    async fn announce(&self, added: bool) -> Result<()> {
        match &self.config {
            Some(config) if added => config.announce(ConfigDocument::Permissions).await,
            _ => Ok(()),
        }
    }

    async fn answer_live(
        &self,
        params: InputsAnswerParams,
        request: HumanInputRequest,
        state: RunState,
        authority: Option<Rc<dyn LiveAnswerAuthority>>,
    ) -> Result<InputsAnswerResult> {
        let Some(authority) = authority else {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "live answers require current server-bound authority",
            ));
        };
        let exact = params.live.as_ref().filter(|live| {
            live.run_id == request.run_id && live.step_run_id == request.step_run_id && live.request_id == request.id
        });
        let Some(target) = exact.map(target_from_wire) else {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "the exact live decision identity is required",
            ));
        };
        authority.authorize(&target, params.always.is_some()).await?;
        let Some(live) = self.orc.live_input() else {
            let message = "live permission callback cannot be delivered here";
            return Err(undeliverable(&*self.orc, &request.run_id, message).await?);
        };
        if !params.resume {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "a live answer delivers to the original turn; no-resume is not supported",
            ));
        }
        let grant = match &params.always {
            Some(_) => Some(self.prepare_always(&params, &request, &state).await?),
            None => None,
        };
        let recorded = Recorded::default();
        let answer = LiveAnswer {
            target,
            option_id: params.option_id.clone(),
            note: not_empty(params.note),
            standing: grant.is_some(),
        };
        let after = grant.map(|grant| -> Work<'_> {
            let recorded = recorded.clone();
            Box::new(move || Box::pin(async move { self.record(grant, &recorded).await }))
        });
        live.port().answer(answer, &*authority, after).await?;
        Ok(InputsAnswerResult {
            permission: recorded.take().map(permission_view).transpose()?,
            run: Some(self.run_view(&request.run_id).await?),
            ..InputsAnswerResult::new(request.id, request.run_id, params.option_id, self.as_of())
        })
    }

    /// The resume that follows an answer, with the authority to execute that the live inputs keep.
    async fn resume_after_answer(
        &self,
        run_id: &str,
        request_id: &str,
        actor: Option<&MutationActor>,
    ) -> Result<RunState> {
        self.resume(run_id, None).await.map_err(|error| {
            if !refused_for_authority(&error) {
                return error;
            }
            // The answer is durable whatever refused the attachment, so the refusal always says so
            // and is never the bare denial, which reads as a refused answer (#409). Only the run's
            // own principal is told that its credential was narrowed rather than gone.
            let narrowed = narrowed_for(&error, actor.map(|actor| &*actor.principal_id));
            let mut details = json!({
                "executionResumeRequired": true,
                "runId": run_id,
                "requestId": request_id,
                "answerRecorded": true,
            });
            let message = if narrowed {
                details["executionDenied"] = json!("AUTH_FORBIDDEN");
                "answer recorded; the credential running this run no longer has the grants it needs, so resume the \
                 run explicitly with one that does"
            } else {
                "answer recorded; resume the run explicitly with current launch authority"
            };
            OrreryError::new(ErrorCode::RunState, message).with_details(details)
        })
    }
}

/// Continuing was refused over who may execute the run, or see it: never over the answer itself.
fn refused_for_authority(error: &OrreryError) -> bool {
    if error.is(ErrorCode::RunState) {
        return error
            .detail("executionResumeRequired")
            .is_some_and(|value| value == true);
    }
    let code = code_of(error);
    code == "RUN_NOT_FOUND" || code.starts_with("AUTH_")
}

impl ControlModel {
    /// `inputs.answer`: record the answer and continue the run.
    ///
    /// `always` also appends the standing rule the answer justifies to the workspace's permission
    /// sidecar (ADR 0009). The result then says what was written, and `refused` that nothing could
    /// be: the answer held for this one call.
    pub async fn answer_input(&self, params: InputsAnswerParams, call: AnswerCall) -> Result<InputsAnswerResult> {
        let own = &self.0;
        let (request, state) = find_input(&*own.orc, &params.request_id, params.run_id.as_deref()).await?;
        let live = asks_an_agents_turn(&request);
        if let Some(expected) = &call.expected {
            let kind = match expected.kind {
                OperatorDecisionKind::Live => live,
                OperatorDecisionKind::Decision => request.kind == HumanInputRequestKind::Decision,
            };
            let named = request.run_id == expected.run_id
                && request.id == expected.request_id
                && request.step_run_id == expected.step_run_id;
            if !named || !kind {
                return Err(OrreryError::new(
                    ErrorCode::RunState,
                    "The exact decision is no longer available",
                ));
            }
        }
        // The coordinator never answers a permission ask (ADR 0014), whatever the action gate
        // checked before (#1885).
        let on_behalf = call.actor.as_ref().is_some_and(|actor| actor.via.is_some());
        if on_behalf && request.kind == HumanInputRequestKind::Permission {
            return Err(auth_forbidden());
        }
        if live {
            return own.answer_live(params, request, state, call.authority).await;
        }
        if params.live.is_some() {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "a durable gate has no live callback",
            ));
        }
        // A grant that could not be written must not use up the one-time answer. The gate is
        // checked again under its lease.
        let params = Rc::new(params);
        if params.always.is_some() {
            let (request, state) = find_input(&*own.orc, &params.request_id, params.run_id.as_deref()).await?;
            own.prepare_always(&params, &request, &state).await?;
        }
        let recorded = Recorded::default();
        let after_answer = params.always.is_some().then(|| own.save_grant(&params, &recorded));
        let resume_with: ResumeWith = {
            let (own, params, actor) = (own.clone(), params.clone(), call.actor.clone());
            Rc::new(move |run_id| {
                let (own, params, actor) = (own.clone(), params.clone(), actor.clone());
                Box::pin(async move {
                    let request_id = &params.request_id;
                    own.resume_after_answer(&run_id, request_id, actor.as_ref()).await
                })
            })
        };
        let AnswerAndResumeResult { request, state } = answer_and_resume(
            &own.orc,
            AnswerAndResume {
                actor: call.actor,
                run_id: not_empty(params.run_id.clone()),
                note: not_empty(params.note.clone()),
                resume: params.resume,
                resume_with: Some(resume_with),
                after_answer,
                guard: call.expected.and_then(|expected| expected.guard.clone()),
                ..AnswerAndResume::new(params.request_id.clone(), params.option_id.clone())
            },
        )
        .await?;
        let run = match state {
            Some(_) => Some(own.run_view(&request.run_id).await?),
            None => None,
        };
        let answer = request.answer.unwrap_or_else(|| params.option_id.clone());
        Ok(InputsAnswerResult {
            permission: recorded.take().map(permission_view).transpose()?,
            run,
            ..InputsAnswerResult::new(request.id, request.run_id, answer, own.as_of())
        })
    }
}

impl Inner {
    /// Write the standing rule under the answer's lease. A failure leaves the run paused, with the
    /// one-time answer in its log.
    fn save_grant(self: &Rc<Self>, params: &Rc<InputsAnswerParams>, recorded: &Recorded) -> AfterAnswer {
        let (own, params, recorded) = (self.clone(), params.clone(), recorded.clone());
        Rc::new(move |request, state| {
            let (own, params, recorded) = (own.clone(), params.clone(), recorded.clone());
            Box::pin(async move {
                let saved = async {
                    let grant = own.prepare_always(&params, &request, &state).await?;
                    record_always_decision(grant).await
                };
                let Ok(result) = saved.await else {
                    return Err(OrreryError::new(
                        ErrorCode::Internal,
                        "the one-time answer was recorded, but its standing permission could not be saved; the run \
                         remains paused",
                    )
                    .with_details(json!({
                        "runId": request.run_id,
                        "requestId": request.id,
                        "answerRecorded": true,
                    })));
                };
                let added = !result.added.is_empty();
                *recorded.borrow_mut() = Some(result);
                own.announce(added).await
            })
        })
    }
}
