//! The live session a running step holds in this process (#1144).

use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::{LiveSessionControl, SteerDelivery};
use orrery_js::json::{from_value, to_value};
use orrery_model::{MutationActor, RunStatus, StepStatus};
use orrery_protocol::{
    LiveSessionControlParam, LiveSessionView, RunsControlSessionParams, RunsControlSessionResult,
    RunsLiveSessionParams, RunsLiveSessionResult, SessionAlternative, SessionDelivery, SessionDeliveryNextPrompt,
    SessionDeliverySteered, SessionDeliveryUnknown, SessionNotDeliverable, SessionNotDeliverableReason,
};
use orrery_run::live_delivery::{LiveControlRoute, LiveRefusal};

use super::{ControlModel, is_finished, lease_of};

/// The longest message of a refusal, in UTF-16 units.
const REFUSAL_LIMIT: usize = 400;

fn absent(reason: SessionNotDeliverableReason, message: impl Into<String>) -> SessionNotDeliverable {
    SessionNotDeliverable {
        reason,
        message: message.into(),
        r#use: None,
    }
}

/// A steer that the step's live delivery refused (#1888): nothing was sent and nothing is held.
pub fn refused_delivery(refused: &LiveRefusal) -> SessionNotDeliverable {
    let reason = if refused.code == ErrorCode::RunState {
        SessionNotDeliverableReason::NoLiveSession
    } else {
        SessionNotDeliverableReason::NotSupported
    };
    let message = format!("not delivered: {}", refused.reason);
    absent(reason, orrery_js::string::slice(&message, 0, REFUSAL_LIMIT))
}

fn control_from_wire(control: LiveSessionControlParam) -> Result<LiveSessionControl> {
    from_value(to_value(&control)).map_err(OrreryError::foreign)
}

impl ControlModel {
    /// `runs.liveSession`: the step's session with its controls and what it reports now; `None` when
    /// it holds none here.
    pub async fn live_session(&self, params: RunsLiveSessionParams) -> Result<RunsLiveSessionResult> {
        let own = &self.0;
        // Refuses a run that does not exist, as every run read does.
        own.orc.get_state(&params.run_id).await?;
        let view = own.orc.live_sessions().view(&params.run_id, &params.step_run_id).await?;
        let session = match view {
            Some(view) => Some(LiveSessionView {
                step_run_id: view.step_run_id,
                session_id: view.session_id,
                agent_id: view.agent_id,
                kinds: from_value(to_value(&view.kinds)).map_err(OrreryError::foreign)?,
                diagnostics: from_value(to_value(&view.diagnostics)).map_err(OrreryError::foreign)?,
            }),
            None => None,
        };
        Ok(RunsLiveSessionResult {
            session,
            as_of: own.as_of(),
        })
    }

    /// `runs.controlSession`: apply a live control to the step's session. The engine records it in
    /// the run's log with the verified actor.
    pub async fn control_session(
        &self,
        params: RunsControlSessionParams,
        actor: Option<MutationActor>,
        route: Option<LiveControlRoute>,
    ) -> Result<RunsControlSessionResult> {
        let own = &self.0;
        let (run_id, step_run_id) = (&params.run_id, &params.step_run_id);
        let control = control_from_wire(params.control)?;
        let sessions = own.orc.live_sessions();
        let applied = sessions
            .control(run_id, step_run_id, &params.session_id, control, actor, route)
            .await?;
        // The operator's route answers a refused steer with why (#1888); a client's own call is
        // refused, as any control the step refuses.
        let delivery = match (applied.refused, applied.delivery) {
            (Some(refused), _) if route.is_none() => {
                let code = if refused.code == ErrorCode::RunState {
                    ErrorCode::RunState
                } else {
                    ErrorCode::NotSupported
                };
                let message = format!("the guidance was not delivered: {}", refused.reason);
                let details = json!({ "runId": run_id, "stepRunId": step_run_id });
                return Err(OrreryError::new(code, message).with_details(details));
            }
            (Some(refused), _) => Some(SessionDelivery::NotDeliverable(refused_delivery(&refused))),
            // A steer says where the words went (#1887).
            (None, Some(delivery)) => Some(match delivery {
                SteerDelivery::Steered => SessionDelivery::Steered(SessionDeliverySteered {}),
                SteerDelivery::NextPrompt => SessionDelivery::NextPrompt(SessionDeliveryNextPrompt {}),
                SteerDelivery::Unknown => SessionDelivery::Unknown(SessionDeliveryUnknown {}),
            }),
            (None, None) => None,
        };
        Ok(RunsControlSessionResult {
            record: applied.record,
            as_of: own.as_of(),
            delivery,
        })
    }

    /// Why this daemon holds no live session for the step (#1887), in the order a person can act on.
    /// The operator asks only after `runs.liveSession` had none for the same caller.
    pub async fn session_absence(&self, run_id: &str, step_run_id: &str) -> Result<SessionNotDeliverable> {
        let orc = &*self.0.orc;
        let state = orc.get_state(run_id).await?;
        if is_finished(&state) {
            return Ok(absent(
                SessionNotDeliverableReason::Finished,
                format!("run {run_id} has finished; nothing is running to take it"),
            ));
        }
        let held = lease_of(orc, run_id).await?;
        if held.is_some_and(|held| !held.lapsed && held.lease.holder != orc.lease_holder()) {
            return Ok(absent(
                SessionNotDeliverableReason::OwnerUnavailable,
                "owner unavailable: another process drives this run, and its sessions are not in this daemon",
            ));
        }
        if matches!(state.run.status, RunStatus::Waiting | RunStatus::Paused) {
            return Ok(SessionNotDeliverable {
                r#use: Some(vec![
                    SessionAlternative::RespondToApproval,
                    SessionAlternative::ReviseInput,
                    SessionAlternative::ContinueRun,
                ]),
                ..absent(
                    SessionNotDeliverableReason::Parked,
                    "the run is parked at a gate or a wait and no session is open: answer its gate \
                     (respond_to_approval), revise a revision-enabled gate (revise_input), or continue the run \
                     (continue_run)",
                )
            });
        }
        let running = state.steps.get(step_run_id).is_some_and(|step| step.status == StepStatus::Running);
        Ok(absent(
            SessionNotDeliverableReason::NoLiveSession,
            if running {
                format!("step {step_run_id} runs on an agent session that takes no live controls")
            } else {
                format!("step {step_run_id} is not running")
            },
        ))
    }
}
