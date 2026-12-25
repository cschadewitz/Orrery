//! The operator's live session methods (2.86, #1887; incubating flag `coordinator`), from
//! packages/daemon/src/operator-sessions.ts: `operator.liveSession` and `operator.controlSession`,
//! over the guarded `runs.liveSession` and `runs.controlSession` (#1144, #1181, #1174).
//!
//! Like `operator.cancel` and `operator.answer` (operator_mutations.rs), each refreshes the caller's
//! credential, checks the operator target, and then calls the installed guarded run methods as that
//! caller, so the current grant and the caller's sight of the exact run decide. Nothing here reads the
//! session or the run's state before the guarded read has allowed the run.
//!
//! Truth over convenience: a message the step cannot take is answered `not-deliverable` with the reason
//! and what does work instead; a steer is `steered` only when the route confirmed it; a route that did
//! not say is `unknown`. The run's log records the control with the approver (the verified actor) and
//! the route, never the words (`orrery_run::live_sessions`).
//!
//! Authority: the guarded run methods run with the scope and permissions the call was bound with; a
//! grant changed before dispatch (say, during the live-session read) is refused there, before the
//! session is touched. A grant changed after dispatch withholds the result with `details.dispatched`
//! ([`dispatched_then_refused`]): the control may have reached the session, so it is not a refusal.

use std::rc::Rc;

use orrery_auth::audit::AuditTransport;
use orrery_auth::errors::auth_required;
use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_auth::{bind_principal, principal_of};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::date::now_iso;
use orrery_js::json::to_value;
use orrery_model::AgentSessionControlledRoute;
use orrery_model::features::feature_enabled;
use orrery_protocol::generated::live_sessions::LiveSessionControlParamSteer;
use orrery_protocol::generated::operator_sessions::{
    OPERATOR_CONTROL_SESSION_METHOD, OPERATOR_CONTROL_SESSION_PARAMS_SCHEMA, OPERATOR_CONTROL_SESSION_RESULT_SCHEMA,
    OPERATOR_LIVE_SESSION_METHOD, OPERATOR_LIVE_SESSION_PARAMS_SCHEMA, OPERATOR_LIVE_SESSION_RESULT_SCHEMA,
};
use orrery_protocol::{
    LiveSessionControlKind, LiveSessionControlParam, OperatorControlSessionParams, OperatorControlSessionResult,
    OperatorLiveSessionParams, OperatorLiveSessionResult, OperatorTarget, ProtocolFault, ProtocolOnlyErrorCode,
    RunsControlSessionParams, RunsControlSessionResult, RunsLiveSessionResult, SessionDelivery, SessionDeliveryUnknown,
    SessionNotDeliverable, SessionNotDeliverableReason,
};
use orrery_schema::Parse as _;

use crate::control::ControlModel;
use crate::faults::{fault, recast, refused};
use crate::operator_mutations::OperatorMutationComposition;

/// The longest record a result carries, in UTF-16 units.
const RECORD_LIMIT: isize = 400;

/// The caller's authority changed after its control was handed to the session: the outcome is withheld,
/// and the answer says the control was dispatched and may have taken effect, so it cannot be read as
/// "nothing happened" (a refusal before dispatch is the plain auth error).
pub fn dispatched_then_refused(code: ProtocolOnlyErrorCode) -> OrreryError {
    fault(
        code,
        "the control was dispatched to the step's session before the caller's authority changed; it may have taken \
         effect, and its outcome is withheld",
        json!({ "dispatched": true, "outcome": "unknown" }),
    )
}

/// `error`'s code, when it refuses the caller's authority.
fn authority_code(error: &OrreryError) -> Option<ProtocolOnlyErrorCode> {
    use ProtocolOnlyErrorCode::{AuthForbidden, AuthInvalid, AuthRequired};
    let code = ProtocolFault::of(error)?.code;
    matches!(code, AuthRequired | AuthInvalid | AuthForbidden).then_some(code)
}

/// What the methods are made of. They need the daemon's identity, its operator reads and its control
/// model; whoever has not got one of these passes no sources.
#[derive(Clone)]
pub struct OperatorSessionSources {
    pub composition: Rc<dyn OperatorMutationComposition>,
    pub identity: OperatorTarget,
    pub control: Rc<ControlModel>,
}

/// The step and the control that a call of `operator.controlSession` names, for its answers.
struct Wanted {
    run_id: String,
    step_run_id: String,
    kind: LiveSessionControlKind,
}

impl Wanted {
    fn answer(&self, applied: bool, as_of: String) -> OperatorControlSessionResult {
        OperatorControlSessionResult::new(self.run_id.clone(), self.step_run_id.clone(), self.kind, applied, as_of)
    }

    fn not_delivered(&self, delivery: SessionNotDeliverable, session_id: Option<String>) -> Result<Json> {
        controlled(&OperatorControlSessionResult {
            session_id,
            delivery: Some(SessionDelivery::NotDeliverable(delivery)),
            ..self.answer(false, now_iso())
        })
    }
}

fn controlled(result: &OperatorControlSessionResult) -> Result<Json> {
    Ok(OPERATOR_CONTROL_SESSION_RESULT_SCHEMA.parse(&to_value(result))?)
}

impl OperatorSessionSources {
    fn same_target(&self, target: &OperatorTarget) -> Result<()> {
        if *target != self.identity {
            let message = "Target changed; discover the deployment again";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        }
        Ok(())
    }

    /// The step's live session as the guarded read answers it for this caller.
    async fn read_live(&self, run_id: &str, step_run_id: &str, call: &MethodContext) -> Result<RunsLiveSessionResult> {
        let params = json!({ "runId": run_id, "stepRunId": step_run_id });
        let live = self
            .composition
            .invoke_legacy("runs.liveSession", params, call.clone())
            .await?;
        Ok(RunsLiveSessionResult::parse(&live)?)
    }

    async fn live_session(&self, params: OperatorLiveSessionParams, invocation: MethodContext) -> Result<Json> {
        let composition = &self.composition;
        let call = composition.current(&invocation, OPERATOR_LIVE_SESSION_METHOD).await?;
        self.same_target(&params.target)?;
        let live = self.read_live(&params.run_id, &params.step_run_id, &call).await?;
        let absent = match live.session {
            Some(_) => None,
            None => Some(
                self.control
                    .session_absence(&params.run_id, &params.step_run_id)
                    .await?,
            ),
        };
        composition.current(&invocation, OPERATOR_LIVE_SESSION_METHOD).await?;
        let result = OperatorLiveSessionResult {
            run_id: params.run_id,
            step_run_id: params.step_run_id,
            session: live.session,
            absent,
            as_of: live.as_of,
        };
        Ok(OPERATOR_LIVE_SESSION_RESULT_SCHEMA.parse(&to_value(&result))?)
    }

    async fn control_session(&self, params: OperatorControlSessionParams, invocation: MethodContext) -> Result<Json> {
        let composition = &self.composition;
        let call = composition
            .current(&invocation, OPERATOR_CONTROL_SESSION_METHOD)
            .await?;
        self.same_target(&params.target)?;
        let control: LiveSessionControlParam = match (params.text, &params.control) {
            (Some(text), _) => LiveSessionControlParamSteer { text }.into(),
            (None, Some(setting)) => recast(setting)?,
            // The schema of the parameters takes exactly one of the two.
            (None, None) => return Err(refused("give exactly one of text or control")),
        };
        let wanted = Wanted {
            run_id: params.run_id,
            step_run_id: params.step_run_id,
            kind: recast(&control.kind())?,
        };
        let live = self.read_live(&wanted.run_id, &wanted.step_run_id, &call).await?;
        let Some(session) = live.session else {
            let absent = self
                .control
                .session_absence(&wanted.run_id, &wanted.step_run_id)
                .await?;
            return wanted.not_delivered(absent, None);
        };
        if params.session_id.is_some_and(|named| named != session.session_id) {
            let changed = SessionNotDeliverable::new(
                SessionNotDeliverableReason::SessionChanged,
                "the step holds a different session from the one named; read it again with get_agent_session"
                    .to_owned(),
            );
            return wanted.not_delivered(changed, Some(session.session_id));
        }
        if !session.kinds.contains(&wanted.kind) {
            let message = if wanted.kind == LiveSessionControlKind::Steer {
                "the step's agent session takes no live message".to_owned()
            } else {
                format!("the step's agent session does not take {}", wanted.kind)
            };
            let unsupported = SessionNotDeliverable::new(SessionNotDeliverableReason::NotSupported, message);
            return wanted.not_delivered(unsupported, Some(session.session_id));
        }
        // The approver is the verified caller; the route says it came through the operator, or the
        // coordinator's gateway on its approver's authority. Both go in the run's log; the words do not.
        let binding = principal_of(&call).ok_or_else(auth_required)?;
        let route = if binding.meta.transport == AuditTransport::Coordinator {
            AgentSessionControlledRoute::Coordinator
        } else {
            AgentSessionControlledRoute::Operator
        };
        let mut routed = call.clone();
        routed.live_control_route = Some(route);
        let command = RunsControlSessionParams {
            run_id: wanted.run_id.clone(),
            step_run_id: wanted.step_run_id.clone(),
            session_id: session.session_id.clone(),
            control,
        };
        let applied = composition
            .invoke_legacy(
                "runs.controlSession",
                to_value(&command),
                bind_principal(&routed, binding.principal.clone(), binding.meta.clone()),
            )
            .await?;
        let applied = RunsControlSessionResult::parse(&applied)?;
        // #1888: the step's live delivery refused the words, so nothing was sent or held. An answer,
        // like any other undeliverable message, never an error.
        if let Some(SessionDelivery::NotDeliverable(delivery)) = applied.delivery {
            composition
                .current(&invocation, OPERATOR_CONTROL_SESSION_METHOD)
                .await?;
            return wanted.not_delivered(delivery, Some(session.session_id));
        }
        // The control has been dispatched. A grant changed while it ran withholds its result, but must
        // not read as a refusal: the steer or setting may already have reached the session.
        composition
            .current(&invocation, OPERATOR_CONTROL_SESSION_METHOD)
            .await
            .map_err(|error| authority_code(&error).map_or(error, dispatched_then_refused))?;
        // A steer whose route said nothing is `unknown`, never `steered`.
        let steered = wanted.kind == LiveSessionControlKind::Steer;
        let delivery = steered.then(|| {
            applied
                .delivery
                .unwrap_or(SessionDelivery::Unknown(SessionDeliveryUnknown {}))
        });
        controlled(&OperatorControlSessionResult {
            session_id: Some(session.session_id),
            record: Some(orrery_js::string::slice(&applied.record, 0, Some(RECORD_LIMIT))),
            delivery,
            ..wanted.answer(true, applied.as_of)
        })
    }
}

/// `createOperatorSessionMethods`: none without the sources, or while the flag is off. Like
/// `runs.liveSession` itself they are never on a `--read-only` daemon, which has no control model.
pub fn operator_session_methods(sources: Option<OperatorSessionSources>) -> MethodTable {
    let mut table = MethodTable::new();
    let Some(sources) = sources.filter(|_| feature_enabled("coordinator")) else {
        return table;
    };
    let sources = Rc::new(sources);
    let own = sources.clone();
    table.insert(
        OPERATOR_LIVE_SESSION_METHOD.to_owned(),
        Method::new(&OPERATOR_LIVE_SESSION_PARAMS_SCHEMA, move |params, invocation| {
            let own = own.clone();
            async move { own.live_session(params, invocation).await }
        }),
    );
    table.insert(
        OPERATOR_CONTROL_SESSION_METHOD.to_owned(),
        Method::new(&OPERATOR_CONTROL_SESSION_PARAMS_SCHEMA, move |params, invocation| {
            let own = sources.clone();
            async move { own.control_session(params, invocation).await }
        }),
    );
    table
}
