//! A turn.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use orrery_base::{AbortController, JsonObject, Promise};
use orrery_contracts::acp::{ContentBlock, StopReason};
use orrery_contracts::agents::{AgentMediaItem, PromptOptions, SessionUpdateEvent};
use orrery_js::buffer::to_base64;
use orrery_js::json::to_value;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::super::pure_tests::report_json;
use crate::codex_session_fixture::*;

fn item(peer: &Proc, method: &str, item: Value) {
    peer.notify(method, json!({ "threadId": "thr_1", "turnId": "t", "item": item }));
}

/// A prompt for an answer of this shape.
fn shaped(schema: Value) -> PromptOptions {
    let Value::Object(schema) = schema else {
        panic!("a schema")
    };
    PromptOptions {
        output_schema: Some(schema as JsonObject),
        ..PromptOptions::default()
    }
}

#[test]
fn asks_for_a_typed_result_and_returns_the_final_answer_not_commentary_or_another_turns() {
    local(async {
        // #1172
        let schema = json!({ "type": "object", "properties": { "ok": { "type": "boolean" } }, "required": ["ok"] });
        let s = scripted(playing(
            |peer, turn_id| {
                let done = |id: &str, text: &str, phase: Option<&str>, turn: &str| {
                    let message = json!({ "type": "agentMessage", "id": id, "text": text, "phase": phase });
                    peer.notify(
                        "item/completed",
                        json!({ "threadId": "thr_1", "turnId": turn, "item": message }),
                    );
                };
                done("m1", "looking", Some("commentary"), turn_id);
                done("m2", r#"{"ok":true}"#, Some("final_answer"), turn_id);
                done("m3", "from a turn Orrery cancelled", None, "turn_old");
            },
            "completed",
        ));
        let session = open(&s, |_| {}).await.unwrap();
        assert!(session.structured_output());
        let typed = prompt_with(&session, "go", shaped(schema.clone())).await.unwrap();
        assert_eq!(typed.stop_reason, StopReason::EndTurn);
        assert_eq!(typed.final_answer.as_deref(), Some(r#"{"ok":true}"#));
        assert_has(&s.peer().params("turn/start"), json!({ "outputSchema": schema }));
        // A turn that asked for no shape sends none and returns no final answer.
        let plain = prompt(&session, "again").await.unwrap();
        assert_eq!(plain.final_answer, None);
        assert!(s.peer().all("turn/start")[1]["params"].get("outputSchema").is_none());
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_a_final_answer_that_came_before_turn_start_answered_only_when_it_names_this_turn() {
    local(async {
        // #1172
        let early_for: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let (early, n) = (early_for.clone(), Cell::new(0));
        let s = scripted(base().on("turn/start", move |_, peer| {
            n.set(n.get() + 1);
            let turn_id = format!("turn_{}", n.get());
            // Answers Codex reports before it answers turn/start: the session does not know its id yet.
            for (i, turn) in early.borrow().iter().enumerate() {
                let message = json!({
                    "type": "agentMessage",
                    "id": format!("e{}_{i}", n.get()),
                    "text": format!(r#"{{"from":"{turn}"}}"#),
                    "phase": "final_answer",
                });
                peer.notify(
                    "item/completed",
                    json!({ "threadId": "thr_1", "turnId": turn, "item": message }),
                );
            }
            let (ending, id) = (peer.clone(), turn_id.clone());
            later(move || completed(&ending, &id));
            Some(in_progress(&turn_id))
        }));
        let session = open(&s, |_| {}).await.unwrap();
        // Another turn's early answer is not this turn's, whichever order they came in.
        *early_for.borrow_mut() = vec!["turn_1", "turn_old"];
        let own = prompt_with(&session, "go", shaped(json!({ "type": "object" }))).await;
        assert_eq!(own.unwrap().final_answer.as_deref(), Some(r#"{"from":"turn_1"}"#));
        *early_for.borrow_mut() = vec!["turn_old"];
        let other = prompt_with(&session, "again", shaped(json!({ "type": "object" }))).await;
        assert_eq!(other.unwrap().final_answer, None);
        session.close().await.unwrap();
    });
}

#[test]
fn reports_hook_runs_and_applied_file_diffs_as_diagnostics_a_failed_pre_tool_hook_as_a_possible_fail_open() {
    local(async {
        // #1182
        let hook_run = |run: Value| {
            let base = json!({
                "id": "h1",
                "eventName": "preToolUse",
                "handlerType": "command",
                "executionMode": "sync",
                "scope": "turn",
                "sourcePath": "/h/.codex/hooks/check.sh",
                "source": "user",
                "displayOrder": 0,
                "status": "completed",
                "statusMessage": null,
                "startedAt": 1,
                "completedAt": 2,
                "durationMs": 5,
                "entries": [],
            });
            merged(base, run)
        };
        let s = scripted(playing(
            move |peer, turn_id| {
                let hook = |method: &str, run: Value| {
                    peer.notify(method, json!({ "threadId": "thr_1", "turnId": turn_id, "run": run }));
                };
                hook("hook/started", hook_run(json!({ "status": "running" })));
                hook(
                    "hook/completed",
                    hook_run(json!({ "status": "failed", "statusMessage": "hook exited 1" })),
                );
                hook("hook/completed", hook_run(json!({ "eventName": "postToolUse" })));
                // One Orrery cannot read is skipped, and the session goes on.
                hook("hook/completed", json!({ "status": "completed" }));
                let change = json!({
                    "type": "fileChange",
                    "id": "p1",
                    "changes": [
                        { "path": "/w/a.txt", "kind": { "type": "add" }, "diff": "+a\n" },
                        {
                            "path": "/w/b.txt",
                            "kind": { "type": "update", "move_path": null },
                            "diff": "@@ -1 +1 @@\n-b\n+c\n",
                        },
                    ],
                    "status": "completed",
                });
                // A change that was not applied has no diff to report.
                let declined = merged(change.clone(), json!({ "id": "p2", "status": "declined" }));
                for item in [change, declined] {
                    peer.notify(
                        "item/completed",
                        json!({ "threadId": "thr_1", "turnId": turn_id, "item": item }),
                    );
                }
            },
            "completed",
        ));
        let session = open(&s, |_| {}).await.unwrap();
        let reports = Seen::new();
        let seen = reports.clone();
        let listening = session.on_report(Box::new(move |report| seen.push(report_json(report))));
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(
            reports.all(),
            [
                json!({
                    "kind": "hook-run",
                    "turnId": "turn_1",
                    "event": "preToolUse",
                    "status": "failed",
                    "statusMessage": "hook exited 1",
                    "handler": "/h/.codex/hooks/check.sh",
                    "durationMs": 5,
                    "possibleFailOpen": true,
                }),
                json!({
                    "kind": "hook-run",
                    "turnId": "turn_1",
                    "event": "postToolUse",
                    "status": "completed",
                    "handler": "/h/.codex/hooks/check.sh",
                    "durationMs": 5,
                    "possibleFailOpen": false,
                }),
                json!({
                    "kind": "file-diff",
                    "turnId": "turn_1",
                    "itemId": "p1",
                    "path": "/w/a.txt",
                    "change": "add",
                    "diff": "+a\n",
                }),
                json!({
                    "kind": "file-diff",
                    "turnId": "turn_1",
                    "itemId": "p1",
                    "path": "/w/b.txt",
                    "change": "update",
                    "diff": "@@ -1 +1 @@\n-b\n+c\n",
                }),
            ]
        );
        drop(listening);
        session.close().await.unwrap();
    });
}

#[test]
fn hands_over_a_picture_a_tool_returned_beside_an_update_that_only_notes_it() {
    // #2536
    local(async {
        let data = to_base64(b"a picture, told apart by nothing here");
        let image = json!({ "type": "image", "data": data, "mimeType": "image/png" });
        let content = json!([{ "type": "text", "text": "the page" }, image]);
        let call = |over: Value| {
            let call = json!({
                "type": "mcpToolCall", "id": "m1", "server": "browser", "tool": "screenshot", "arguments": {},
            });
            merged(call, over)
        };
        let started = call(json!({ "status": "inProgress", "result": null, "error": null }));
        let completed = call(json!({ "status": "completed", "result": { "content": content }, "error": null }));
        let s = scripted(playing(
            move |peer, _| {
                item(peer, "item/started", started.clone());
                item(peer, "item/completed", completed.clone());
            },
            "completed",
        ));
        let session = open(&s, |_| {}).await.unwrap();
        let events = Seen::new();
        let seen = events.clone();
        let _listening = session.on_update(Box::new(move |event| seen.push(event.clone())));
        prompt(&session, "go").await.unwrap();
        let events: Vec<SessionUpdateEvent> = events.all();
        assert_eq!(events.len(), 2);
        assert!(events[0].media.is_empty());
        let picture = AgentMediaItem {
            data: data.clone(),
            media_type: "image/png".to_owned(),
            name: None,
        };
        assert_eq!(*events[1].media, [picture]);
        let result = &events[1].summary.result.as_ref().unwrap().text;
        assert!(result.contains("the page") && result.contains("[image]"), "{result}");
        assert!(!result.contains(&data));
        session.close().await.unwrap();
    });
}

/// An update's kind, tool kind, status, title and text.
fn in_short(event: &SessionUpdateEvent) -> Value {
    let summary = to_value(&event.summary);
    ["kind", "toolKind", "status", "title", "text"]
        .iter()
        .map(|field| summary.get(field).cloned().unwrap_or_default())
        .collect()
}

#[test]
fn reports_a_message_a_command_and_a_patch_as_acp_updates_then_end_turn() {
    local(async {
        let command = json!({
            "type": "commandExecution",
            "id": "c1",
            "command": "/bin/bash -lc 'echo hi > a.txt'",
            "cwd": cwd(),
            "commandActions": [{ "type": "unknown", "command": "echo hi > a.txt" }],
            "status": "inProgress",
            "aggregatedOutput": null,
            "exitCode": null,
        });
        let change = json!({
            "type": "fileChange",
            "id": "p1",
            "changes": [{ "path": "/w/b.txt", "kind": { "type": "add" }, "diff": "hi\n" }],
            "status": "inProgress",
        });
        let s = scripted(playing(
            move |peer, _| {
                let on = |method: &str, params: Value| {
                    peer.notify(method, merged(json!({ "threadId": "thr_1" }), params));
                };
                on(
                    "item/reasoning/summaryTextDelta",
                    json!({ "itemId": "r", "delta": "thinking" }),
                );
                on(
                    "turn/plan/updated",
                    json!({ "plan": [{ "step": "write", "status": "inProgress" }] }),
                );
                item(peer, "item/started", command.clone());
                let ran = json!({ "status": "completed", "aggregatedOutput": "", "exitCode": 0 });
                item(peer, "item/completed", merged(command.clone(), ran));
                item(peer, "item/started", change.clone());
                let applied = json!({ "status": "completed" });
                item(peer, "item/completed", merged(change.clone(), applied));
                on("item/agentMessage/delta", json!({ "itemId": "m1", "delta": "do" }));
                on("item/agentMessage/delta", json!({ "itemId": "m1", "delta": "ne" }));
                let message = json!({ "type": "agentMessage", "id": "m1", "text": "done" });
                item(peer, "item/completed", message);
                // another thread's events are not this session's
                on(
                    "item/agentMessage/delta",
                    json!({ "threadId": "thr_other", "itemId": "x", "delta": "nope" }),
                );
            },
            "completed",
        ));
        let session = open(&s, |_| {}).await.unwrap();
        let events = Seen::new();
        let seen = events.clone();
        let _listening = session.on_update(Box::new(move |event| {
            assert_eq!(event.session_id, "thr_1");
            seen.push(in_short(event));
        }));
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_has(
            &s.peer().params("turn/start"),
            json!({
                "threadId": "thr_1",
                "input": [{ "type": "text", "text": "go", "text_elements": [] }],
                "model": "gpt-5.5",
                "effort": "low",
            }),
        );
        assert_eq!(
            events.all(),
            [
                json!(["agent_thought_chunk", null, null, null, "thinking"]),
                json!(["plan", null, null, null, null]),
                json!(["tool_call", "execute", "in_progress", "echo hi > a.txt", null]),
                json!(["tool_call_update", null, "completed", null, null]),
                json!(["tool_call", "edit", "in_progress", "Editing files", null]),
                json!(["tool_call_update", null, "completed", null, null]),
                json!(["agent_message_chunk", null, null, null, "do"]),
                json!(["agent_message_chunk", null, null, null, "ne"]),
            ]
        );
        session.close().await.unwrap();
    });
}

#[test]
fn reports_a_whole_message_once_when_codex_sends_it_without_deltas() {
    local(async {
        let message = json!({ "type": "agentMessage", "id": "m", "text": "whole" });
        let s = scripted(playing(
            move |peer, _| item(peer, "item/completed", message.clone()),
            "completed",
        ));
        let session = open(&s, |_| {}).await.unwrap();
        let texts = Seen::new();
        let seen = texts.clone();
        let _listening = session.on_update(Box::new(move |event| seen.push(event.summary.text.clone())));
        prompt(&session, "go").await.unwrap();
        assert_eq!(texts.all(), [Some("whole".to_owned())]);
        session.close().await.unwrap();
    });
}

#[test]
fn throws_codexs_message_for_a_failed_turn_and_takes_no_non_text_prompt() {
    local(async {
        let s = scripted(playing(|_, _| {}, "failed"));
        let session = open(&s, |_| {}).await.unwrap();
        assert_fails(
            prompt(&session, "go").await,
            json!({ "code": "AGENT_PROTOCOL", "message": "agent codex: Codex failed the turn: model refused" }),
        );
        let image = json!({ "type": "image", "data": "x", "mimeType": "image/png" });
        let image: ContentBlock = serde_json::from_value(image).unwrap();
        let error = failure(prompt(&session, vec![image]).await);
        assert_contains(error.message(), "takes text prompts only, not image");
        session.close().await.unwrap();
    });
}

#[test]
fn handles_a_turn_that_ends_before_turn_start_answers() {
    local(async {
        let s = scripted(base().on("turn/start", |_, peer| {
            completed(peer, "early");
            Some(json!({ "turn": { "id": "early", "status": "completed" } }))
        }));
        let session = open(&s, |_| {}).await.unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        session.close().await.unwrap();
    });
}

#[test]
fn cancel_interrupts_the_running_turn_which_ends_cancelled() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none"));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        session.cancel().await.unwrap();
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        assert_eq!(
            s.peer().params("turn/interrupt"),
            json!({ "threadId": "thr_1", "turnId": "turn_1" })
        );
        session.close().await.unwrap();
    });
}

/// A turn may take 50 ms (#2671).
fn limited() -> PromptOptions {
    PromptOptions {
        timeout_ms: Some(50),
        ..PromptOptions::default()
    }
}

#[test]
fn says_that_its_time_limit_ended_a_running_turn() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none"));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = prompt_with(&session, "go", limited()).await.unwrap();
        assert_eq!((turn.stop_reason, turn.timed_out), (StopReason::Cancelled, true));
        session.close().await.unwrap();
    });
}

#[test]
fn counts_a_turn_that_completes_after_its_time_limit_as_cut_off() {
    local(async {
        // Codex finished the turn before it saw the interrupt.
        let s = scripted(playing(|_, _| {}, "none").on("turn/interrupt", |request, peer| {
            completed(peer, request["params"]["turnId"].as_str().unwrap());
            Some(json!({}))
        }));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = prompt_with(&session, "go", limited()).await.unwrap();
        assert_eq!((turn.stop_reason, turn.timed_out), (StopReason::Cancelled, true));
        // The same answer to a cancel that is not the time limit's stays what Codex says.
        let turn = prompt(&session, "again");
        started(&s.peer(), 2).await;
        session.cancel().await.unwrap();
        let turn = turn.await.unwrap();
        assert_eq!((turn.stop_reason, turn.timed_out), (StopReason::EndTurn, false));
        session.close().await.unwrap();
    });
}

#[test]
fn does_not_count_a_turn_that_completed_before_its_time_limit_though_that_passed_before_the_turn_returned() {
    local(async {
        // The turn is over at once; its turn/start is answered only after the limit.
        let starts: Seen<Value> = Seen::new();
        let asked = starts.clone();
        let s = scripted(base().on("turn/start", move |request, peer| {
            completed(peer, "early");
            asked.push(request.clone());
            None
        }));
        let session = open(&s, |_| {}).await.unwrap();
        let turn = prompt_with(&session, "go", limited());
        until(|| starts.len() == 1).await;
        pause(150).await;
        let answer = json!({ "turn": { "id": "early", "status": "completed" } });
        s.peer().answer(&starts.at(0), answer);
        let turn = turn.await.unwrap();
        assert_eq!((turn.stop_reason, turn.timed_out), (StopReason::EndTurn, false));
        session.close().await.unwrap();
    });
}

#[test]
fn an_abort_before_turn_start_answers_still_interrupts_the_turn_once_it_has_an_id() {
    local(async {
        let starts: Seen<Value> = Seen::new();
        let asked = starts.clone();
        let s = scripted(playing(|_, _| {}, "none").on("turn/start", move |request, _| {
            asked.push(request.clone());
            None
        }));
        let session = open(&s, |_| {}).await.unwrap();
        let abort = AbortController::new();
        let turn = prompt_until(&session, "go", abort.signal());
        until(|| starts.len() == 1).await;
        abort.abort("stop");
        s.peer().answer(&starts.at(0), in_progress("late"));
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        assert_eq!(s.peer().count("turn/interrupt"), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn kills_a_codex_that_does_not_end_its_turn_within_the_cancel_grace() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none").with("turn/interrupt", json!({})));
        let session = open(&s, |o| o.cancel_grace_ms = Some(50)).await.unwrap();
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        session.cancel().await.unwrap();
        assert_contains(
            failure(turn.await).message(),
            "did not end its turn within 50ms of turn/interrupt",
        );
        assert!(s.peer().was_killed());
        // stopped without asking Codex anything more, and takes no further prompt
        assert!(!s.peer().was_sent("thread/unsubscribe"));
        assert_contains(
            failure(prompt(&session, "again").await).message(),
            "did not end its turn",
        );
    });
}

#[test]
fn settles_a_cancel_past_the_grace_while_turn_start_is_still_unanswered_and_stops_at_once() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none").silent("turn/start"));
        let session = open(&s, |o| {
            o.cancel_grace_ms = Some(50);
            o.request_timeout_ms = Some(60_000);
        })
        .await
        .unwrap();
        let turn = prompt(&session, "go");
        until(|| s.peer().was_sent("turn/start")).await;
        let cancelled = Instant::now();
        session.cancel().await.unwrap();
        assert_contains(failure(turn.await).message(), "did not end its turn within 50ms");
        assert!(cancelled.elapsed().as_secs() < 5);
        // no turn id, so no interrupt could be sent; the process is stopped without waiting on Codex
        assert!(!s.peer().was_sent("turn/interrupt"));
        until(|| s.peer().was_killed()).await;
        session.close().await.unwrap();
        assert!(!s.peer().was_sent("thread/unsubscribe"));
    });
}

const UNKNOWN: &str = "whether Codex is running the turn is unknown";

#[test]
fn ends_the_session_when_turn_starts_outcome_is_unknown_no_answer_in_time() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none").silent("turn/start"));
        let session = open(&s, |o| o.request_timeout_ms = Some(100)).await.unwrap();
        let error = failure(prompt(&session, "go").await);
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        assert_contains(error.message(), "turn/start got no usable answer ");
        assert_contains(error.message(), UNKNOWN);
        until(|| s.peer().was_killed()).await;
        assert_contains(failure(prompt(&session, "again").await).message(), UNKNOWN);
        assert_eq!(s.peer().count("turn/start"), 1);
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_when_turn_start_answers_without_a_turn_id() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none").with("turn/start", json!({ "turn": {} })));
        let session = open(&s, |_| {}).await.unwrap();
        assert_contains(
            failure(prompt(&session, "go").await).message(),
            "turn/start got an answer without a turn id",
        );
        until(|| s.peer().was_killed()).await;
        assert_contains(failure(prompt(&session, "again").await).message(), "without a turn id");
        session.close().await.unwrap();
    });
}

#[test]
fn ends_the_session_when_turn_start_answers_with_a_malformed_error_and_no_refusal() {
    local(async {
        // a string code, and a fractional one
        for code in [json!("-32602"), json!(-32602.5)] {
            let s = scripted(playing(|_, _| {}, "none").on("turn/start", move |request, peer| {
                let error = json!({ "code": code, "message": "bad input" });
                peer.say(json!({ "id": request["id"], "error": error }));
                None
            }));
            let session = open(&s, |_| {}).await.unwrap();
            let error = failure(prompt(&session, "go").await);
            assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
            for part in ["turn/start got no usable answer (", "malformed error)", "is unknown"] {
                assert_contains(error.message(), part);
            }
            until(|| s.peer().was_killed()).await;
            assert_contains(failure(prompt(&session, "again").await).message(), UNKNOWN);
            assert_eq!(s.peer().count("turn/start"), 1);
            session.close().await.unwrap();
        }
    });
}

#[test]
fn keeps_the_session_when_codex_refuses_turn_start_with_an_error() {
    local(async {
        let refused = Cell::new(false);
        let s = scripted(base().on("turn/start", move |request, peer| {
            if !refused.replace(true) {
                peer.refuse(request, -32602, "bad input");
                return None;
            }
            let peer = peer.clone();
            later(move || completed(&peer, "turn_1"));
            Some(in_progress("turn_1"))
        }));
        let session = open(&s, |_| {}).await.unwrap();
        assert_fails(
            prompt(&session, "go").await,
            json!({ "code": "AGENT_PROTOCOL", "message": "agent codex: Codex refused turn/start: bad input" }),
        );
        assert_eq!(
            prompt(&session, "again").await.unwrap().stop_reason,
            StopReason::EndTurn
        );
        assert!(!s.peer().was_killed());
        session.close().await.unwrap();
    });
}

#[test]
fn takes_a_completion_early_only_for_the_pending_start_and_keeps_none_across_turns() {
    fn finish(peer: &Proc, id: &str) {
        peer.notify(
            "turn/completed",
            json!({ "threadId": "thr_1", "turn": { "id": id, "status": "completed" } }),
        );
    }
    async fn still_pending<T: Clone>(turn: &Promise<T>) -> bool {
        pause(30).await;
        !turn.is_settled()
    }
    local(async {
        let n = Cell::new(0);
        let s = scripted(base().on("turn/start", move |_, peer| {
            n.set(n.get() + 1);
            // while turn 2 starts, Codex reports turn 3 finished: held for turn 2's start only
            if n.get() == 2 {
                finish(peer, "turn_3");
            }
            Some(in_progress(&format!("turn_{}", n.get())))
        }));
        let session = open(&s, |_| {}).await.unwrap();
        // between turns, a stray completion is dropped, so turn 1 does not end on it
        finish(&s.peer(), "turn_1");
        settle().await;
        for (text, id) in [("one", "turn_1"), ("two", "turn_2"), ("three", "turn_3")] {
            // turn 3's early completion went with turn 2's start
            let turn = prompt(&session, text);
            assert!(still_pending(&turn).await, "{text}");
            finish(&s.peer(), id);
            assert_eq!(turn.await.unwrap().stop_reason, StopReason::EndTurn);
        }
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_a_second_prompt_while_one_is_running() {
    local(async {
        let s = scripted(playing(|_, _| {}, "none"));
        let session = open(&s, |_| {}).await.unwrap();
        let first = prompt(&session, "one");
        assert_fails(prompt(&session, "two").await, json!({ "code": "RUN_STATE" }));
        session.cancel().await.unwrap();
        first.await.unwrap();
        session.close().await.unwrap();
    });
}

#[test]
fn says_what_ended_the_connection_when_turn_starts_answer_came_with_it() {
    local(async {
        for answer in [json!({}), in_progress("turn_1")] {
            let s = scripted(playing(|_, _| {}, "none").on("turn/start", move |request, peer| {
                let answer = json!({ "id": request["id"], "result": answer });
                peer.say_line(&format!("{answer}\nnot JSON"));
                None
            }));
            let session = open(&s, |_| {}).await.unwrap();
            assert_fails(
                prompt(&session, "go").await,
                json!({
                    "code": "AGENT_PROTOCOL",
                    "message": "codex app-server sent a line that is not JSON; Orrery closed the connection",
                }),
            );
            session.close().await.unwrap();
        }
    });
}

/// Codex's `turn/completed` and the end of the cancel grace reach Orrery at the same moment: input is
/// looked at first, but the prompt hears of it only after the timer.
#[cfg(unix)]
#[test]
fn lets_a_turn_that_ended_as_the_cancel_grace_did_end_the_turn() {
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    local(async {
        let (mut codex, orrery) = UnixStream::pair().unwrap();
        let through = codex.try_clone().unwrap();
        let ends = Cell::new(Some((through, orrery)));
        let s = scripted_with(move |_| {
            let [output, stdout] = ends.take().map(|(out, input)| [out, input]).unwrap().map(|end| {
                end.set_nonblocking(true).unwrap();
                tokio::net::UnixStream::from_std(end).unwrap()
            });
            let answers = playing(|_, _| {}, "none").with("turn/interrupt", json!({}));
            Proc::over(1, answers, Behavior::default(), output, stdout)
        });
        let session = open(&s, |o| o.cancel_grace_ms = Some(60)).await.unwrap();
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        session.cancel().await.unwrap();
        until(|| s.peer().was_sent("turn/interrupt")).await;
        // This thread is Orrery's: it sees neither before both are there.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let end = json!({ "id": "turn_1", "status": "interrupted", "error": null });
        let end = json!({ "method": "turn/completed", "params": { "threadId": "thr_1", "turn": end } });
        writeln!(codex, "{end}").unwrap();
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        assert!(!s.peer().was_killed());
        session.close().await.unwrap();
    });
}
