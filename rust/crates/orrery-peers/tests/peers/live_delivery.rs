//! packages/engine/test/peer-live-delivery.test.ts: live delivery into a running turn (#1854), one
//! module for a peer's steer request and an operator's guidance. Opt-in per node, bounded, audited
//! without text; a route with no native steer, a turn that ends first and a bound reached all fall
//! back to the checkpoint; nothing here ever sends a prompt (the session here fails one).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, FakeClock, LocalBoxFuture, OrreryError, Promise, Resolver, Result, json};
use orrery_contracts::agents::{AgentSession, SteerFrom, SteerOptions, SteerOutcome, SteerResult, Steering};
use orrery_core::peers::{PeerCaller, PeerRegistration, PeerSendInput};
use orrery_model::{PeerDeliveredVia, PeerDelivery, PeerDeliveryState, PeerIntent};
use orrery_peers::{LiveDeliveryOptions, LiveTarget, StepLiveDelivery, claim_checkpoint, create_live_delivery};
use orrery_run::live_delivery::{
    LiveAuditEntry, LiveDelivery as _, LiveOutcome, LiveRefusal, LiveSource, LiveSourceKind, OperatorGuidance,
};
use orrery_testkit::{FakeSession, local, settle, until};
use pretty_assertions::assert_eq;

use super::support::*;
use super::tampered::Tampered;

// ------------------------------------------------------------ sessions

type Answer = Box<dyn Fn(&str, &SteerOptions) -> LocalBoxFuture<'static, Result<SteerResult>>>;

/// A native steer that answers what the test says, and notes what it was given.
struct Steer {
    answer: Answer,
    calls: RefCell<Vec<(String, SteerFrom, bool)>>,
}

#[async_trait(?Send)]
impl Steering for Steer {
    async fn steer(&self, text: &str, options: SteerOptions) -> Result<SteerResult> {
        let call = (text.to_owned(), options.from, options.hold_for_next);
        self.calls.borrow_mut().push(call);
        (self.answer)(text, &options).await
    }
}

impl Steer {
    fn count(&self) -> usize {
        self.calls.borrow().len()
    }
}

fn result(outcome: SteerOutcome, reason: Option<&str>) -> Result<SteerResult> {
    Ok(SteerResult {
        outcome,
        reason: reason.map(str::to_owned),
    })
}

fn with_steer(steer: &Rc<Steer>) -> Rc<dyn AgentSession> {
    let mut session = FakeSession::new("sess_1", "codex");
    session.steering = Some(steer.clone());
    Rc::new(session)
}

fn steering(
    answer: impl Fn(&str, &SteerOptions) -> LocalBoxFuture<'static, Result<SteerResult>> + 'static,
) -> (Rc<dyn AgentSession>, Rc<Steer>) {
    let steer = Rc::new(Steer {
        answer: Box::new(answer),
        calls: RefCell::default(),
    });
    (with_steer(&steer), steer)
}

/// A session whose steers all answer the same.
fn always(outcome: SteerOutcome, reason: Option<&'static str>) -> (Rc<dyn AgentSession>, Rc<Steer>) {
    steering(move |_, _| Box::pin(async move { result(outcome, reason) }))
}

/// A session that answers each of these once, in order.
fn answers(answers: Vec<Result<SteerResult>>) -> (Rc<dyn AgentSession>, Rc<Steer>) {
    let answers = RefCell::new(VecDeque::from(answers));
    steering(move |_, _| {
        let answer = answers.borrow_mut().pop_front().unwrap();
        Box::pin(async move { answer })
    })
}

/// A route with no native steer.
fn acp() -> Rc<dyn AgentSession> {
    Rc::new(FakeSession::new("sess_1", "acp"))
}

// ------------------------------------------------------------ a step in a group

struct Setup {
    peers: Rc<Peers>,
    service: Rc<Tampered>,
    rx: PeerCaller,
    tx: PeerCaller,
    delivery: orrery_peers::StepPeerDelivery,
    live: StepLiveDelivery,
    audits: Audits,
}

type Audits = Rc<RefCell<Vec<LiveAuditEntry>>>;

fn bounds(per_step: i64, per_minute: i64, clock: &FakeClock, audits: &Audits) -> LiveDeliveryOptions {
    let audits = audits.clone();
    LiveDeliveryOptions {
        steers_per_step: per_step,
        steers_per_minute: per_minute,
        clock: Rc::new(clock.clone()),
        audit: Some(Rc::new(move |entry| audits.borrow_mut().push(entry.clone()))),
    }
}

impl Setup {
    async fn new() -> Self {
        Self::with(true, 3, 2, |_| {}).await
    }

    async fn with(steer: bool, per_step: i64, per_minute: i64, wrap: impl FnOnce(&mut Tampered)) -> Self {
        let peers = Rc::new(Peers::new());
        let join = async |name: &str| {
            let registration = PeerRegistration {
                steer,
                ..registration(name)
            };
            peers.try_join(registration).await.unwrap()
        };
        let (rx, tx) = (join("rx").await, join("tx").await);
        let mut service = Tampered::new(&peers.service);
        wrap(&mut service);
        let service = Rc::new(service);
        let delivery = delivery_of(service.clone(), &rx, &peers.clock);
        let audits = Audits::default();
        let target = LiveTarget {
            step_run_id: "step_rx".into(),
            node_id: "rx".into(),
            steer,
            peers: Some(delivery.clone()),
        };
        let live = create_live_delivery(target, bounds(per_step, per_minute, &peers.clock, &audits));
        Setup {
            peers,
            service,
            rx,
            tx,
            delivery,
            live,
            audits,
        }
    }

    /// Send a steer request.
    async fn send(&self, body: &str) -> String {
        let steer = |input: &mut PeerSendInput| input.intent = Some(PeerIntent::Steer);
        let sent = self.peers.try_send(&self.tx, &[&self.rx], body, steer).await;
        sent.unwrap().message_id
    }

    async fn inbox(&self, body: &str) {
        self.peers.send(&self.tx, &[&self.rx], body).await;
    }

    async fn deliveries(&self) -> Vec<PeerDelivery> {
        deliveries_of(&self.peers, &self.rx).await
    }

    async fn peer(&self) -> LiveOutcome {
        self.live.deliver(LiveSource::Peer, None).await.unwrap()
    }

    /// Whether the checkpoint's messages come marked as possible repeats.
    async fn redeliveries(&self) -> Vec<bool> {
        let claim = claim_checkpoint(&self.delivery).await.unwrap().unwrap();
        claim.messages.iter().map(|message| message.redelivery).collect()
    }
}

fn queued(reason: &str) -> LiveOutcome {
    LiveOutcome::QueuedForCheckpoint {
        reason: reason.into(),
        message_ids: vec![],
        held_here: false,
    }
}

fn untouched(delivery: &PeerDelivery) -> bool {
    delivery.state == PeerDeliveryState::Pending && delivery.redelivery != Some(true)
}

// ------------------------------------------------------------ peer steer requests

#[test]
fn steers_a_waiting_steer_request_into_the_running_turn_framed_then_confirms_it_via_steer() {
    local(async {
        let t = Setup::new().await;
        let (session, steer) = always(SteerOutcome::Steered, None);
        let steered = Audits::default();
        let on_steered = {
            let steered = steered.clone();
            Rc::new(move |entry: &LiveAuditEntry| steered.borrow_mut().push(entry.clone()))
        };
        let end = t.live.turn(session, "turn-1", Some(on_steered));
        let sent = t.send("please stop editing api.ts").await;
        until(|| steer.count() == 1).await;
        end().await;
        let (text, from, hold) = steer.calls.borrow()[0].clone();
        assert!(text.contains("--- Messages from other agents (Orrery peer collaboration) ---"));
        assert!(text.contains("| please stop editing api.ts"));
        assert_eq!((from, hold), (SteerFrom::Peer, false));
        let delivery = &t.deliveries().await[0];
        assert_eq!(delivery.state, PeerDeliveryState::Received);
        assert_eq!(delivery.received_via, Some(PeerDeliveredVia::Steer));
        // Audited by id and size, never the text.
        let expected = LiveAuditEntry {
            step_run_id: "step_rx".into(),
            node_id: "rx".into(),
            source: LiveSourceKind::Peer,
            principal_id: None,
            participant_id: Some(t.rx.participant_id.clone()),
            turn_id: Some("turn-1".into()),
            outcome: "steered",
            reason: None,
            message_ids: vec![sent],
            redeliveries: Some(0),
            bytes: text.len(),
        };
        assert_eq!(*steered.borrow(), std::slice::from_ref(&expected));
        assert_eq!(*t.audits.borrow(), [expected]);
        assert_eq!(t.live.steers(), 1);
    });
}

/// Fails the method named here with a plain error.
fn failing(service: &Tampered) -> Rc<Cell<&'static str>> {
    let failing = Rc::new(Cell::new(""));
    let which = failing.clone();
    service.before(move |method| {
        let fails = method == which.get();
        Box::pin(async move {
            if fails {
                Err(OrreryError::plain("store unavailable"))
            } else {
                Ok(())
            }
        })
    });
    failing
}

#[test]
fn gives_its_share_back_when_the_mailbox_cannot_be_read_or_claimed_and_steers_on_the_next_try() {
    local(async {
        let t = Setup::new().await;
        let failing = failing(&t.service);
        failing.set("messages");
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.send("stop").await;
        settle().await;
        assert_eq!((steer.count(), t.live.steers()), (0, 0));
        failing.set("claim");
        assert_eq!(t.peer().await.as_str(), "queued-for-checkpoint");
        assert_eq!(t.live.steers(), 0);
        assert!(!t.audits.borrow().is_empty());
        let queued = |entry: &LiveAuditEntry| entry.outcome == "queued-for-checkpoint" && entry.bytes == 0;
        assert!(t.audits.borrow().iter().all(queued));
        failing.set("");
        assert_eq!(t.peer().await.as_str(), "steered");
        // The claim's own change makes one more try, which holds a share until it finds nothing.
        settle().await;
        assert_eq!(t.live.steers(), 1);
        end().await;
    });
}

#[test]
fn never_copies_an_errors_message_or_a_reason_a_session_gave_into_the_audit() {
    const CANARY: &str = "CANARY-7f3e /home/someone/secret.txt";
    local(async {
        let t = Setup::with(true, 10, 10, |_| {}).await;
        let failing = Rc::new(Cell::new("messages"));
        t.service.before({
            let failing = failing.clone();
            move |method| {
                let error = match method {
                    _ if method != failing.get() => None,
                    "messages" => Some(OrreryError::plain(CANARY)),
                    _ => Some(OrreryError::new(ErrorCode::Internal, CANARY).with_details(json!({ "why": CANARY }))),
                };
                Box::pin(async move { error.map_or(Ok(()), Err) })
            }
        });
        let run_state = || OrreryError::new(ErrorCode::RunState, CANARY);
        let (session, steer) = answers(vec![
            Err(OrreryError::plain(CANARY)),
            Err(run_state().with_details(json!({ "promptSent": false }))),
            result(SteerOutcome::NotSteered, Some(CANARY)),
            result(SteerOutcome::Unknown, Some(CANARY)),
        ]);
        let end = t.live.turn(session.clone(), "turn-0", None);
        t.send("one").await;
        settle().await;
        failing.set("claim");
        t.peer().await;
        failing.set("");
        end().await;
        // Each answer sends the batch back, so each gets a turn of its own to be tried in.
        for i in 1..=4 {
            let end = t.live.turn(session.clone(), &format!("turn-{i}"), None);
            settle().await;
            end().await;
            // The default backoff of a claim that may have reached the agent.
            t.peers.clock.advance(60_000);
        }
        assert_eq!(steer.count(), 4);
        // The operator's path too (a step with nothing waiting): a thrown RUN_STATE, then a
        // session's own reasons.
        let op = Setup::with(true, 10, 10, |_| {}).await;
        let (session, steer) = answers(vec![
            Err(run_state()),
            result(SteerOutcome::Unknown, Some(CANARY)),
            result(SteerOutcome::NextPrompt, Some(CANARY)),
            result(SteerOutcome::NotSteered, Some(CANARY)),
        ]);
        let end = op.live.turn(session, "turn-op", None);
        settle().await;
        for _ in 0..4 {
            op.live.deliver(operator("go"), None).await.unwrap();
        }
        end().await;
        assert_eq!(steer.count(), 4);
        let audits = [t.audits.take(), op.audits.take()].concat();
        assert!(audits.len() >= 10, "{audits:#?}");
        let said = format!("{audits:?}");
        assert!(!said.contains("CANARY") && !said.contains("secret.txt"));
        for reason in [
            "the mailbox could not be read (an unexpected error); the checkpoint delivers it",
            "the mailbox could not be read (INTERNAL); the checkpoint delivers it",
            "the steer failed (an unexpected error)",
            "the steer failed (RUN_STATE)",
            "the session could not take it (RUN_STATE)",
            "the session held it for its next prompt",
        ] {
            assert!(audits.iter().any(|a| a.reason.as_deref() == Some(reason)), "{reason}");
        }
    });
}

#[test]
fn sends_a_claimed_batch_back_untouched_when_it_holds_a_message_that_did_not_ask_to_steer() {
    local(async {
        // A service whose steer claim hands over anything pending: the check after the claim holds.
        let anything = |service: &mut Tampered| service.claim_via = Some(PeerDeliveredVia::Checkpoint);
        let t = Setup::with(true, 3, 2, anything).await;
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.inbox("just fyi").await;
        t.send("stop now").await;
        settle().await;
        end().await;
        assert_eq!(steer.count(), 0);
        let deliveries = t.deliveries().await;
        assert_eq!(deliveries.len(), 2);
        assert!(deliveries.iter().all(untouched), "{deliveries:?}");
        assert_eq!(t.live.steers(), 0);
    });
}

#[test]
fn leaves_inbox_messages_to_the_checkpoint_only_a_steer_request_claims() {
    local(async {
        let t = Setup::new().await;
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.inbox("just fyi").await;
        settle().await;
        assert_eq!(t.peer().await, queued("no steer request is waiting"));
        end().await;
        assert_eq!(steer.count(), 0);
        let delivery = &t.deliveries().await[0];
        assert_eq!((delivery.state, delivery.attempts), (PeerDeliveryState::Pending, 0));
    });
}

#[test]
fn queues_for_the_checkpoint_claiming_nothing_when_the_node_did_not_opt_in() {
    local(async {
        let t = Setup::with(false, 3, 2, |_| {}).await;
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        assert_eq!(
            t.peer().await,
            queued("the node did not opt in to steering (collaboration.steer)")
        );
        end().await;
        assert_eq!(steer.count(), 0);
        assert_eq!(t.deliveries().await[0].attempts, 0);
        // The checkpoint then delivers it as an inbox message.
        let claim = claim_checkpoint(&t.delivery).await.unwrap().unwrap();
        assert_eq!(claim.messages[0].intent, PeerIntent::Steer);
    });
}

#[test]
fn falls_back_to_the_checkpoint_on_a_route_with_no_native_steer() {
    local(async {
        let t = Setup::new().await;
        let end = t.live.turn(acp(), "turn-1", None);
        t.send("urgent").await;
        assert_eq!(t.peer().await, queued("the agent's route has no native steer"));
        end().await;
        let delivery = &t.deliveries().await[0];
        assert_eq!((delivery.state, delivery.attempts), (PeerDeliveryState::Pending, 0));
    });
}

#[test]
fn releases_untouched_what_the_turn_could_not_take_and_does_not_try_it_again_in_that_turn() {
    local(async {
        let t = Setup::new().await;
        let (session, steer) = always(SteerOutcome::NotSteered, Some("the turn ended"));
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        until(|| steer.count() == 1).await;
        end().await;
        assert!(untouched(&t.deliveries().await[0]));
        // Nothing went out, so no steer is counted against the bounds.
        assert_eq!(t.live.steers(), 0);
        let last = t.audits.borrow().last().cloned().unwrap();
        assert_eq!((last.outcome, last.bytes), ("queued-for-checkpoint", 0));
        assert_eq!(steer.count(), 1);
        t.peers.clock.advance(60_000);
        assert_eq!(t.redeliveries().await, [false]);
    });
}

#[test]
fn marks_a_batch_whose_steer_outcome_is_unknown_as_a_possible_repeat() {
    local(async {
        let t = Setup::new().await;
        let (session, steer) = always(SteerOutcome::Unknown, Some("no answer"));
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        until(|| steer.count() == 1).await;
        end().await;
        t.peers.clock.advance(60_000);
        assert_eq!(t.redeliveries().await, [true]);
    });
}

#[test]
fn releases_untouched_when_the_session_refused_before_anything_went_out() {
    local(async {
        let t = Setup::new().await;
        let closed = OrreryError::new(ErrorCode::RunState, "the session is closed");
        let (session, steer) = answers(vec![Err(closed.with_details(json!({ "promptSent": false })))]);
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        until(|| steer.count() == 1).await;
        end().await;
        assert!(untouched(&t.deliveries().await[0]));
    });
}

/// A session whose steers answer once the test says so.
fn held() -> (Rc<dyn AgentSession>, Rc<Steer>, Resolver<Result<SteerResult>>) {
    let (answer, resolver) = Promise::with_resolver();
    let (session, steer) = steering(move |_, _| Box::pin(answer.clone()));
    (session, steer, resolver)
}

#[test]
fn keeps_one_steer_in_flight_and_the_turns_end_waits_for_it() {
    local(async {
        let t = Setup::new().await;
        let (session, steer, answer) = held();
        let end = t.live.turn(session, "turn-1", None);
        t.send("first").await;
        until(|| steer.count() == 1).await;
        t.send("second").await;
        assert_eq!(
            t.peer().await,
            queued("a steer is already in flight; tried again when it settles")
        );
        assert_eq!(steer.count(), 1);
        let ending = start(end());
        settle().await;
        assert!(!ending.is_finished());
        answer.resolve(result(SteerOutcome::NotSteered, Some("the turn ended")));
        ending.await.unwrap();
        settle().await;
        // Ended: the second request is not tried in a turn that is over.
        assert_eq!(steer.count(), 1);
    });
}

#[test]
fn holds_to_the_bounds_and_a_peer_steer_over_them_waits_as_an_inbox_message() {
    local(async {
        let t = Setup::with(true, 3, 1, |_| {}).await;
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.send("one").await;
        until(|| steer.count() == 1).await;
        settle().await;
        assert_eq!(t.deliveries().await[0].state, PeerDeliveryState::Received);
        t.send("two").await;
        settle().await;
        assert_eq!(
            t.peer().await,
            queued("this step took 1 steer(s) in the last minute (steersPerMinute)")
        );
        assert_eq!(steer.count(), 1);
        t.peers.clock.advance(61_000);
        assert_eq!(t.peer().await.as_str(), "steered");
        end().await;
        assert_eq!(t.live.steers(), 2);
    });
}

#[test]
fn reserves_the_slot_and_the_bound_before_any_await_overlapping_attempts_steer_once() {
    local(async {
        let t = Setup::with(true, 1, 2, |_| {}).await;
        let (session, steer) = always(SteerOutcome::Steered, None);
        t.send("urgent").await;
        // The turn's start makes an attempt; two more overlap it, with no await between them.
        let end = t.live.turn(session, "turn-1", None);
        let (a, b) = (
            t.live.deliver(LiveSource::Peer, None),
            t.live.deliver(LiveSource::Peer, None),
        );
        for overlapping in [a, b] {
            assert_eq!(overlapping.await.unwrap().as_str(), "queued-for-checkpoint");
        }
        until(|| steer.count() == 1).await;
        end().await;
        assert_eq!((steer.count(), t.live.steers()), (1, 1));
        let delivery = &t.deliveries().await[0];
        assert_eq!(delivery.received_via, Some(PeerDeliveredVia::Steer));
    });
}

#[test]
fn checks_the_turn_again_before_handing_text_off_a_turn_that_ended_takes_nothing() {
    local(async {
        let t = Setup::new().await;
        let (peek_held, let_peek) = Promise::<()>::with_resolver();
        t.service.before(move |method| {
            let held = (method == "messages").then(|| peek_held.clone());
            Box::pin(async move {
                if let Some(held) = held {
                    held.await;
                }
                Ok(())
            })
        });
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        let ending = start(end());
        settle().await;
        // The turn's end waits for the attempt under way.
        assert!(!ending.is_finished());
        let_peek.resolve(());
        ending.await.unwrap();
        assert_eq!((steer.count(), t.live.steers()), (0, 0));
        let delivery = &t.deliveries().await[0];
        assert_eq!((delivery.state, delivery.attempts), (PeerDeliveryState::Pending, 0));
    });
}

#[test]
fn releases_as_a_possible_repeat_when_the_transport_fails_after_the_words_may_have_gone() {
    local(async {
        let t = Setup::new().await;
        let (session, steer) = answers(vec![Err(OrreryError::plain("connection reset"))]);
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        until(|| steer.count() == 1).await;
        end().await;
        // Counted: it may have reached the turn.
        assert_eq!(t.live.steers(), 1);
        let last = t.audits.borrow().last().cloned().unwrap();
        assert_eq!(last.outcome, "queued-for-checkpoint");
        assert_eq!(last.reason.as_deref(), Some("the steer failed (an unexpected error)"));
        t.peers.clock.advance(60_000);
        assert_eq!(t.redeliveries().await, [true]);
    });
}

#[test]
fn shares_the_bounds_with_an_operator_by_identity_a_peer_steer_given_back_frees_its_own_share() {
    local(async {
        let t = Setup::with(true, 5, 2, |_| {}).await;
        let (peers_answer, answer_peer) = Promise::with_resolver();
        let (session, steer) = steering(move |_, options| match options.from {
            SteerFrom::Peer => Box::pin(peers_answer.clone()),
            SteerFrom::Person => Box::pin(async { result(SteerOutcome::Steered, None) }),
        });
        let go_on = async || t.live.deliver(operator("go on"), None).await.unwrap();
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await; // the peer's share, taken at t0
        until(|| steer.count() == 1).await;
        t.peers.clock.advance(50_000);
        assert_eq!(go_on().await.as_str(), "steered"); // t0 + 50 s
        answer_peer.resolve(result(SteerOutcome::NotSteered, Some("the turn ended")));
        until(|| t.live.steers() == 1).await;
        t.peers.clock.advance(20_000);
        // The operator's share (t0 + 50 s) is still within the minute; the peer's was given back.
        assert_eq!(go_on().await.as_str(), "steered");
        assert!(refusal(go_on().await).1.contains("steersPerMinute"));
        end().await;
    });
}

// ------------------------------------------------------------ an operator's guidance

fn operator(text: &str) -> LiveSource {
    LiveSource::Operator(OperatorGuidance {
        principal_id: "user_1".into(),
        text: text.into(),
        actor: None,
        route: None,
    })
}

/// A step outside any group, on a clock and with an audit of its own.
struct Alone {
    live: StepLiveDelivery,
    clock: FakeClock,
    audits: Audits,
}

fn alone(steer: bool, per_step: i64, per_minute: i64) -> Alone {
    let (clock, audits) = (FakeClock::new(), Audits::default());
    let target = LiveTarget {
        step_run_id: "s".into(),
        node_id: "n".into(),
        steer,
        peers: None,
    };
    let live = create_live_delivery(target, bounds(per_step, per_minute, &clock, &audits));
    Alone { live, clock, audits }
}

impl Alone {
    async fn say(&self, text: &str) -> LiveOutcome {
        self.live.deliver(operator(text), None).await.unwrap()
    }

    fn queued(&self) -> Vec<String> {
        let queued = self.live.take_queued().into_iter();
        queued.map(|guidance| guidance.text).collect()
    }
}

fn refusal(outcome: LiveOutcome) -> (ErrorCode, String) {
    match outcome {
        LiveOutcome::Refused(LiveRefusal { code, reason }) => (code, reason),
        other => panic!("not refused: {other:?}"),
    }
}

fn steered() -> LiveOutcome {
    LiveOutcome::Steered {
        message_ids: vec![],
        uncertain: None,
    }
}

const QUEUED: &str = "queued-for-checkpoint";

#[test]
fn refuses_a_peer_source_on_a_step_that_is_not_in_a_collaboration_group() {
    local(async {
        let t = alone(true, 3, 2);
        let outcome = t.live.deliver(LiveSource::Peer, None).await.unwrap();
        assert_eq!(refusal(outcome).0, ErrorCode::PeerUnsupported);
    });
}

#[test]
fn steers_a_step_outside_any_group_framed_as_a_persons_guidance_by_the_session() {
    local(async {
        let t = alone(true, 3, 2);
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        assert_eq!(t.say("  use the small fixture ").await, steered());
        end().await;
        let expected = ("use the small fixture".to_owned(), SteerFrom::Person, true);
        assert_eq!(*steer.calls.borrow(), [expected]);
    });
}

#[test]
fn refuses_without_the_nodes_opt_in_and_over_the_bounds() {
    local(async {
        let off = alone(false, 3, 2);
        assert_eq!(refusal(off.say("hi").await).0, ErrorCode::NotSupported);
        let t = alone(true, 1, 2);
        let (session, _) = always(SteerOutcome::Steered, None);
        let _end = t.live.turn(session, "turn-1", None);
        assert_eq!(t.say("one-thing").await, steered());
        let (code, reason) = refusal(t.say("two").await);
        assert_eq!(code, ErrorCode::PeerLimit);
        assert!(reason.contains("steersPerStep"));
        let audits = t.audits.borrow();
        let seen: Vec<_> = (audits.iter())
            .map(|a| (a.source, a.principal_id.as_deref(), a.outcome))
            .collect();
        let by = |outcome| (LiveSourceKind::Operator, Some("user_1"), outcome);
        assert_eq!(seen, [by("steered"), by("refused")]);
        assert!(!format!("{audits:?}").contains("one-thing"));
    });
}

#[test]
fn queues_for_the_next_prompt_on_a_route_with_no_native_steer_or_with_no_turn_running() {
    local(async {
        let t = alone(true, 3, 2);
        let held = LiveOutcome::QueuedForCheckpoint {
            reason: "no turn is running".into(),
            message_ids: vec![],
            held_here: true,
        };
        assert_eq!(t.say("before any turn").await, held);
        let end = t.live.turn(acp(), "turn-1", None);
        assert_eq!(t.say("on ACP").await.as_str(), QUEUED);
        end().await;
        let taken = t.live.take_queued();
        assert_eq!(
            taken[0].text,
            "A person sent you this guidance while you work: before any turn"
        );
        assert_eq!(taken[1].text, "A person sent you this guidance while you work: on ACP");
        assert_eq!(t.queued(), [""; 0]);
        assert_eq!(t.live.steers(), 0);
        // What a prompt took and never handed over goes back ahead of what came since.
        t.live.requeue(taken[1..].to_vec());
        t.live.requeue(taken[..1].to_vec());
        assert_eq!(t.live.take_queued(), taken);
    });
}

#[test]
fn reports_a_session_that_held_the_words_itself_as_queued_and_an_unknown_answer_as_uncertain() {
    local(async {
        let t = alone(true, 3, 5);
        let (holds, _) = always(SteerOutcome::NextPrompt, Some("the turn ended"));
        let end = t.live.turn(holds, "turn-1", None);
        assert_eq!(t.say("a").await, queued("the turn ended"));
        end().await;
        assert_eq!(t.queued(), [""; 0]);
        let (unknown, _) = always(SteerOutcome::Unknown, Some("no answer"));
        let end = t.live.turn(unknown, "turn-2", None);
        let uncertain = LiveOutcome::Steered {
            message_ids: vec![],
            uncertain: Some("no answer".into()),
        };
        assert_eq!(t.say("b").await, uncertain);
        end().await;
        assert_eq!(t.live.steers(), 1);
    });
}

#[test]
fn counts_steered_session_held_and_queued_guidance_against_one_budget_and_refuses_the_next() {
    local(async {
        let t = alone(true, 3, 10);
        let (session, steer) = answers(vec![
            result(SteerOutcome::Steered, None),
            result(SteerOutcome::NextPrompt, Some("the turn is wrapping up")),
            result(SteerOutcome::NotSteered, Some("between tool calls")),
        ]);
        let end = t.live.turn(session, "turn-1", None);
        for (text, outcome) in [("one", "steered"), ("two", QUEUED), ("three", QUEUED)] {
            assert_eq!(t.say(text).await.as_str(), outcome);
        }
        // Three admitted (one steered, one the session holds, one queued here): the fourth goes
        // nowhere.
        let (code, reason) = refusal(t.say("four").await);
        assert_eq!(code, ErrorCode::PeerLimit);
        assert!(reason.contains("steersPerStep"));
        end().await;
        assert_eq!(steer.count(), 3);
        assert_eq!(t.queued(), ["A person sent you this guidance while you work: three"]);
        // Held guidance is admitted, not a steer; taking it into a prompt does not give its share
        // back.
        assert_eq!(t.live.steers(), 1);
        let (session, _) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-2", None);
        assert_eq!(refusal(t.say("five").await).0, ErrorCode::PeerLimit);
        end().await;
        let audits = t.audits.borrow();
        let outcomes: Vec<_> = audits.iter().map(|a| a.outcome).collect();
        assert_eq!(outcomes, ["steered", QUEUED, QUEUED, "refused", "refused"]);
    });
}

#[test]
fn bounds_a_route_with_no_native_steer_queued_guidance_stops_at_steers_per_step() {
    local(async {
        let t = alone(true, 2, 10);
        let _end = t.live.turn(acp(), "turn-1", None);
        for text in ["a", "b"] {
            assert_eq!(t.say(text).await.as_str(), QUEUED);
        }
        assert!(refusal(t.say("c").await).1.contains("steersPerStep"));
        assert_eq!(t.queued().len(), 2);
        assert_eq!(refusal(t.say("d").await).0, ErrorCode::PeerLimit);
        assert_eq!(t.queued(), [""; 0]);
    });
}

#[test]
fn bounds_queued_and_native_guidance_together_per_minute_on_the_steps_clock() {
    local(async {
        let t = alone(true, 10, 2);
        // Queued before any turn runs, then steered into one: two in the minute.
        assert_eq!(t.say("queued").await.as_str(), QUEUED);
        let (session, _) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.clock.advance(30_000);
        assert_eq!(t.say("steered").await, steered());
        assert!(refusal(t.say("over").await).1.contains("steersPerMinute"));
        // The queued one's share leaves the minute; the steered one's is still in it.
        t.clock.advance(30_001);
        assert_eq!(t.say("again").await, steered());
        assert_eq!(refusal(t.say("over again").await).0, ErrorCode::PeerLimit);
        end().await;
        assert_eq!(t.queued(), ["A person sent you this guidance while you work: queued"]);
    });
}

#[test]
fn gives_the_share_back_for_guidance_that_surely_went_nowhere() {
    local(async {
        let t = alone(true, 1, 10);
        let unsent = |code, message: &str| OrreryError::new(code, message).with_details(json!({ "promptSent": false }));
        let (session, _) = answers(vec![
            Err(unsent(ErrorCode::RunState, "closed")),
            Err(unsent(ErrorCode::AgentProtocol, "no answer")),
            result(SteerOutcome::NotSteered, None),
        ]);
        let end = t.live.turn(session, "turn-1", None);
        assert_eq!(refusal(t.say("   ").await).0, ErrorCode::NotSupported);
        assert_eq!(refusal(t.say("closed").await).0, ErrorCode::RunState);
        assert_eq!(code(t.live.deliver(operator("lost"), None).await), "AGENT_PROTOCOL");
        // None of those were admitted: the one share is still free, and this one takes it.
        assert_eq!(t.say("held").await.as_str(), QUEUED);
        assert_eq!(refusal(t.say("over").await).0, ErrorCode::PeerLimit);
        end().await;
    });
}

#[test]
fn held_guidance_leaves_a_peer_steer_for_the_checkpoint() {
    local(async {
        let t = Setup::with(true, 1, 10, |_| {}).await;
        // Held before the turn: it takes the visit's one share.
        let held = t.live.deliver(operator("wait for review"), None).await.unwrap();
        assert_eq!(held.as_str(), QUEUED);
        let (session, steer) = always(SteerOutcome::Steered, None);
        let end = t.live.turn(session, "turn-1", None);
        t.send("urgent").await;
        settle().await;
        end().await;
        // The peer's steer request was never claimed: it waits, pending, for the checkpoint.
        assert_eq!(steer.count(), 0);
        assert_eq!(states_of(&t.peers, &t.rx).await, [PeerDeliveryState::Pending]);
        let audits = t.audits.borrow();
        let peers: Vec<_> = audits.iter().filter(|a| a.source == LiveSourceKind::Peer).collect();
        assert_eq!(peers.len(), 1, "{peers:?}");
        assert_eq!(peers[0].outcome, QUEUED);
        assert!(peers[0].reason.as_deref().unwrap().contains("steersPerStep"));
    });
}
