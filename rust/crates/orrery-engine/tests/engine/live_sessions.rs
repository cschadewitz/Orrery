//! A person's guidance through the live delivery that a running step carries (#1888): the registry of
//! live sessions (orrery-run) over the real delivery (orrery-peers). A `steer` on the session a step
//! holds goes only through that delivery, within its bounds; the words a session without live controls of
//! its own (ACP) cannot take now wait for the step's next prompt, and what is still held when the step
//! lets go is dropped and logged, never carried into the next step. Never a second prompt. From
//! packages/engine/test/live-sessions-1888.test.ts; what the registry makes of each outcome is held in
//! orrery-run's own tests.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::live_controls::{LiveSessionControl, SteerDelivery};
use orrery_contracts::agents::{SteerFrom, SteerOptions, SteerOutcome, SteerResult, Steering};
use orrery_js::json::{from_value, to_value};
use orrery_model::OrreryEventPayload;
use orrery_peers::live_delivery::{LiveDeliveryOptions, LiveTarget, StepLiveDelivery, create_live_delivery};
use orrery_run::live_delivery::{EndLiveTurn, LiveAuditEntry, LiveControlRoute, LiveDelivery, LiveSourceKind};
use orrery_run::live_sessions::{LiveControlApplied, LiveHold, LiveSessionEntry, LiveSessions};
use orrery_run::model::MutationActor;
use orrery_testkit::{FakeSession, local};
use pretty_assertions::assert_eq;

/// The native steer of a session's route: it gives these answers in turn, and keeps what it was sent.
#[derive(Default)]
struct Route {
    answers: RefCell<VecDeque<Result<SteerResult>>>,
    sent: RefCell<Vec<(String, SteerFrom)>>,
}

#[async_trait(?Send)]
impl Steering for Route {
    async fn steer(&self, text: &str, options: SteerOptions) -> Result<SteerResult> {
        self.sent.borrow_mut().push((text.to_owned(), options.from));
        self.answers.borrow_mut().pop_front().unwrap()
    }
}

fn says(outcome: SteerOutcome) -> Result<SteerResult> {
    Ok(SteerResult { outcome, reason: None })
}

/// The coordinator, acting for a person.
fn coordinator(action: &str) -> Json {
    json!({ "principalId": "casey", "via": { "coordinator": "thr_1", "action": action } })
}

/// A held step with an operator's live delivery.
struct Held {
    sessions: LiveSessions,
    live: StepLiveDelivery,
    route: Option<Rc<Route>>,
    log: Rc<RefCell<Vec<Json>>>,
    audit: Rc<RefCell<Vec<LiveAuditEntry>>>,
    hold: LiveHold,
    _turn: Option<EndLiveTurn>,
}

/// `answers`: of the route's native steer; `None` for an ACP session. `turn`: whether one runs.
/// A prompt fails the test, because the session was given nothing to answer one with.
fn held(answers: Option<Vec<Result<SteerResult>>>, turn: bool, steers_per_step: i64) -> Held {
    let route = answers.map(|answers| {
        Rc::new(Route {
            answers: RefCell::new(answers.into()),
            ..Route::default()
        })
    });
    let mut session = FakeSession::new("sess_1", "worker");
    session.steering = route.clone().map(|route| route as Rc<dyn Steering>);
    *session.active_turn.borrow_mut() = turn.then(|| "turn_1".to_owned());
    let session = Rc::new(session);

    let audit: Rc<RefCell<Vec<LiveAuditEntry>>> = Rc::default();
    let audited = audit.clone();
    let target = LiveTarget {
        step_run_id: "step_1".to_owned(),
        node_id: "work".to_owned(),
        steer: true,
        peers: None,
    };
    let bounds = LiveDeliveryOptions {
        steers_per_step,
        steers_per_minute: 10,
        clock: system_clock(),
        audit: Some(Rc::new(move |entry| audited.borrow_mut().push(entry.clone()))),
    };
    let live = create_live_delivery(target, bounds);
    let turn = turn.then(|| live.turn(session.clone(), "turn_1", None));

    let log: Rc<RefCell<Vec<Json>>> = Rc::default();
    let logged = log.clone();
    let sessions = LiveSessions::new();
    let hold = sessions.hold(LiveSessionEntry {
        run_id: "run_1".to_owned(),
        step_run_id: "step_1".to_owned(),
        session,
        emit: Rc::new(move |event| {
            let OrreryEventPayload::AgentSessionControlled(controlled) = &event.payload else {
                panic!("an unexpected event: {event:?}")
            };
            logged.borrow_mut().push(to_value(controlled));
            Box::pin(async { Ok(event.for_run("run_1").into_event("evt", 1, "")) })
        }),
        live: Some(Rc::new(live.clone())),
    });
    Held {
        sessions,
        live,
        route,
        log,
        audit,
        hold,
        _turn: turn,
    }
}

impl Held {
    async fn steer_as(&self, text: &str, actor: Json) -> Result<LiveControlApplied> {
        let text = text.to_owned();
        let control = LiveSessionControl::Steer { text };
        let actor: MutationActor = from_value(actor).unwrap();
        let route = Some(LiveControlRoute::Coordinator);
        self.sessions
            .control("run_1", "step_1", "sess_1", control, Some(actor), route)
            .await
    }

    async fn steer(&self, text: &str) -> Result<LiveControlApplied> {
        self.steer_as(text, coordinator("act_1")).await
    }

    /// How a steer that was not refused went.
    async fn delivered(&self, text: &str) -> SteerDelivery {
        self.steer(text).await.unwrap().delivery.unwrap()
    }

    /// Why a steer was refused.
    async fn refused(&self, text: &str) -> (ErrorCode, String) {
        let applied = self.steer(text).await.unwrap();
        assert_eq!(applied.delivery, None);
        let refused = applied.refused.unwrap();
        (refused.code, refused.reason)
    }

    fn sent(&self) -> Vec<(String, SteerFrom)> {
        self.route.as_ref().unwrap().sent.borrow().clone()
    }

    /// `field` of everything in the run's log.
    fn logged(&self, field: &str) -> Vec<Json> {
        self.log.borrow().iter().map(|event| event[field].clone()).collect()
    }

    fn audited(&self) -> Vec<&'static str> {
        self.audit.borrow().iter().map(|entry| entry.outcome).collect()
    }
}

#[test]
fn a_running_turn_takes_it_framed_as_from_a_person_and_no_record_holds_the_words() {
    local(async {
        let h = held(Some(vec![says(SteerOutcome::Steered)]), true, 10);
        let words = "use the staging database";
        assert_eq!(h.delivered(words).await, SteerDelivery::Steered);
        assert_eq!(h.sent(), [(words.to_owned(), SteerFrom::Person)]);
        assert_eq!(h.logged("actor"), [coordinator("act_1")]);
        assert_eq!(h.logged("route"), [json!("coordinator")]);
        assert_eq!(h.logged("guidance"), [Json::Null]);
        {
            // An operator's, by principal and size.
            let audit = h.audit.borrow();
            let [entry] = audit.as_slice() else { panic!("{audit:?}") };
            assert_eq!(entry.source, LiveSourceKind::Operator);
            assert_eq!(entry.principal_id.as_deref(), Some("casey"));
            assert_eq!((entry.outcome, entry.bytes), ("steered", words.len()));
        }
        let records = format!("{:?} {:?}", h.log.borrow(), h.audit.borrow());
        assert!(!records.contains("staging"), "{records}");
        h.hold.end().await;
    });
}

#[test]
fn an_unconfirmed_steer_is_unknown_and_one_the_route_keeps_is_not_followed() {
    local(async {
        let unconfirmed = SteerResult {
            outcome: SteerOutcome::Unknown,
            reason: Some("the hook gives no receipt".to_owned()),
        };
        let answers = vec![Ok(unconfirmed), says(SteerOutcome::NextPrompt)];
        let h = held(Some(answers), true, 10);
        assert_eq!(h.delivered("check the logs").await, SteerDelivery::Unknown);
        assert_eq!(h.delivered("after this, stop").await, SteerDelivery::NextPrompt);
        // The route holds it itself: nothing waits in the delivery, and Orrery marks nothing held.
        assert_eq!(h.live.take_queued(), []);
        let Held { hold, log, .. } = h;
        hold.end().await;
        let guidance: Vec<_> = log
            .borrow()
            .iter()
            .map(|event| event.get("guidance").cloned())
            .collect();
        assert_eq!(guidance, [None, None]);
    });
}

#[test]
fn an_acp_session_gives_the_words_to_the_next_prompt_once_marked_as_from_a_person() {
    local(async {
        let h = held(None, true, 10);
        let view = h.sessions.view("run_1", "step_1").await.unwrap().unwrap();
        assert!(view.diagnostics.turn_running);
        assert_eq!(h.delivered("prefer the small fix").await, SteerDelivery::NextPrompt);
        let queued = h.live.take_queued();
        let texts: Vec<_> = queued.iter().map(|guidance| guidance.text.as_str()).collect();
        assert_eq!(
            texts,
            ["A person sent you this guidance while you work: prefer the small fix"]
        );
        assert_eq!(to_value(&queued[0].actor), coordinator("act_1"));
        assert_eq!(queued[0].route, Some(LiveControlRoute::Coordinator));
        assert_eq!(h.live.take_queued(), []);
        // Taken by a prompt: nothing to drop.
        let Held { hold, log, .. } = h;
        hold.end().await;
        assert_eq!(log.borrow().len(), 1);
    });
}

#[test]
fn what_no_prompt_took_is_dropped_when_the_step_lets_go_each_with_its_own_approver() {
    local(async {
        let h = held(None, false, 10);
        let view = h.sessions.view("run_1", "step_1").await.unwrap().unwrap();
        assert!(!view.diagnostics.turn_running);
        h.steer("first").await.unwrap();
        // A prompt took it and put it back unsent (a `prompt.pre` block).
        h.live.requeue(h.live.take_queued());
        h.steer_as("second", coordinator("act_2")).await.unwrap();
        let Held {
            hold,
            log,
            live,
            sessions,
            ..
        } = h;
        hold.end().await;
        let fates: Vec<_> = log
            .borrow()
            .iter()
            .map(|event| {
                (
                    event["guidance"].clone(),
                    event["actor"].clone(),
                    event["route"].clone(),
                )
            })
            .collect();
        let fate = |fate: &str, action| (json!(fate), coordinator(action), json!("coordinator"));
        assert_eq!(
            fates,
            [
                fate("held", "act_1"),
                fate("held", "act_2"),
                fate("dropped", "act_1"),
                fate("dropped", "act_2"),
            ]
        );
        assert_eq!(live.take_queued(), []);
        // The next control finds no session here.
        assert_eq!(sessions.view("run_1", "step_1").await.unwrap(), None);
        let text = "too late".to_owned();
        let late = sessions.control(
            "run_1",
            "step_1",
            "sess_1",
            LiveSessionControl::Steer { text },
            None,
            None,
        );
        assert!(late.await.unwrap_err().is(ErrorCode::RunState));
    });
}

#[test]
fn every_way_of_taking_the_words_counts_against_the_bounds_of_the_step() {
    local(async {
        // A route with a native steer: held for the next prompt, steered and unconfirmed.
        let answers = [SteerOutcome::NextPrompt, SteerOutcome::Steered, SteerOutcome::Unknown];
        let h = held(Some(answers.map(says).to_vec()), true, 3);
        assert_eq!(h.delivered("a").await, SteerDelivery::NextPrompt);
        assert_eq!(h.delivered("b").await, SteerDelivery::Steered);
        assert_eq!(h.delivered("c").await, SteerDelivery::Unknown);
        let (code, reason) = h.refused("d").await;
        assert_eq!(code, ErrorCode::PeerLimit);
        assert!(reason.contains("steersPerStep"), "{reason}");
        // The refusal sent nothing and wrote nothing to the run's log.
        assert_eq!(h.sent().len(), 3);
        assert_eq!(h.log.borrow().len(), 3);
        assert_eq!(h.audited(), ["queued-for-checkpoint", "steered", "steered", "refused"]);
        h.hold.end().await;

        // One without: only the two that were admitted wait, and taking them does not reopen the budget.
        let h = held(None, true, 2);
        for words in ["one", "two"] {
            assert_eq!(h.delivered(words).await, SteerDelivery::NextPrompt);
        }
        assert_eq!(h.refused("three").await.0, ErrorCode::PeerLimit);
        assert_eq!(h.live.take_queued().len(), 2);
        assert_eq!(h.refused("four").await.0, ErrorCode::PeerLimit);
        assert_eq!(h.log.borrow().len(), 2);
        h.hold.end().await;
    });
}

#[test]
fn a_session_that_cannot_take_it_is_a_refusal_and_any_other_failure_an_error() {
    local(async {
        let closed =
            OrreryError::new(ErrorCode::RunState, "the session is closed").with_details(json!({ "promptSent": false }));
        let silent = OrreryError::new(ErrorCode::AgentProtocol, "no answer");
        let h = held(Some(vec![Err(closed), Err(silent)]), true, 10);
        assert_eq!(h.refused("are you there").await.0, ErrorCode::RunState);
        assert!(h.steer("hello").await.unwrap_err().is(ErrorCode::AgentProtocol));
        // Words that are only whitespace never reach the route.
        assert_eq!(h.refused("   ").await.0, ErrorCode::NotSupported);
        assert_eq!(h.sent().len(), 2);
        assert_eq!(h.log.borrow().len(), 0);
        h.hold.end().await;
    });
}
