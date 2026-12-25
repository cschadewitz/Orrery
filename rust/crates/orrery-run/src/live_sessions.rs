//! The agent sessions a person can steer while their step runs (#1144, #1181), from
//! packages/engine/src/live-sessions.ts.
//!
//! A step's session is registered here for as long as the step holds it, when the session offers
//! live controls (`AgentSession::live_controls`: the Claude Agent SDK and Codex app-server routes).
//! A daemon method finds it by run and step, reads its diagnostics, and applies a control; each
//! control that took effect is written to the run's log as `agent.session.controlled`, with the
//! verified actor and Orrery's own line for what changed.
//!
//! Only the process driving the run holds its sessions: a run driven elsewhere, parked or finished
//! has none here, and a control for it is refused.
//!
//! **Step-scoped** (#1181). A pooled session passes from step to step, and a live control is the
//! step's own, never the run's:
//!
//! - A control is bound to the hold it was asked under, through its mutation. Letting go of a
//!   session waits for the controls in flight on that hold. A control whose step began to let go
//!   while it was being read changes nothing (`LiveControlScope`), and one asked after that is
//!   refused.
//! - The settings a control changed (model, effort, and on the Claude route the permission mode and
//!   MCP servers) are put back before the session reaches the next step
//!   (`LiveSessionControls::checkpoint`). Each one put back is recorded in the run's log as
//!   `agent.session.controlled` with no actor, so the log says the change ended with the step.
//! - Diagnostics do not hold the session up. An answer that arrives after its hold ended is dropped.
//!
//! **One live delivery path** (#1888). A step that carries the shared steer-or-checkpoint module
//! ([`LiveDelivery`], #1854) takes a person's words only through it: a `steer` here becomes an
//! operator source there, under the same bounds and audit as every other live delivery, and never a
//! second prompt. A step whose session has no live controls of its own (ACP) is held here too, for
//! that one control, so its words reach its next checkpoint; what is still held when the step lets
//! go is dropped and the log says so, so nothing carries into the next step.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, caught, json};
use orrery_contracts::agents::live_controls::{
    LiveControlScope, LiveDiagnosticsPart, LiveSessionControl, LiveSessionControlKind, LiveSessionDiagnostics,
    LiveSettingKind, LiveSettingsCheckpoint, SteerDelivery,
};
use orrery_js::string::slice;
use orrery_model::{
    AgentSessionControlled, AgentSessionControlledControl as Control, AgentSessionControlledGuidance as Guidance,
};

use crate::live_delivery::{
    LiveControlRoute, LiveDelivery, LiveOutcome, LiveRefusal, LiveSource, OperatorGuidance, QueuedGuidance,
};
use crate::model::{AgentSession, EventDraft, MutationActor, OrreryEvent, public_actor};

/// Writes one event to the run's log, as the run's own driver.
pub type EmitOwn = Rc<dyn Fn(EventDraft) -> LocalBoxFuture<'static, Result<OrreryEvent>>>;

#[derive(Clone)]
pub struct LiveSessionEntry {
    pub run_id: String,
    pub step_run_id: String,
    pub session: Rc<dyn AgentSession>,
    pub emit: EmitOwn,
    /// The step's live delivery (#1888), when it has one: every `steer` goes through it. A session
    /// with no live controls of its own is held for `steer` alone while this is set.
    pub live: Option<Rc<dyn LiveDelivery>>,
}

impl LiveSessionEntry {
    /// The controls the step's session takes here: its own, and `steer` whenever it has a live
    /// delivery.
    fn kinds(&self) -> Vec<LiveSessionControlKind> {
        let controls = self.session.live_controls();
        let mut kinds = controls.map_or_else(Vec::new, |controls| controls.kinds().to_vec());
        if self.live.is_some() && !kinds.contains(&LiveSessionControlKind::Steer) {
            kinds.push(LiveSessionControlKind::Steer);
        }
        kinds
    }

    fn controlled(&self, control: Control, record: &str) -> AgentSessionControlled {
        AgentSessionControlled {
            step_run_id: self.step_run_id.clone(),
            session_id: self.session.id().to_owned(),
            control,
            record: slice(record, 0, Some(400)),
            actor: None,
            route: None,
            guidance: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LiveSessionView {
    pub step_run_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub kinds: Vec<LiveSessionControlKind>,
    pub diagnostics: LiveSessionDiagnostics,
}

/// What one control came to: Orrery's line, and for a steer where the words went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveControlApplied {
    pub record: String,
    /// `steer` only: as the route answered; `Unknown` when it did not say.
    pub delivery: Option<SteerDelivery>,
    /// `steer` through a live delivery only: it went nowhere, and why. No event was written.
    pub refused: Option<LiveRefusal>,
}

/// The record for guidance a step let go of with no prompt to take it (#1888).
pub const GUIDANCE_DROPPED_RECORD: &str =
    "guidance held for the step's next prompt was dropped unsent: the step let go of its session";
/// The record for guidance the step's next prompt took, its turn answered (#1888).
pub const GUIDANCE_SENT_RECORD: &str = "guidance held for the step's next prompt went with that prompt";
/// The record for guidance whose prompt was interrupted after it may have reached the agent (#1888).
pub const GUIDANCE_UNCONFIRMED_RECORD: &str = "guidance held for the step's next prompt was sent, but the turn was \
     interrupted: whether the agent read it is unknown";

/// The record for a steer through the live delivery: never the words.
fn delivery_record(delivery: SteerDelivery) -> &'static str {
    match delivery {
        SteerDelivery::Steered => "guidance sent into the running turn",
        SteerDelivery::Unknown => "guidance sent, but the agent did not confirm the running turn took it",
        SteerDelivery::NextPrompt => "guidance held for the step's next prompt",
    }
}

fn control_kind(kind: LiveSessionControlKind) -> Control {
    match kind {
        LiveSessionControlKind::Model => Control::Model,
        LiveSessionControlKind::PermissionMode => Control::PermissionMode,
        LiveSessionControlKind::StopTask => Control::StopTask,
        LiveSessionControlKind::McpReconnect => Control::McpReconnect,
        LiveSessionControlKind::McpEnabled => Control::McpEnabled,
        LiveSessionControlKind::Effort => Control::Effort,
        LiveSessionControlKind::Steer => Control::Steer,
    }
}

fn setting_kind(kind: LiveSettingKind) -> Control {
    match kind {
        LiveSettingKind::Model => Control::Model,
        LiveSettingKind::Effort => Control::Effort,
        LiveSettingKind::PermissionMode => Control::PermissionMode,
        LiveSettingKind::McpEnabled => Control::McpEnabled,
        LiveSettingKind::Steer => Control::Steer,
    }
}

/// What a session with no live controls of its own reports (#1888): whether a turn runs, no more.
fn delivery_only_diagnostics(session: &dyn AgentSession) -> LiveSessionDiagnostics {
    LiveSessionDiagnostics {
        turn_running: session.active_turn_id().is_some(),
        unavailable: vec![
            LiveDiagnosticsPart::Commands,
            LiveDiagnosticsPart::Context,
            LiveDiagnosticsPart::McpServers,
            LiveDiagnosticsPart::Models,
            LiveDiagnosticsPart::Hooks,
        ],
        ..LiveSessionDiagnostics::default()
    }
}

/// One step's hold on a session: ended once, and the controls running under it.
struct Hold {
    entry: LiveSessionEntry,
    ended: Cell<bool>,
    /// Each settles when its control has finished, whatever it came to.
    running: RefCell<Vec<Promise<()>>>,
    /// The step-scoped settings as the step took the session.
    checkpoint: Option<Rc<dyn LiveSettingsCheckpoint>>,
}

impl Hold {
    async fn control(
        self: Rc<Self>,
        control: LiveSessionControl,
        actor: Option<MutationActor>,
        route: Option<LiveControlRoute>,
    ) -> Result<LiveControlApplied> {
        let entry = &self.entry;
        let kind = control.kind();
        // Held by the live delivery for the step's next prompt (#1888): its fate is logged later.
        let mut held_here = false;
        let (record, delivery) = match (control, &entry.live) {
            (LiveSessionControl::Steer { text }, Some(live)) => {
                let principal = actor.as_ref().map(|actor| actor.principal_id.clone());
                let guidance = OperatorGuidance {
                    principal_id: principal.unwrap_or_else(|| "unattributed".to_owned()),
                    text,
                    actor: actor.as_ref().map(public_actor),
                    route,
                };
                let delivery = match live.deliver(LiveSource::Operator(guidance), None).await? {
                    // Nothing was sent and nothing is held, so nothing goes in the run's log.
                    LiveOutcome::Refused(refusal) => {
                        let record = format!("guidance not delivered: {}", refusal.reason);
                        return Ok(LiveControlApplied {
                            record: slice(&record, 0, Some(400)),
                            delivery: None,
                            refused: Some(refusal),
                        });
                    }
                    LiveOutcome::QueuedForCheckpoint { held_here: held, .. } => {
                        held_here = held;
                        SteerDelivery::NextPrompt
                    }
                    LiveOutcome::Steered { uncertain, .. } => match uncertain {
                        Some(reason) if !reason.is_empty() => SteerDelivery::Unknown,
                        _ => SteerDelivery::Steered,
                    },
                };
                (delivery_record(delivery).to_owned(), Some(delivery))
            }
            (control, _) => {
                // `kinds` let only `steer` through for a session with no controls, and it has a live
                // delivery.
                let controls = entry.session.live_controls();
                let controls = controls.ok_or_else(|| OrreryError::plain("the session has no live controls"))?;
                let hold = self.clone();
                let scope = LiveControlScope {
                    held: Rc::new(move || !hold.ended.get()),
                };
                let applied = controls.apply(control, Some(scope)).await?;
                (applied.record, applied.delivery)
            }
        };
        // The route and the approver, never the words: a steer's text stays out of the run's log.
        let mut event = entry.controlled(control_kind(kind), &record);
        // Words held here for the next prompt: a later event of this actor says whether that prompt
        // took them (`sent`) or the step dropped them (`dropped`).
        event.guidance = held_here.then_some(Guidance::Held);
        event.actor = actor.as_ref().map(public_actor);
        event.route = route;
        (entry.emit)(event.into()).await?;
        Ok(LiveControlApplied {
            record,
            // A steer the route did not account for is `unknown`, never `steered`.
            delivery: (kind == LiveSessionControlKind::Steer).then(|| delivery.unwrap_or(SteerDelivery::Unknown)),
            refused: None,
        })
    }

    async fn settle(self: Rc<Self>) {
        loop {
            let running = self.running.take();
            if running.is_empty() {
                break;
            }
            for control in running {
                control.await;
            }
        }
        let entry = &self.entry;
        // A person's words the live delivery still holds for a prompt this step will not send: they
        // are dropped, never carried into the next step, and the log says so, one event for each
        // with who approved it, so whoever sent them can be told (#1888).
        let queued = entry.live.as_ref().map(|live| live.take_queued()).unwrap_or_default();
        for QueuedGuidance { actor, route, .. } in queued {
            let mut event = entry.controlled(Control::Steer, GUIDANCE_DROPPED_RECORD);
            event.guidance = Some(Guidance::Dropped);
            event.actor = actor;
            event.route = route;
            let _ = (entry.emit)(event.into()).await;
        }
        // Whatever its controls' outcome: a refused control may have changed a setting all the same,
        // and the put-back compares the settings with the checkpoint.
        let Some(checkpoint) = &self.checkpoint else { return };
        // A put-back may talk to the agent (the Claude Agent SDK route): it finishes first. One that
        // fails has stopped the session itself, which the next step finds.
        for put in checkpoint.restore().await.unwrap_or_default() {
            let _ = (entry.emit)(entry.controlled(setting_kind(put.kind), &put.record).into()).await;
        }
    }
}

type Holds = Rc<RefCell<IndexMap<(String, String), Rc<Hold>>>>;

/// A step's hold on its session. Call [`end`](LiveHold::end) on every path.
#[must_use = "the session must not reach another step before `end` settles"]
pub struct LiveHold(Option<(Holds, Rc<Hold>)>);

impl LiveHold {
    /// The step lets go of the session. Settles once every control begun under this hold has
    /// finished and its settings are put back: the session must not reach another step before.
    pub fn end(self) -> Promise<()> {
        let Some((holds, hold)) = self.0 else {
            return Promise::resolved(());
        };
        hold.ended.set(true);
        let key = (hold.entry.run_id.clone(), hold.entry.step_run_id.clone());
        let mut holds = holds.borrow_mut();
        if holds.get(&key).is_some_and(|own| Rc::ptr_eq(own, &hold)) {
            holds.shift_remove(&key);
        }
        Promise::spawn(hold.settle())
    }
}

#[derive(Default)]
pub struct LiveSessions {
    /// By run and step; a step holds one session at a time.
    holds: Holds,
}

impl LiveSessions {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a step's session while it holds it.
    pub fn hold(&self, entry: LiveSessionEntry) -> LiveHold {
        let controls = entry.session.live_controls();
        if controls.is_none() && entry.live.is_none() {
            return LiveHold(None);
        }
        let key = (entry.run_id.clone(), entry.step_run_id.clone());
        let hold = Rc::new(Hold {
            entry,
            ended: Cell::new(false),
            running: RefCell::default(),
            checkpoint: controls.and_then(|controls| controls.checkpoint()),
        });
        self.holds.borrow_mut().insert(key, hold.clone());
        LiveHold(Some((self.holds.clone(), hold)))
    }

    /// The step's current hold, when it has one that has not begun to end.
    fn current(&self, run_id: &str, step_run_id: &str) -> Option<Rc<Hold>> {
        let holds = self.holds.borrow();
        let hold = holds.get(&(run_id.to_owned(), step_run_id.to_owned()))?;
        (!hold.ended.get()).then(|| hold.clone())
    }

    /// The live session of a step, with what it reports now; `None` when it has none here.
    pub async fn view(&self, run_id: &str, step_run_id: &str) -> Result<Option<LiveSessionView>> {
        let Some(hold) = self.current(run_id, step_run_id) else {
            return Ok(None);
        };
        let session = &hold.entry.session;
        let diagnostics = match session.live_controls() {
            Some(controls) => controls.diagnostics().await?,
            None => delivery_only_diagnostics(&**session),
        };
        // The session may have passed to another step meanwhile: its answer is not this step's.
        if hold.ended.get() {
            return Ok(None);
        }
        Ok(Some(LiveSessionView {
            step_run_id: step_run_id.to_owned(),
            session_id: session.id().to_owned(),
            agent_id: session.agent_id().to_owned(),
            kinds: hold.entry.kinds(),
            diagnostics,
        }))
    }

    /// Apply `control` to the step's session `session_id`, and record it in the run's log. Refused
    /// when the step holds no such session here, or the session does not take that control. It goes
    /// on to its end when the caller goes away.
    pub async fn control(
        &self,
        run_id: &str,
        step_run_id: &str,
        session_id: &str,
        control: LiveSessionControl,
        actor: Option<MutationActor>,
        route: Option<LiveControlRoute>,
    ) -> Result<LiveControlApplied> {
        let hold = self.current(run_id, step_run_id);
        let Some(hold) = hold.filter(|hold| hold.entry.session.id() == session_id) else {
            let message = format!(
                "step {step_run_id} of run {run_id} has no live session {session_id} that this daemon can control"
            );
            let details = json!({ "runId": run_id, "stepRunId": step_run_id, "sessionId": session_id });
            return Err(OrreryError::new(ErrorCode::RunState, message).with_details(details));
        };
        let kind = control.kind();
        if !hold.entry.kinds().contains(&kind) {
            let kind = kind.as_str();
            let message = format!("the session of step {step_run_id} does not take {kind}");
            let details = json!({ "runId": run_id, "stepRunId": step_run_id, "kind": kind });
            return Err(OrreryError::new(ErrorCode::NotSupported, message).with_details(details));
        }
        // Registered before anything is awaited: letting go of the session waits for it.
        let (finished, done) = Promise::with_resolver();
        hold.running.borrow_mut().retain(|control| !control.is_settled());
        hold.running.borrow_mut().push(finished);
        let work = Promise::spawn(async move {
            let applied = caught(hold.control(control, actor, route)).await;
            done.resolve(());
            applied
        });
        work.await
    }
}

#[cfg(test)]
mod tests;
