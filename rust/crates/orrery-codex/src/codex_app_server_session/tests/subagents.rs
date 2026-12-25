//! Codex subagent threads (#1183).

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, Promise, Resolver, Result};
use orrery_contracts::acp::StopReason;
use orrery_js::json::{stringify, to_value};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_session_fixture::*;

const SUB: &str = "sub_1";
const SUB_TURN: &str = "sub_1_turn";

fn spawned(peer: &Proc) {
    spawned_as(peer, SUB, "/root/worker");
}

/// Codex says that the turn started the subagent `sub`.
fn spawned_as(peer: &Proc, sub: &str, path: &str) {
    let activity = json!({
        "type": "subAgentActivity",
        "id": "call_s",
        "kind": "started",
        "agentThreadId": sub,
        "agentPath": path,
        "model": null,
    });
    started_item(peer, "turn_1", activity);
}

fn sub_turn(peer: &Proc, phase: &str) {
    sub_turn_of(peer, phase, SUB, "turn_1");
}

/// A turn of `sub` started or completed, for the turn `root` of the session's thread.
fn sub_turn_of(peer: &Proc, phase: &str, sub: &str, root: &str) {
    let status = if phase == "started" { "inProgress" } else { "completed" };
    let turn = json!({ "id": format!("{sub}_turn"), "rootTurnId": root, "status": status, "error": null });
    peer.notify(&format!("turn/{phase}"), json!({ "threadId": sub, "turn": turn }));
}

fn sub_item(peer: &Proc, phase: &str, item: Value) {
    peer.notify(
        &format!("item/{phase}"),
        json!({ "threadId": SUB, "turnId": SUB_TURN, "item": item }),
    );
}

/// The subagent asks to run a command.
fn sub_ask(over: Value) -> Value {
    merged(
        json!({
            "kind": "command",
            "threadId": SUB,
            "turnId": SUB_TURN,
            "itemId": "call_1",
            "startedAtMs": 1,
            "environmentId": "local",
            "command": "/bin/bash -lc 'touch child.txt'",
            "cwd": cwd(),
            "reason": "the subagent's work",
            "commandActions": [{ "type": "unknown", "command": "touch child.txt" }],
        }),
        over,
    )
}

/// The thread's turn, or one of a subagent's, ends as interrupted at once.
fn ended_at_once(request: &Value, peer: &Rc<Proc>) -> Option<Value> {
    let params = &request["params"];
    let turn = json!({ "id": params["turnId"], "status": "interrupted", "error": null });
    peer.notify(
        "turn/completed",
        json!({ "threadId": params["threadId"], "turn": turn }),
    );
    Some(json!({}))
}

/// Codex ends an interrupted turn of the thread, and never one of a subagent's.
fn sub_goes_on(request: &Value, peer: &Rc<Proc>) -> Option<Value> {
    if request["params"]["threadId"] == "thr_1" {
        return ended_at_once(request, peer);
    }
    Some(json!({}))
}

/// Turns of the thread `turn_1` in which a subagent acts as `play` has it, and then the parent turn
/// ends.
fn with_subagent<W: Future<Output = ()> + 'static>(play: impl Fn(Rc<Proc>) -> W + 'static) -> Answers {
    base()
        .on("turn/interrupt", ended_at_once)
        .on("turn/start", move |_, peer| {
            let (peer, playing) = (peer.clone(), play(peer.clone()));
            orrery_base::spawn(async move {
                playing.await;
                completed(&peer, "turn_1");
            });
            Some(in_progress("turn_1"))
        })
}

fn interrupts(peer: &Proc) -> Vec<Value> {
    peer.all("turn/interrupt").iter().map(|m| m["params"].clone()).collect()
}

fn the_sub_turn() -> Value {
    json!({ "threadId": SUB, "turnId": SUB_TURN })
}

fn allowing() -> orrery_contracts::agents::AgentSpec {
    with_policy(json!({ "default": "allow" }))
}

fn reason(reason: &str) -> Value {
    json!({ "details": { "reason": reason } })
}

#[test]
fn decides_a_subagents_ask_with_the_same_policy_names_the_subagent_to_the_person_and_keeps_its_calls_apart() {
    local(async {
        let person = Person::new();
        let s = scripted(with_subagent(|peer| async move {
            let command = json!({
                "type": "commandExecution",
                "id": "call_1",
                "command": "/bin/bash -lc 'touch child.txt'",
                "cwd": cwd(),
                "commandActions": [],
                "status": "inProgress",
            });
            spawned(&peer);
            sub_turn(&peer, "started");
            sub_item(&peer, "started", command.clone());
            peer.ask("ask_1", COMMAND_ASK, sub_ask(json!({}))).await;
            // A command the policy denies is declined without asking anybody.
            let denied = json!({
                "itemId": "call_2",
                "command": "/bin/bash -lc 'curl example.com'",
                "commandActions": [],
            });
            peer.ask("ask_2", COMMAND_ASK, sub_ask(denied)).await;
            let ran = json!({ "status": "completed", "exitCode": 0 });
            sub_item(&peer, "completed", merged(command, ran));
            // The subagent's own words go to its parent, not into the step.
            let words = json!({ "type": "agentMessage", "id": "m_sub", "text": "child done", "phase": null });
            sub_item(&peer, "completed", words);
            sub_turn(&peer, "completed");
        }));
        let updates: Seen<Value> = Seen::new();
        let seen = updates.clone();
        let session = open(&s, |o| {
            o.ask_permission = person.says("accept");
            o.on_update = Some(Rc::new(move |update| seen.push(to_value(&update.raw))));
            // Anchored on the call as Codex asked it: the subagent's name is shown, never decided on.
            let curl = json!({ "kind": "execute", "titlePattern": "^/bin/bash -lc 'curl" });
            o.agent = with_policy(json!({
                "rules": [{ "match": curl, "decision": "deny" }],
                "default": "ask",
            }));
        })
        .await
        .unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        let answer = |id: &str| s.peer().reply(id).unwrap()["result"].clone();
        assert_eq!(answer("ask_1"), json!({ "decision": "accept" }));
        assert_eq!(answer("ask_2"), json!({ "decision": "decline" }));
        assert_eq!(person.asked.len(), 1);
        let shown = person.asked.at(0)["toolCall"].clone();
        assert_eq!(shown["title"], "/root/worker: /bin/bash -lc 'touch child.txt'");
        assert_contains(&stringify(&shown["content"]), "Asked by Codex subagent /root/worker");
        assert_eq!(
            shown["_meta"],
            json!({ "orrery": { "subagent": { "threadId": SUB, "path": "/root/worker" } } })
        );
        for expected in [
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "subagent:sub_1",
                "title": "Codex subagent /root/worker",
            }),
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "sub_1:call_1",
                "title": "/root/worker: touch child.txt",
            }),
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "sub_1:call_1" }),
        ] {
            find(&updates.all(), expected);
        }
        assert!(!stringify(&updates.all()).contains("child done"));
        // Nothing of the subagent's needed stopping: its turn had ended.
        assert!(!s.peer().was_sent("turn/interrupt"));
        session.close().await.unwrap();
    });
}

#[test]
fn declines_an_ask_from_a_thread_codex_never_reported_starting_or_from_a_subagent_turn_for_another_turn() {
    local(async {
        let person = Person::new();
        let s = scripted(with_subagent(|peer| async move {
            // Never reported started: not this session's.
            let stranger = sub_ask(json!({ "threadId": "stranger" }));
            peer.ask("ask_1", COMMAND_ASK, stranger).await;
            spawned(&peer);
            // A subagent turn for another turn of the thread.
            sub_turn_of(&peer, "started", SUB, "turn_0");
            peer.ask("ask_2", COMMAND_ASK, sub_ask(json!({}))).await;
        }));
        let session = open(&s, |o| {
            o.ask_permission = person.says("accept");
            o.agent = allowing();
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        for id in ["ask_1", "ask_2"] {
            assert_eq!(s.peer().replied(id).await, json!({ "decision": "decline" }));
        }
        assert!(person.asked.is_empty());
        // The turn for another turn was stopped as soon as it started.
        assert_eq!(interrupts(&s.peer())[0], the_sub_turn());
        session.close().await.unwrap();
    });
}

#[test]
fn stops_a_subagent_still_working_when_the_parent_turn_ends_and_waits_for_codex_to_report_it_ended() {
    local(async {
        let first = Rc::new(Cell::new(true));
        let s = scripted(with_subagent(move |peer| {
            let works = first.replace(false);
            async move {
                if works {
                    spawned(&peer);
                    sub_turn(&peer, "started");
                }
            }
        }));
        let session = open(&s, |o| o.agent = allowing()).await.unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(interrupts(&s.peer()), [the_sub_turn()]);
        // It ended, so the next prompt is taken.
        let next = prompt(&session, "again").await.unwrap();
        assert_eq!(next.stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

#[test]
fn takes_no_further_prompt_once_a_stopped_subagents_command_is_reported_to_have_run_to_completion() {
    local(async {
        let command = |status: &str| {
            let mut item = json!({
                "type": "commandExecution",
                "id": "call_c",
                "command": "sleep 3",
                "cwd": cwd(),
                "commandActions": [],
                "status": status,
            });
            if status == "completed" {
                item["exitCode"] = json!(0);
            }
            item
        };
        let s = scripted(
            with_subagent(move |peer| async move {
                spawned(&peer);
                sub_turn(&peer, "started");
                sub_item(&peer, "started", command("inProgress"));
            })
            .on("turn/interrupt", move |request, peer| {
                // Codex lets the running command finish, then ends the turn.
                sub_item(peer, "completed", command("completed"));
                ended_at_once(request, peer)
            }),
        );
        let session = open(&s, |o| o.agent = allowing()).await.unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_fails(prompt(&session, "again").await, reason("codex-cancel-not-carried-out"));
        session.close().await.unwrap();
    });
}

#[test]
fn takes_no_further_prompt_while_a_stopped_subagents_turn_or_command_is_not_reported_ended() {
    local(async {
        let working = with_subagent(|peer| async move {
            if peer.count("turn/start") == 1 {
                spawned(&peer);
                sub_turn(&peer, "started");
            }
        });
        let s = scripted(working.on("turn/interrupt", sub_goes_on));
        let session = open(&s, |o| {
            o.agent = allowing();
            o.cancel_grace_ms = Some(30);
        })
        .await
        .unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_fails(prompt(&session, "again").await, reason("codex-cancel-unconfirmed"));
        // Codex reports it ended: prompts are taken again.
        sub_turn(&s.peer(), "completed");
        settle().await;
        let next = prompt(&session, "again").await.unwrap();
        assert_eq!(next.stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

#[test]
fn interrupts_the_subagents_turns_with_a_cancelled_parent_turn() {
    local(async {
        let s = scripted(
            base()
                .on("turn/interrupt", ended_at_once)
                .with("turn/start", in_progress("turn_1")),
        );
        let session = open(&s, |o| o.agent = allowing()).await.unwrap();
        let abort = AbortController::new();
        let turn = prompt_until(&session, "go", abort.signal());
        started(&s.peer(), 1).await;
        spawned(&s.peer());
        sub_turn(&s.peer(), "started");
        settle().await;
        abort.abort("stop");
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        let sent = interrupts(&s.peer());
        assert!(sent.contains(&json!({ "threadId": "thr_1", "turnId": "turn_1" })));
        assert!(sent.contains(&the_sub_turn()));
        session.close().await.unwrap();
    });
}

#[test]
fn never_allows_a_subagents_ask_still_being_decided_once_its_turn_ends_or_is_replaced_by_another_of_its_turns() {
    fn replaced(peer: &Proc) {
        let turn = json!({ "id": "sub_1_turn_2", "rootTurnId": "turn_1", "status": "inProgress", "error": null });
        peer.notify("turn/started", json!({ "threadId": SUB, "turn": turn }));
    }
    fn over(peer: &Proc) {
        sub_turn(peer, "completed");
    }
    local(async {
        for change in [over as fn(&Proc), replaced] {
            let asked: Seen<AbortSignal> = Seen::new();
            let (said, answer): (_, Resolver<Result<Option<String>>>) = Promise::with_resolver();
            let (signals, answer) = (asked.clone(), Rc::new(answer));
            let s = scripted(with_subagent(move |peer| {
                let (signals, answer) = (signals.clone(), answer.clone());
                async move {
                    spawned(&peer);
                    sub_turn(&peer, "started");
                    peer.say(json!({ "id": "ask_1", "method": COMMAND_ASK, "params": sub_ask(json!({})) }));
                    until(|| signals.len() == 1).await;
                    change(&peer);
                    until(|| signals.at(0).aborted()).await;
                    // The person answers allow, but only after the subagent's turn moved on.
                    answer.resolve(Ok(Some("accept".to_owned())));
                    peer.replied("ask_1").await;
                    let turn = json!({ "id": "sub_1_turn_2", "status": "completed", "error": null });
                    peer.notify("turn/completed", json!({ "threadId": SUB, "turn": turn }));
                }
            }));
            let session = open(&s, |o| {
                let asked = asked.clone();
                o.ask_permission = Some(Rc::new(move |_, invocation, _| {
                    asked.push(invocation.expect("the call's turn").signal);
                    Box::pin(said.clone())
                }));
                o.agent = with_policy(json!({ "default": "ask" }));
            })
            .await
            .unwrap();
            prompt(&session, "go").await.unwrap();
            assert_eq!(s.peer().replied("ask_1").await, json!({ "decision": "decline" }));
            session.close().await.unwrap();
        }
    });
}

#[test]
fn takes_no_further_prompt_while_a_subagent_turn_stopped_for_no_running_step_is_not_reported_ended() {
    local(async {
        let s = scripted(with_subagent(|peer| async move { spawned(&peer) }).on("turn/interrupt", sub_goes_on));
        let session = open(&s, |o| o.agent = allowing()).await.unwrap();
        prompt(&session, "go").await.unwrap();
        // Codex starts a subagent turn for no running step; Orrery stops it, and Codex never says it ended.
        sub_turn(&s.peer(), "started");
        until(|| s.peer().was_sent("turn/interrupt")).await;
        assert_fails(prompt(&session, "again").await, reason("codex-cancel-unconfirmed"));
        sub_turn(&s.peer(), "completed");
        settle().await;
        let next = prompt(&session, "again").await.unwrap();
        assert_eq!(next.stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

#[test]
fn reconciles_subagent_turns_taken_before_turn_start_answered_with_the_steps_turn_id() {
    const OTHER: &str = "sub_2";
    local(async {
        let first = Cell::new(true);
        let codex = base()
            // Codex ends neither subagent turn when asked to stop it.
            .with("turn/interrupt", json!({}))
            .on("turn/start", move |_, peer| {
                let peer = peer.clone();
                if !first.replace(false) {
                    later(move || completed(&peer, "turn_1"));
                    return Some(in_progress("turn_1"));
                }
                // Both subagent turns start before turn/start answers: one for this turn, one for another.
                spawned(&peer);
                spawned_as(&peer, OTHER, "/root/other");
                sub_turn(&peer, "started");
                sub_turn_of(&peer, "started", OTHER, "turn_elsewhere");
                orrery_base::spawn(async move {
                    until(|| peer.was_sent("turn/interrupt")).await;
                    // The one for another turn asks: declined unasked.
                    let ask = sub_ask(json!({ "threadId": OTHER, "turnId": "sub_2_turn" }));
                    peer.ask("ask_other", COMMAND_ASK, ask).await;
                    sub_turn(&peer, "completed");
                    completed(&peer, "turn_1");
                });
                Some(in_progress("turn_1"))
            });
        let s = scripted(codex);
        let person = Person::new();
        let session = open(&s, |o| {
            o.ask_permission = person.says("accept");
            o.agent = with_policy(json!({ "default": "ask" }));
            o.cancel_grace_ms = Some(200);
        })
        .await
        .unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        // Only the subagent turn for another turn was stopped.
        assert_eq!(
            interrupts(&s.peer()),
            [json!({ "threadId": OTHER, "turnId": "sub_2_turn" })]
        );
        assert_eq!(s.peer().replied("ask_other").await, json!({ "decision": "decline" }));
        assert!(person.asked.is_empty());
        // Codex never reported it ended: no further prompt until it does.
        assert_fails(prompt(&session, "again").await, reason("codex-cancel-unconfirmed"));
        sub_turn_of(&s.peer(), "completed", OTHER, "turn_elsewhere");
        settle().await;
        let next = prompt(&session, "again").await.unwrap();
        assert_eq!(next.stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

#[test]
fn stops_a_subagent_turn_codex_starts_while_no_step_runs() {
    local(async {
        let s = scripted(with_subagent(|peer| async move { spawned(&peer) }));
        let session = open(&s, |o| o.agent = allowing()).await.unwrap();
        prompt(&session, "go").await.unwrap();
        sub_turn(&s.peer(), "started");
        until(|| s.peer().was_sent("turn/interrupt")).await;
        assert_eq!(interrupts(&s.peer()), [the_sub_turn()]);
        session.close().await.unwrap();
    });
}
