//! A person's guidance into a running turn (#1174).

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, Promise, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{
    AgentSession, LiveControlScope, LiveSessionControl, LiveSessionControlOutcome, LiveSessionControls, SteerDelivery,
    SteerFrom, SteerOptions, SteerOutcome, SteerResult, TurnResult,
};
use orrery_js::json::to_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_session_fixture::*;
use crate::start::start;

fn guide(text: &str) -> String {
    format!("A person sent you this guidance while you work: {text}")
}

/// A Codex whose turns run until the test has them end, and that steers none of them.
fn long_turns() -> Answers {
    playing(|_, _| {}, "none")
}

/// [`long_turns`], where the first turn takes guidance.
fn steerable() -> Answers {
    long_turns().with("turn/steer", json!({ "turnId": "turn_1" }))
}

/// [`steerable`], where the test answers turn/start itself, with [`answer_start`].
fn unanswered() -> Answers {
    steerable().silent("turn/start")
}

fn answer_start(peer: &Proc) {
    peer.answer(&peer.all("turn/start")[0], in_progress("turn_1"));
}

/// The texts of each `method` request's input.
fn texts(peer: &Proc, method: &str) -> Vec<Value> {
    let sent = peer.all(method);
    let texts = sent.iter().map(|m| {
        let input = m["params"]["input"].as_array().expect("an input");
        input.iter().map(|item| item["text"].clone()).collect()
    });
    texts.collect()
}

/// Prompt, and wait until the `n`th turn runs.
async fn running(session: &Rc<dyn AgentSession>, peer: &Rc<Proc>, text: &str) -> Promise<Result<TurnResult>> {
    let n = peer.count("turn/start") + 1;
    let turn = prompt(session, text);
    started(peer, n).await;
    turn
}

/// The turn that runs ends, as Codex says.
async fn finished(peer: &Rc<Proc>, turn: Promise<Result<TurnResult>>) {
    completed(peer, &format!("turn_{}", peer.count("turn/start")));
    assert_eq!(turn.await.unwrap().stop_reason, StopReason::EndTurn);
}

/// A whole turn: what it was sent.
async fn next_turn(session: &Rc<dyn AgentSession>, peer: &Rc<Proc>, text: &str) -> Value {
    let turn = running(session, peer, text).await;
    finished(peer, turn).await;
    texts(peer, "turn/start").pop().unwrap()
}

/// Steer without waiting for where it went.
fn steering(session: &Rc<dyn AgentSession>, text: &'static str, options: SteerOptions) -> Promise<Result<SteerResult>> {
    let session = session.clone();
    start(async move { session.steering().expect("steering").steer(text, options).await })
}

async fn steer(session: &Rc<dyn AgentSession>, text: &'static str) -> Result<SteerResult> {
    steering(session, text, SteerOptions::default()).await
}

fn until_aborted(signal: AbortSignal) -> SteerOptions {
    SteerOptions {
        signal: Some(signal),
        ..SteerOptions::default()
    }
}

/// Framed messages of peers, which nothing holds for the next prompt (#1854).
fn from_peer() -> SteerOptions {
    SteerOptions {
        from: SteerFrom::Peer,
        hold_for_next: false,
        ..SteerOptions::default()
    }
}

fn live(session: &Rc<dyn AgentSession>) -> Rc<dyn LiveSessionControls> {
    session.live_controls().expect("live controls")
}

fn words(text: &str) -> LiveSessionControl {
    LiveSessionControl::Steer { text: text.to_owned() }
}

fn delivered(record: &str, delivery: SteerDelivery) -> LiveSessionControlOutcome {
    LiveSessionControlOutcome {
        record: record.to_owned(),
        delivery: Some(delivery),
    }
}

fn held_for_next() -> LiveSessionControlOutcome {
    delivered("guidance held for the next prompt", SteerDelivery::NextPrompt)
}

/// A step that holds the session until the cell says no.
fn step() -> (LiveControlScope, Rc<Cell<bool>>) {
    let holds = Rc::new(Cell::new(true));
    let held = holds.clone();
    let scope = LiveControlScope {
        held: Rc::new(move || held.get()),
    };
    (scope, holds)
}

#[test]
fn steers_the_running_turn_with_the_persons_words_bound_to_that_turn() {
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let turn = running(&session, &peer, "go").await;
        let steered = steer(&session, "  look at the failing test first ").await.unwrap();
        assert_eq!(steered.outcome, SteerOutcome::Steered);
        assert_eq!(steered.reason, None);
        assert_eq!(
            peer.params("turn/steer"),
            json!({
                "threadId": "thr_1",
                "expectedTurnId": "turn_1",
                "input": [{ "type": "text", "text": guide("look at the failing test first"), "text_elements": [] }],
            })
        );
        finished(&peer, turn).await;
        session.close().await.unwrap();
    });
}

#[test]
fn takes_guidance_as_a_live_control_and_its_record_never_repeats_the_words() {
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        let (live, peer) = (live(&session), s.peer());
        // No turn yet: the words wait for the next prompt.
        let held = live.apply(words("use the small fixture"), None).await.unwrap();
        assert_eq!(held, held_for_next());
        let turn = running(&session, &peer, "go").await;
        assert_eq!(
            texts(&peer, "turn/start"),
            [json!([guide("use the small fixture"), "go"])]
        );
        assert_eq!(
            live.apply(words("secret plan B"), None).await.unwrap(),
            delivered("guidance sent into the running turn", SteerDelivery::Steered)
        );
        assert_eq!(texts(&peer, "turn/steer"), [json!([guide("secret plan B")])]);
        finished(&peer, turn).await;
        session.close().await.unwrap();
    });
}

#[test]
fn reports_where_a_live_controls_words_went_only_as_codex_answered_refused_is_next_prompt_an_unnamed_turn_unknown() {
    // #1887
    let unnamed = long_turns().with("turn/steer", json!({ "turnId": "turn_other" }));
    let unconfirmed = "guidance sent, but Codex did not confirm the running turn took it";
    local(async {
        for (codex, outcome) in [
            // Codex refuses the steer (a review or compaction turn): the words wait for the next prompt.
            (long_turns(), held_for_next()),
            // Codex answers without naming the turn the steer was bound to: never claimed as steered.
            (unnamed, delivered(unconfirmed, SteerDelivery::Unknown)),
        ] {
            let s = scripted(codex);
            let session = open(&s, |_| {}).await.unwrap();
            let turn = running(&session, &s.peer(), "go").await;
            let went = live(&session).apply(words("not now"), None).await.unwrap();
            assert_eq!(went, outcome);
            finished(&s.peer(), turn).await;
            session.close().await.unwrap();
        }
    });
}

#[test]
fn drops_a_steps_unsent_guidance_when_it_lets_go_of_a_pooled_session_the_next_steps_first_prompt_does_not_carry_it() {
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        let live = live(&session);
        // Step A holds the session (as the engine's registry does), queues guidance with no turn running, and ends.
        let (scope, holds) = step();
        let a = live.checkpoint().unwrap();
        let held = live.apply(words("only for step A"), Some(scope)).await.unwrap();
        assert_eq!(held, held_for_next());
        // A decline note queued outside any step's controls is not the step's and stays.
        steer(&session, "a decline note").await.unwrap();
        holds.set(false);
        assert_eq!(
            to_value(&a.restore().await.unwrap()),
            json!([{ "kind": "steer", "record": "guidance the step held for its next prompt dropped unsent (1)" }])
        );
        // Step B takes the session: its first prompt carries none of A's guidance.
        let b = live.checkpoint().unwrap();
        assert_eq!(
            next_turn(&session, &s.peer(), "step B").await,
            json!([guide("a decline note"), "step B"])
        );
        assert!(b.restore().await.unwrap().is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn delivers_guidance_a_step_queued_with_that_steps_own_next_prompt_and_has_nothing_to_drop_after() {
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        let live = live(&session);
        let (scope, holds) = step();
        let checkpoint = live.checkpoint().unwrap();
        live.apply(words("use the small fixture"), Some(scope)).await.unwrap();
        assert_eq!(
            next_turn(&session, &s.peer(), "go").await,
            json!([guide("use the small fixture"), "go"])
        );
        holds.set(false);
        assert!(checkpoint.restore().await.unwrap().is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn sends_no_guidance_once_the_step_let_go_of_the_session() {
    local(async {
        let s = scripted(unanswered());
        let session = open(&s, |_| {}).await.unwrap();
        let (live, peer) = (live(&session), s.peer());
        let turn = running(&session, &peer, "go").await;
        let (scope, holds) = step();
        let sent = start(async move { live.apply(words("too late"), Some(scope)).await });
        settle().await;
        holds.set(false);
        answer_start(&peer);
        assert_fails(sent.await, json!({ "code": "RUN_STATE" }));
        assert!(!peer.was_sent("turn/steer"));
        finished(&peer, turn).await;
        session.close().await.unwrap();
    });
}

#[test]
fn waits_for_turn_starts_answer_to_bind_the_steer_to_the_turns_id() {
    local(async {
        let s = scripted(unanswered());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let turn = running(&session, &peer, "go").await;
        let steered = steering(&session, "smaller diff please", SteerOptions::default());
        settle().await;
        assert!(!peer.was_sent("turn/steer"));
        answer_start(&peer);
        assert_eq!(steered.await.unwrap().outcome, SteerOutcome::Steered);
        assert_eq!(peer.params("turn/steer")["expectedTurnId"], "turn_1");
        finished(&peer, turn).await;
        session.close().await.unwrap();
    });
}

#[test]
fn holds_the_words_for_the_next_prompt_when_codex_will_not_steer_the_turn() {
    local(async {
        let s = scripted(long_turns());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let turn = running(&session, &peer, "first").await;
        let steered = steer(&session, "use the fixture").await.unwrap();
        assert_eq!(steered.outcome, SteerOutcome::NextPrompt);
        finished(&peer, turn).await;
        assert_eq!(
            next_turn(&session, &peer, "second").await,
            json!([guide("use the fixture"), "second"])
        );
        session.close().await.unwrap();
    });
}

#[test]
fn holds_the_words_for_the_next_prompt_when_no_turn_is_running() {
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        assert_eq!(
            steer(&session, "then add a test").await.unwrap(),
            SteerResult {
                outcome: SteerOutcome::NextPrompt,
                reason: Some("no turn is running".to_owned()),
            }
        );
        assert!(!s.peer().was_sent("turn/steer"));
        assert_eq!(
            next_turn(&session, &s.peer(), "go").await,
            json!([guide("then add a test"), "go"])
        );
        session.close().await.unwrap();
    });
}

#[test]
fn steers_orrerys_framed_peer_messages_as_they_are_unframed_as_a_persons() {
    // #1854
    const FRAMED: &str = "--- Messages from other agents ---\n| hi";
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let turn = running(&session, &peer, "go").await;
        let steered = steering(&session, FRAMED, from_peer()).await.unwrap();
        assert_eq!(steered.outcome, SteerOutcome::Steered);
        assert_eq!(texts(&peer, "turn/steer"), [json!([FRAMED])]);
        finished(&peer, turn).await;
        session.close().await.unwrap();
    });
}

#[test]
fn holds_nothing_with_hold_for_next_false_the_caller_keeps_what_no_turn_took() {
    // #1854
    local(async {
        let s = scripted(long_turns());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let idle = steering(&session, "peer block", from_peer()).await.unwrap();
        assert_eq!(idle.outcome, SteerOutcome::NotSteered);
        let turn = running(&session, &peer, "first").await;
        // Codex refuses the steer: not held either.
        let refused = steering(&session, "peer block 2", from_peer()).await.unwrap();
        assert_eq!(refused.outcome, SteerOutcome::NotSteered);
        finished(&peer, turn).await;
        next_turn(&session, &peer, "second").await;
        assert_eq!(texts(&peer, "turn/start"), [json!(["first"]), json!(["second"])]);
        session.close().await.unwrap();
    });
}

#[test]
fn sends_and_holds_nothing_for_a_call_cancelled_before_it_starts_idle_or_with_a_turn_running() {
    local(async {
        let s = scripted(steerable());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let closed = AbortController::new();
        closed.abort("the person closed the box");
        // Idle: nothing is held for the next prompt.
        let idle = steering(&session, "then add a test", until_aborted(closed.signal())).await;
        assert_fails(idle, json!({ "code": "CANCELLED" }));
        // A turn running: nothing reaches it.
        let turn = running(&session, &peer, "go").await;
        let late = steering(&session, "look here", until_aborted(closed.signal())).await;
        assert_fails(late, json!({ "code": "CANCELLED" }));
        finished(&peer, turn).await;
        assert!(!peer.was_sent("turn/steer"));
        next_turn(&session, &peer, "again").await;
        assert_eq!(texts(&peer, "turn/start"), [json!(["go"]), json!(["again"])]);
        session.close().await.unwrap();
    });
}

#[test]
fn sends_nothing_once_cancelled_while_it_waits_for_the_turns_id() {
    local(async {
        let s = scripted(unanswered());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let turn = running(&session, &peer, "go").await;
        let abort = AbortController::new();
        let steered = steering(&session, "smaller diff please", until_aborted(abort.signal()));
        settle().await;
        abort.abort("no longer");
        assert_fails(steered.await, json!({ "code": "CANCELLED" }));
        answer_start(&peer);
        finished(&peer, turn).await;
        assert!(!peer.was_sent("turn/steer"));
        session.close().await.unwrap();
    });
}

#[test]
fn holds_no_second_copy_when_codexs_answer_does_not_confirm_the_turn_or_a_refusal_comes_after_the_cancel() {
    local(async {
        for answer in [json!({ "turnId": "turn_other" }), json!({}), Value::Null] {
            let s = scripted(long_turns().with("turn/steer", answer.clone()));
            let session = open(&s, |_| {}).await.unwrap();
            let peer = s.peer();
            let turn = running(&session, &peer, "go").await;
            let steered = steer(&session, "look here").await.unwrap();
            assert_eq!(steered.outcome, SteerOutcome::Unknown);
            finished(&peer, turn).await;
            // The unconfirmed words may have reached the turn: they are not sent again.
            assert_eq!(next_turn(&session, &peer, "again").await, json!(["again"]), "{answer}");
            session.close().await.unwrap();
        }
        // Refused, but only after the caller cancelled: the call ends cancelled and holds nothing.
        let abort = AbortController::new();
        let signal = abort.signal();
        let s = scripted(long_turns().on("turn/steer", move |request, peer| {
            abort.abort("no longer");
            let (request, peer) = (request.clone(), peer.clone());
            later(move || peer.refuse(&request, -32600, "not steerable"));
            None
        }));
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let turn = running(&session, &peer, "go").await;
        let steered = steering(&session, "look here", until_aborted(signal)).await;
        assert_fails(steered, json!({ "code": "CANCELLED" }));
        finished(&peer, turn).await;
        assert_eq!(next_turn(&session, &peer, "again").await, json!(["again"]));
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_empty_words_and_a_closed_session() {
    local(async {
        let s = scripted(long_turns());
        let session = open(&s, |_| {}).await.unwrap();
        assert_fails(steer(&session, "   ").await, json!({ "code": "NOT_SUPPORTED" }));
        session.close().await.unwrap();
        assert_fails(steer(&session, "anything").await, json!({ "code": "RUN_STATE" }));
    });
}
