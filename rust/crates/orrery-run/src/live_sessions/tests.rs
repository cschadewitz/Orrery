//! From packages/engine/test/live-sessions-1144.test.ts, -1181 and -1888. The last one there runs
//! on the real live delivery; here a scripted one gives each of its outcomes.

use async_trait::async_trait;
use orrery_contracts::agents::live_controls::{
    LivePermissionMode, LiveSessionControlOutcome, LiveSessionControls, LiveSettingRestored,
};
use orrery_model::ActorVia;
use orrery_testkit::{FakeSession, local, settle};
use pretty_assertions::assert_eq;

use super::*;
use crate::live_delivery::{EndLiveTurn, LiveAuditEntry};
use crate::model::OrreryEventPayload;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Settings {
    model: String,
    mode: &'static str,
}

fn settings(model: &str, mode: &'static str) -> Settings {
    let model = model.to_owned();
    Settings { model, mode }
}

/// One pooled session with a model and a permission mode, as a Claude SDK session keeps them: a
/// switch reads first (paused when the test says), then checks its step still holds the session,
/// then changes the setting.
struct Pooled {
    settings: Rc<RefCell<Settings>>,
    paused: RefCell<Promise<()>>,
}

struct Checkpoint {
    settings: Rc<RefCell<Settings>>,
    before: Settings,
}

#[async_trait(?Send)]
impl LiveSettingsCheckpoint for Checkpoint {
    async fn restore(&self) -> Result<Vec<LiveSettingRestored>> {
        let now = self.settings.replace(self.before.clone());
        let mut restored = Vec::new();
        if now.model != self.before.model {
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::Model,
                record: format!("model put back to {}", self.before.model),
            });
        }
        if now.mode != self.before.mode {
            restored.push(LiveSettingRestored {
                kind: LiveSettingKind::PermissionMode,
                record: format!("permission mode put back to {}", self.before.mode),
            });
        }
        Ok(restored)
    }
}

#[async_trait(?Send)]
impl LiveSessionControls for Pooled {
    fn kinds(&self) -> &[LiveSessionControlKind] {
        &[LiveSessionControlKind::Model, LiveSessionControlKind::PermissionMode]
    }
    async fn diagnostics(&self) -> Result<LiveSessionDiagnostics> {
        let paused = self.paused.borrow().clone();
        paused.await;
        Ok(LiveSessionDiagnostics {
            model: Some(self.settings.borrow().model.clone()),
            ..LiveSessionDiagnostics::default()
        })
    }
    async fn apply(
        &self,
        control: LiveSessionControl,
        scope: Option<LiveControlScope>,
    ) -> Result<LiveSessionControlOutcome> {
        let paused = self.paused.borrow().clone();
        paused.await;
        if !scope.is_some_and(|scope| (scope.held)()) {
            return Err(OrreryError::new(ErrorCode::RunState, "the step let go of the session"));
        }
        let kind = control.kind().as_str();
        match control {
            LiveSessionControl::Model { model } => self.settings.borrow_mut().model = model,
            LiveSessionControl::PermissionMode { mode } => self.settings.borrow_mut().mode = mode.as_str(),
            _ => return Err(OrreryError::new(ErrorCode::NotSupported, "not in this fixture")),
        }
        // A refusal that changed the setting all the same, as an unanswered mode change may.
        if self.settings.borrow().model == "half-switched" {
            return Err(OrreryError::new(ErrorCode::AgentProtocol, "the agent did not answer"));
        }
        Ok(LiveSessionControlOutcome {
            record: format!("{kind} switched"),
            delivery: None,
        })
    }
    fn checkpoint(&self) -> Option<Rc<dyn LiveSettingsCheckpoint>> {
        Some(Rc::new(Checkpoint {
            settings: self.settings.clone(),
            before: self.settings.borrow().clone(),
        }))
    }
}

fn casey() -> MutationActor {
    let mut actor = MutationActor::new("prn_casey".to_owned());
    actor.credential_id = Some("cred".to_owned());
    actor
}

fn model(model: &str) -> LiveSessionControl {
    LiveSessionControl::Model {
        model: model.to_owned(),
    }
}

const PLAN: LiveSessionControl = LiveSessionControl::PermissionMode {
    mode: LivePermissionMode::Plan,
};

/// What the runs' logs hold: `step control: record`, and `(actor)` where there is one.
type Log = Rc<RefCell<Vec<AgentSessionControlled>>>;

fn emit_to(log: &Log) -> EmitOwn {
    let log = log.clone();
    Rc::new(move |event| {
        let OrreryEventPayload::AgentSessionControlled(controlled) = &event.payload else {
            panic!("an unexpected event: {event:?}")
        };
        log.borrow_mut().push(controlled.clone());
        Box::pin(async { Ok(event.for_run("run_1").into_event("evt", 1, "")) })
    })
}

struct Registry {
    live: Rc<LiveSessions>,
    controls: Rc<Pooled>,
    session: Rc<FakeSession>,
    log: Log,
}

impl Registry {
    fn new() -> Self {
        let controls = Rc::new(Pooled {
            settings: Rc::new(RefCell::new(settings("claude-sonnet", "default"))),
            paused: RefCell::new(Promise::resolved(())),
        });
        let mut session = FakeSession::new("sess_pooled", "claude-code");
        session.live_controls = Some(controls.clone());
        Registry {
            live: Rc::default(),
            controls,
            session: Rc::new(session),
            log: Log::default(),
        }
    }

    fn hold(&self, step: &str) -> LiveHold {
        self.live.hold(LiveSessionEntry {
            run_id: "run_1".to_owned(),
            step_run_id: step.to_owned(),
            session: self.session.clone(),
            emit: emit_to(&self.log),
            live: None,
        })
    }

    async fn control(&self, step: &str, control: LiveSessionControl) -> Result<LiveControlApplied> {
        self.live
            .control("run_1", step, "sess_pooled", control, Some(casey()), None)
            .await
    }

    fn settings(&self) -> Settings {
        self.controls.settings.borrow().clone()
    }

    fn log(&self) -> Vec<String> {
        let line = |event: &AgentSessionControlled| {
            assert_eq!((event.session_id.as_str(), event.route), ("sess_pooled", None));
            let actor = event.actor.as_ref().map(|actor| format!(" ({})", actor.principal_id));
            let actor = actor.unwrap_or_default();
            format!("{} {}: {}{actor}", event.step_run_id, event.control, event.record)
        };
        self.log.borrow().iter().map(line).collect()
    }
}

#[test]
fn a_switch_still_reading_when_the_step_lets_go_changes_nothing() {
    local(async {
        let r = Registry::new();
        let hold = r.hold("step_a");
        let (paused, open) = Promise::with_resolver();
        *r.controls.paused.borrow_mut() = paused;
        let live = r.live.clone();
        let switched = Promise::spawn(async move {
            let control = live.control(
                "run_1",
                "step_a",
                "sess_pooled",
                model("claude-opus"),
                Some(casey()),
                None,
            );
            control.await
        });
        let live = r.live.clone();
        let view = Promise::spawn(async move { live.view("run_1", "step_a").await });
        settle().await;

        let released = hold.end();
        settle().await;
        // The release waits for the switch, and nothing more is taken under A.
        assert!(!released.is_settled());
        let late = r.control("step_a", PLAN).await.unwrap_err();
        assert!(late.is(ErrorCode::RunState));
        assert_eq!(late.detail("sessionId"), Some(&json!("sess_pooled")));
        assert_eq!(r.live.view("run_1", "step_a").await.unwrap(), None);

        open.resolve(());
        assert!(switched.await.unwrap_err().is(ErrorCode::RunState));
        released.await;
        assert_eq!(view.await.unwrap(), None);
        let next = r.hold("step_b");
        assert_eq!(r.settings(), settings("claude-sonnet", "default"));
        assert_eq!(r.log(), Vec::<String>::new());
        next.end().await;
    });
}

#[test]
fn a_switch_that_took_effect_is_put_back_before_the_next_step_and_the_log_says_so() {
    local(async {
        let r = Registry::new();
        let first = r.hold("step_a");
        r.control("step_a", model("claude-opus")).await.unwrap();
        let applied = r.control("step_a", PLAN).await.unwrap();
        assert_eq!(
            (applied.record.as_str(), applied.delivery),
            ("permission-mode switched", None)
        );
        // A's own next turn runs on its switches.
        assert_eq!(r.settings(), settings("claude-opus", "plan"));
        first.end().await;

        let second = r.hold("step_b");
        assert_eq!(r.settings(), settings("claude-sonnet", "default"));
        assert_eq!(
            r.log(),
            [
                "step_a model: model switched (prn_casey)",
                "step_a permission-mode: permission-mode switched (prn_casey)",
                "step_a model: model put back to claude-sonnet",
                "step_a permission-mode: permission mode put back to default",
            ]
        );
        // A's ids reach nothing now; B's switch is B's, and ends with B.
        assert!(r.control("step_a", PLAN).await.is_err());
        r.control("step_b", PLAN).await.unwrap();
        assert_eq!(r.settings(), settings("claude-sonnet", "plan"));
        let view = r.live.view("run_1", "step_b").await.unwrap().unwrap();
        assert_eq!(view.agent_id, "claude-code");
        assert_eq!(view.diagnostics.model.as_deref(), Some("claude-sonnet"));
        assert_eq!(view.kinds, r.controls.kinds());
        second.end().await;
        assert_eq!(r.settings(), settings("claude-sonnet", "default"));
    });
}

#[test]
fn puts_back_what_a_refused_control_changed_and_nothing_for_one_that_changed_nothing() {
    local(async {
        let r = Registry::new();
        let hold = r.hold("a");
        let refused = r.control("a", model("half-switched")).await.unwrap_err();
        assert!(refused.is(ErrorCode::AgentProtocol));
        hold.end().await;
        assert_eq!(r.settings(), settings("claude-sonnet", "default"));
        assert_eq!(r.log(), ["a model: model put back to claude-sonnet"]);

        let r = Registry::new();
        let hold = r.hold("a");
        let reconnect = LiveSessionControl::McpReconnect { server: "m".to_owned() };
        let refused = r.control("a", reconnect).await.unwrap_err();
        assert!(refused.is(ErrorCode::NotSupported));
        hold.end().await;
        assert_eq!(r.log(), Vec::<String>::new());
    });
}

/// Gives one outcome to every delivery, and keeps the guidance it says it holds.
struct Scripted {
    outcome: Result<LiveOutcome>,
    sources: RefCell<Vec<OperatorGuidance>>,
    queued: RefCell<Vec<QueuedGuidance>>,
}

impl Scripted {
    fn new(outcome: Result<LiveOutcome>) -> Rc<Self> {
        Rc::new(Scripted {
            outcome,
            sources: RefCell::default(),
            queued: RefCell::default(),
        })
    }
}

impl LiveDelivery for Scripted {
    fn turn(&self, _: Rc<dyn AgentSession>, _: &str, _: Option<Rc<dyn Fn(&LiveAuditEntry)>>) -> EndLiveTurn {
        Box::new(|| Box::pin(async {}))
    }
    fn deliver(&self, source: LiveSource, _: Option<orrery_base::AbortSignal>) -> Promise<Result<LiveOutcome>> {
        let LiveSource::Operator(source) = source else {
            panic!("not a person's")
        };
        if let Ok(LiveOutcome::QueuedForCheckpoint { held_here: true, .. }) = self.outcome {
            self.queued.borrow_mut().push(QueuedGuidance {
                text: source.text.clone(),
                actor: source.actor.clone(),
                route: source.route,
            });
        }
        self.sources.borrow_mut().push(source);
        Promise::resolved(self.outcome.clone())
    }
    fn take_queued(&self) -> Vec<QueuedGuidance> {
        self.queued.take()
    }
    fn requeue(&self, items: Vec<QueuedGuidance>) {
        self.queued.borrow_mut().splice(0..0, items);
    }
    fn steers(&self) -> usize {
        0
    }
}

fn steered(uncertain: Option<&str>) -> Result<LiveOutcome> {
    Ok(LiveOutcome::Steered {
        message_ids: Vec::new(),
        uncertain: uncertain.map(str::to_owned),
    })
}

fn queued(held_here: bool) -> Result<LiveOutcome> {
    Ok(LiveOutcome::QueuedForCheckpoint {
        reason: "no turn is running".to_owned(),
        message_ids: Vec::new(),
        held_here,
    })
}

struct Held {
    sessions: LiveSessions,
    live: Rc<Scripted>,
    log: Log,
    hold: LiveHold,
}

fn held(outcome: Result<LiveOutcome>, controls: Option<Rc<Pooled>>) -> Held {
    let mut session = FakeSession::new("sess_1", "worker");
    session.live_controls = controls.map(|controls| controls as Rc<dyn LiveSessionControls>);
    *session.active_turn.borrow_mut() = Some("turn_1".to_owned());
    let (sessions, live, log) = (LiveSessions::new(), Scripted::new(outcome), Log::default());
    let hold = sessions.hold(LiveSessionEntry {
        run_id: "run_1".to_owned(),
        step_run_id: "step_1".to_owned(),
        session: Rc::new(session),
        emit: emit_to(&log),
        live: Some(live.clone()),
    });
    Held {
        sessions,
        live,
        log,
        hold,
    }
}

/// The coordinator, acting for a person.
fn coordinator(action: &str) -> MutationActor {
    let mut actor = casey();
    let via = json!({ "coordinator": "thr_1", "action": action });
    actor.via = Some(serde_json::from_value::<ActorVia>(via).unwrap());
    actor
}

impl Held {
    async fn control(&self, control: LiveSessionControl, actor: Option<MutationActor>) -> Result<LiveControlApplied> {
        let route = Some(LiveControlRoute::Coordinator);
        self.sessions
            .control("run_1", "step_1", "sess_1", control, actor, route)
            .await
    }

    async fn steer(&self, text: &str) -> Result<LiveControlApplied> {
        let text = text.to_owned();
        self.control(LiveSessionControl::Steer { text }, Some(coordinator("act_1")))
            .await
    }
}

#[test]
fn a_steer_goes_through_the_live_delivery_and_is_told_as_it_came_out() {
    local(async {
        let outcomes = [
            (
                steered(None),
                SteerDelivery::Steered,
                "guidance sent into the running turn",
            ),
            (
                steered(Some("the hook gives no receipt")),
                SteerDelivery::Unknown,
                "guidance sent, but the agent did not confirm the running turn took it",
            ),
            (
                queued(false),
                SteerDelivery::NextPrompt,
                "guidance held for the step's next prompt",
            ),
        ];
        for (outcome, delivery, record) in outcomes {
            let h = held(outcome, None);
            let applied = h.steer("use the staging database").await.unwrap();
            let expected = LiveControlApplied {
                record: record.to_owned(),
                delivery: Some(delivery),
                refused: None,
            };
            assert_eq!(applied, expected);
            let source = h.live.sources.take().remove(0);
            assert_eq!(source.text, "use the staging database");
            assert_eq!(source.principal_id, "prn_casey");
            // The approver and the route, never the words. The route that keeps the words itself is
            // not followed: Orrery marks nothing held.
            let logged = json!([{
                "stepRunId": "step_1",
                "sessionId": "sess_1",
                "control": "steer",
                "record": record,
                "actor": { "principalId": "prn_casey", "via": { "coordinator": "thr_1", "action": "act_1" } },
                "route": "coordinator",
            }]);
            h.hold.end().await;
            assert_eq!(json!(*h.log.borrow()), logged);
        }
    });
}

#[test]
fn holds_a_session_without_controls_for_steer_alone() {
    local(async {
        let h = held(queued(true), None);
        let view = h.sessions.view("run_1", "step_1").await.unwrap().unwrap();
        assert_eq!(view.kinds, [LiveSessionControlKind::Steer]);
        assert_eq!(
            json!(view.diagnostics),
            json!({
                "permissionModes": [], "turnRunning": true, "models": [], "commands": [], "mcpServers": [],
                "tasks": [], "unavailable": ["commands", "context", "mcpServers", "models", "hooks"],
            })
        );
        let refused = h.control(model("x"), None).await.unwrap_err();
        assert!(refused.is(ErrorCode::NotSupported));
        assert_eq!(refused.message(), "the session of step step_1 does not take model");
        h.steer("prefer the small fix").await.unwrap();
        // The step's next prompt takes it, once, and then there is nothing to drop.
        assert_eq!(h.live.take_queued().len(), 1);
        h.hold.end().await;
        assert_eq!(h.log.borrow().len(), 1);
    });
}

#[test]
fn drops_what_no_prompt_took_when_the_step_lets_go_each_with_its_own_approver() {
    local(async {
        let h = held(queued(true), None);
        h.steer("first").await.unwrap();
        let text = "second".to_owned();
        h.control(LiveSessionControl::Steer { text }, Some(coordinator("act_2")))
            .await
            .unwrap();
        // What a prompt took and put back unsent (a prompt.pre block) is dropped too.
        h.live.requeue(h.live.take_queued());
        let Held {
            sessions,
            live,
            log,
            hold,
        } = h;
        hold.end().await;
        let fates: Vec<_> = log
            .borrow()
            .iter()
            .map(|event| {
                let via = json!(event.actor.as_ref().unwrap().via);
                (event.guidance.unwrap().as_str(), via["action"].clone(), event.route)
            })
            .collect();
        let route = Some(LiveControlRoute::Coordinator);
        assert_eq!(
            fates,
            [
                ("held", json!("act_1"), route),
                ("held", json!("act_2"), route),
                ("dropped", json!("act_1"), route),
                ("dropped", json!("act_2"), route),
            ]
        );
        assert_eq!(log.borrow()[2].record, GUIDANCE_DROPPED_RECORD);
        assert_eq!(live.take_queued(), []);
        assert_eq!(sessions.view("run_1", "step_1").await.unwrap(), None);
    });
}

#[test]
fn a_refused_steer_writes_nothing_and_a_failed_one_is_an_error() {
    local(async {
        let refusal = LiveRefusal {
            code: ErrorCode::PeerLimit,
            reason: "this step visit took its 1 steer(s) (steersPerStep)".to_owned(),
        };
        let h = held(Ok(LiveOutcome::Refused(refusal.clone())), None);
        let applied = h.steer("second").await.unwrap();
        assert_eq!(
            applied,
            LiveControlApplied {
                record: format!("guidance not delivered: {}", refusal.reason),
                delivery: None,
                refused: Some(refusal),
            }
        );
        let failing = held(Err(OrreryError::new(ErrorCode::AgentProtocol, "no answer")), None);
        assert!(failing.steer("hello").await.unwrap_err().is(ErrorCode::AgentProtocol));
        for h in [h, failing] {
            h.hold.end().await;
            assert_eq!(h.log.borrow().len(), 0);
        }
    });
}

#[test]
fn a_session_keeps_its_own_controls_for_everything_but_steer() {
    local(async {
        let r = Registry::new();
        let h = held(steered(None), Some(r.controls.clone()));
        let kinds = h.sessions.view("run_1", "step_1").await.unwrap().unwrap().kinds;
        assert_eq!(kinds.last(), Some(&LiveSessionControlKind::Steer));
        assert_eq!(kinds.len(), 3);
        let applied = h.control(model("gpt-5"), Some(casey())).await.unwrap();
        assert_eq!((applied.record.as_str(), applied.delivery), ("model switched", None));
        assert_eq!(r.settings().model, "gpt-5");
        let text = "go".to_owned();
        h.control(LiveSessionControl::Steer { text }, None).await.unwrap();
        assert_eq!(h.live.sources.borrow()[0].principal_id, "unattributed");
        h.hold.end().await;

        // Neither controls nor a live delivery: nothing is held.
        let sessions = LiveSessions::new();
        let hold = sessions.hold(LiveSessionEntry {
            run_id: "run_1".to_owned(),
            step_run_id: "step_1".to_owned(),
            session: Rc::new(FakeSession::new("sess_1", "worker")),
            emit: emit_to(&Log::default()),
            live: None,
        });
        assert_eq!(sessions.view("run_1", "step_1").await.unwrap(), None);
        hold.end().await;
    });
}
