//! Asks through Orrery's policy (#1159).

use std::cell::Cell;
use std::rc::Rc;

use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{PermissionInvocation, ProtectedPaths};
use orrery_js::json::stringify;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_session_fixture::*;

const NOTE: &str = "A person declined \"/bin/bash -lc 'cat src/a.ts'\" and wrote this note: use the fixture instead";

fn decision(answer: &str) -> Value {
    json!({ "decision": answer })
}

fn command_ask(over: Value) -> Ask {
    Ask::new(COMMAND_ASK, command(over))
}

/// The person's note, given with their answer.
fn note(invocation: Option<PermissionInvocation>, text: &str) {
    if let Some(on_note) = invocation.and_then(|invocation| invocation.on_note) {
        on_note(text);
    }
}

/// What each turn's prompt said, block by block.
fn prompts(peer: &Proc) -> Vec<Vec<String>> {
    let text = |block: &Value| block["text"].as_str().unwrap().to_owned();
    let blocks = |m: &Value| m["params"]["input"].as_array().unwrap().iter().map(text).collect();
    peer.all("turn/start").iter().map(blocks).collect()
}

#[test]
fn declines_an_ask_outside_a_live_turn_and_refuses_any_other_ask() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        let before = peer.received().len();
        for (id, method, params) in [
            ("a1", COMMAND_ASK, command(json!({}))),
            ("a2", FILE_ASK, file_change(json!({}))),
            ("a3", PERMISSIONS_ASK, permissions(json!({}))),
            ("a4", "attestation/generate", json!({ "threadId": "thr_1" })),
            // a question outside a live turn is answered with nothing (#1170)
            ("a5", "item/tool/requestUserInput", question(json!({}), json!({}))),
        ] {
            peer.say(json!({ "id": id, "method": method, "params": params }));
        }
        until(|| peer.received().len() == before + 5).await;
        for (id, answer) in [
            ("a1", json!({ "result": { "decision": "decline" } })),
            ("a2", json!({ "result": { "decision": "decline" } })),
            ("a3", json!({ "result": { "permissions": {}, "scope": "turn" } })),
            (
                "a4",
                json!({ "error": { "code": -32601, "message": "Orrery does not answer attestation/generate yet" } }),
            ),
            ("a5", json!({ "result": { "answers": {} } })),
        ] {
            assert_eq!(peer.reply(id), Some(merged(json!({ "id": id }), answer)));
        }
        session.close().await.unwrap();
    });
}

#[test]
fn asks_a_person_with_codexs_reason_and_parsed_actions_and_asks_again_for_the_same_call_and_in_a_new_thread() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking(|_| vec![command_ask(json!({})), command_ask(json!({ "itemId": "call_2" }))]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.ask_permission = person.says("accept");
            o.agent = with_policy(json!({ "default": "ask" }));
        })
        .await
        .unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(answers.all(), [decision("accept"), decision("accept")]);
        assert_eq!(person.asked.len(), 2);
        let asked = person.asked.at(0);
        let line = "/bin/bash -lc 'cat src/a.ts'";
        assert_has(
            &asked["toolCall"],
            json!({ "title": line, "kind": "execute", "rawInput": { "command": line, "cwd": cwd() } }),
        );
        // the card shows Codex's reason, the directory and what Codex parsed the command as
        let shown = stringify(&asked["toolCall"]["content"]).replace(r"\\", r"\");
        assert_contains(&shown, "to read the file");
        assert_contains(&shown, &format!("Codex reads it as: read {}/src/a.ts", cwd()));
        let offered: Vec<&Value> = asked["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| &o["kind"])
            .collect();
        assert_eq!(offered, ["allow_once", "reject_once"]);
        session.close().await.unwrap();
        // a new thread asks again too
        let (again, _) = asking(|_| vec![command_ask(json!({}))]);
        let t = scripted(again);
        let next = open(&t, |o| {
            o.ask_permission = person.says("accept");
            o.agent = with_policy(json!({ "default": "ask" }));
        })
        .await
        .unwrap();
        prompt(&next, "go").await.unwrap();
        assert_eq!(person.asked.len(), 3);
        next.close().await.unwrap();
    });
}

#[test]
fn hands_the_running_turn_a_persons_reason_for_declining_with_turn_steer_bound_to_that_turn() {
    local(async {
        // #1174
        let codex = base()
            .with("turn/steer", json!({ "turnId": "turn_1" }))
            .on("turn/start", |_, peer| {
                let peer = peer.clone();
                orrery_base::spawn(async move {
                    peer.say(json!({ "id": "ask_1", "method": COMMAND_ASK, "params": command(json!({})) }));
                    // The turn runs on until Codex has the person's reason.
                    until(|| peer.was_sent("turn/steer")).await;
                    completed(&peer, "turn_1");
                });
                Some(in_progress("turn_1"))
            });
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.ask_permission = Person::new().decides(|_, invocation| {
                note(invocation, "  not on the shared box  ");
                Some("decline")
            });
            o.agent = with_policy(json!({ "default": "ask" }));
        })
        .await
        .unwrap();
        assert_eq!(prompt(&session, "go").await.unwrap().stop_reason, StopReason::EndTurn);
        let received = s.peer().received();
        let answered = received.iter().position(|m| m["id"] == "ask_1").unwrap();
        let steered = received.iter().position(|m| m["method"] == "turn/steer").unwrap();
        assert_has(&received[answered], json!({ "result": decision("decline") }));
        // The decline is answered first; the reason follows it into the same turn.
        assert!(steered > answered);
        assert_eq!(
            received[steered]["params"],
            json!({
                "threadId": "thr_1",
                "expectedTurnId": "turn_1",
                "input": [{
                    "type": "text",
                    "text": "A person declined \"/bin/bash -lc 'cat src/a.ts'\" and wrote this note: not on the shared box",
                    "text_elements": [],
                }],
            })
        );
        session.close().await.unwrap();
    });
}

#[test]
fn sends_the_reason_with_the_next_prompt_when_codex_will_not_steer_the_turn_and_none_for_an_allow() {
    local(async {
        // #1174
        let allow = Rc::new(Cell::new(false));
        let allowing = allow.clone();
        // No turn/steer answer: the scripted Codex refuses it, as it does a review or compaction turn.
        let (codex, _) = asking(|_| vec![command_ask(json!({}))]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.ask_permission = Person::new().decides(move |_, invocation| {
                if allowing.get() {
                    note(invocation, "fine this once");
                    return Some("accept");
                }
                note(invocation, "use the fixture instead");
                Some("decline")
            });
            o.agent = with_policy(json!({ "default": "ask" }));
        })
        .await
        .unwrap();
        prompt(&session, "first").await.unwrap();
        until(|| s.peer().was_sent("turn/steer")).await;
        // Let the refusal come back before the next prompt.
        settle().await;
        allow.set(true);
        prompt(&session, "second").await.unwrap();
        assert_eq!(prompts(&s.peer())[1], [NOTE, "second"]);
        // An allowed ask's note is not sent to the model, and nothing is held for the next prompt.
        settle().await;
        assert_eq!(s.peer().count("turn/steer"), 1);
        prompt(&session, "third").await.unwrap();
        assert_eq!(prompts(&s.peer())[2], ["third"]);
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_a_held_reason_until_codex_accepts_a_turn_start_carrying_it() {
    local(async {
        // #1174
        let starts = Cell::new(0);
        let s = scripted(base().on("turn/start", move |request, peer| {
            starts.set(starts.get() + 1);
            let turn_id = format!("turn_{}", starts.get());
            match starts.get() {
                1 => {
                    let (peer, turn_id) = (peer.clone(), turn_id.clone());
                    orrery_base::spawn(async move {
                        peer.ask("ask_1", COMMAND_ASK, command(json!({}))).await;
                        completed(&peer, &turn_id);
                    });
                }
                // The second start is refused outright: Codex did not take the turn, nor the note with it.
                2 => {
                    peer.refuse(request, -32600, "turn refused");
                    return None;
                }
                _ => {
                    let (peer, turn_id) = (peer.clone(), turn_id.clone());
                    later(move || completed(&peer, &turn_id));
                }
            }
            Some(in_progress(&turn_id))
        }));
        let session = open(&s, |o| {
            o.ask_permission = Person::new().decides(|_, invocation| {
                note(invocation, "use the fixture instead");
                Some("decline")
            });
            o.agent = with_policy(json!({ "default": "ask" }));
        })
        .await
        .unwrap();
        prompt(&session, "first").await.unwrap();
        // The scripted Codex answers turn/steer with an error: the note is held for the next prompt.
        until(|| s.peer().was_sent("turn/steer")).await;
        settle().await;
        assert_fails(prompt(&session, "refused").await, json!({ "code": "AGENT_PROTOCOL" }));
        prompt(&session, "accepted").await.unwrap();
        prompt(&session, "after").await.unwrap();
        assert_eq!(
            prompts(&s.peer()),
            [
                vec!["first"],
                vec![NOTE, "refused"],
                vec![NOTE, "accepted"],
                vec!["after"]
            ]
        );
        session.close().await.unwrap();
    });
}

#[test]
fn answers_only_one_time_decisions_whatever_the_policy_or_the_person_says_for_every_ask_kind() {
    let kinds = || {
        vec![
            command_ask(json!({})),
            command_ask(json!({ "kind": "writeStdin", "itemId": "call_s" })),
            command_ask(json!({
                "command": null,
                "networkApprovalContext": { "host": "example.com", "protocol": "https" },
            })),
            Ask::new(FILE_ASK, file_change(json!({}))).about("turn_1", patch_item(&format!("{}/src/a.ts", cwd()))),
            Ask::new(PERMISSIONS_ASK, permissions(json!({}))),
        ]
    };
    local(async {
        // the policy, and what the person says when there is one to ask
        let policies: [(&str, Option<Option<&'static str>>); 6] = [
            ("allow", None),
            ("deny", None),
            ("ask", Some(Some("accept"))),
            ("ask", Some(Some("decline"))),
            ("ask", Some(None)),
            ("ask", None),
        ];
        for (policy, person) in policies {
            let label = format!("{policy}, {person:?}");
            let (codex, answers) = asking(move |_| kinds());
            let s = scripted(codex);
            let session = open(&s, |o| {
                o.agent = with_policy(json!({ "default": policy }));
                o.ask_permission = person.and_then(|answer| Person::new().decides(move |_, _| answer));
            })
            .await
            .unwrap();
            prompt(&session, "go").await.unwrap();
            assert_eq!(answers.len(), 5, "{label}");
            for answer in answers.all() {
                match answer.get("decision") {
                    Some(decision) => assert!(
                        ["accept", "decline", "cancel"].iter().any(|one| decision == one),
                        "{label}: {answer}"
                    ),
                    None => {
                        assert_eq!(answer["scope"], "turn", "{label}");
                        assert!(answer.get("strictAutoReview").is_none(), "{label}: {answer}");
                    }
                }
                let text = stringify(&answer);
                for lasting in ["ForSession", "Amendment", "\"session\""] {
                    assert!(!text.contains(lasting), "{label}: {text}");
                }
            }
            session.close().await.unwrap();
        }
    });
}

#[test]
fn decides_a_file_change_by_the_files_of_the_item_codex_started_for_it() {
    local(async {
        let item = || patch_item(&format!("{}/src/a.ts", cwd()));
        let (codex, answers) = asking(move |turn| {
            if turn == 1 {
                vec![
                    Ask::new(FILE_ASK, file_change(json!({}))).about("turn_1", item()),
                    // an ask for a change Codex never showed, and one for a write root for the session
                    Ask::new(FILE_ASK, file_change(json!({ "itemId": "patch_9" }))),
                ]
            } else {
                let rooted = file_change(json!({ "turnId": "turn_2", "grantRoot": cwd() }));
                vec![Ask::new(FILE_ASK, rooted).about("turn_2", item())]
            }
        });
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(json!({
                "rules": [{ "match": { "kind": "edit", "pathPrefix": "src/" }, "decision": "allow" }],
                "default": "deny",
            }));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        prompt(&session, "again").await.unwrap();
        assert_eq!(
            answers.all(),
            [decision("accept"), decision("decline"), decision("decline")]
        );
        session.close().await.unwrap();
    });
}

fn protecting_the_sidecar() -> Option<ProtectedPaths> {
    Some(ProtectedPaths {
        read_only: vec![format!("{}/orrery.permissions.json", cwd())],
        ..ProtectedPaths::default()
    })
}

#[test]
fn denies_an_ask_that_reaches_orrerys_own_files_whatever_the_policy_says() {
    local(async {
        let sidecar = patch_item(&format!("{}/orrery.permissions.json", cwd()));
        let (codex, answers) =
            asking(move |_| vec![Ask::new(FILE_ASK, file_change(json!({}))).about("turn_1", sidecar.clone())]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "allow" }));
            o.policy_protected_paths = protecting_the_sidecar();
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [decision("decline")]);
        session.close().await.unwrap();
    });
}

#[test]
fn declines_a_write_to_a_running_terminal_unasked_whatever_the_policy() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking(|_| vec![command_ask(json!({ "kind": "writeStdin" }))]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "allow" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [decision("decline")]);
        assert!(person.asked.is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn decides_a_commands_network_access_on_its_own_and_asks_a_person_once_about_both() {
    let with_network =
        || command_ask(json!({ "networkApprovalContext": { "host": "example.com", "protocol": "https" } }));
    local(async {
        // the command is allowed, its network access is not: declined
        let (codex, answers) = asking(move |_| vec![with_network()]);
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(json!({
                "rules": [{ "match": { "kind": "fetch" }, "decision": "deny" }],
                "default": "allow",
            }));
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [decision("decline")]);
        session.close().await.unwrap();
        // both ask: one card, naming both effects
        let person = Person::new();
        let (codex, answers) = asking(move |_| vec![with_network()]);
        let t = scripted(codex);
        let next = open(&t, |o| {
            o.agent = with_policy(json!({ "default": "ask" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&next, "go").await.unwrap();
        assert_eq!(answers.all(), [decision("accept")]);
        assert_eq!(person.asked.len(), 1);
        assert_contains(
            &stringify(&person.asked.at(0)["toolCall"]["content"]),
            "Network access to example.com (https)",
        );
        next.close().await.unwrap();
    });
}

#[test]
fn declines_a_patch_when_any_one_change_is_refused_a_deletion_or_either_side_of_a_move() {
    let cwd = cwd();
    let update = |path: &str, to: Option<&str>| {
        let to = to.map(|to| format!("{cwd}/{to}"));
        json!({
            "path": format!("{cwd}/{path}"),
            "kind": { "type": "update", "move_path": to },
            "diff": "",
        })
    };
    let edit = update("src/a.ts", None);
    let delete = json!({ "path": format!("{cwd}/src/keep/b.ts"), "kind": { "type": "delete" }, "diff": "" });
    let move_out = update("src/c.ts", Some("orrery.permissions.json"));
    // a move the rules allow, onto a destination an edit rule denies
    let move_to_denied = update("src/d.ts", Some("src/locked/d.ts"));
    // a move whose destination is allowed, out of a directory whose deletions are denied
    let move_from_kept = update("src/keep/e.ts", Some("src/e.ts"));
    let move_allowed = update("src/f.ts", Some("src/g.ts"));
    let policy = json!({
        "rules": [
            { "match": { "kind": "delete", "pathPrefix": "src/keep/" }, "decision": "deny" },
            { "match": { "kind": "edit", "pathPrefix": "src/locked/" }, "decision": "deny" },
            { "match": { "pathPrefix": "src/" }, "decision": "allow" },
        ],
        "default": "allow",
    });
    local(async {
        for (changes, want) in [
            (json!([edit]), "accept"),
            (json!([move_allowed]), "accept"),
            (json!([edit, delete]), "decline"),
            (json!([edit, move_out]), "decline"),
            (json!([move_to_denied]), "decline"),
            (json!([move_from_kept]), "decline"),
        ] {
            let patch = patch_of(changes.clone());
            let (codex, answers) =
                asking(move |_| vec![Ask::new(FILE_ASK, file_change(json!({}))).about("turn_1", patch.clone())]);
            let s = scripted(codex);
            let session = open(&s, |o| {
                o.agent = with_policy(policy.clone());
                o.policy_protected_paths = protecting_the_sidecar();
            })
            .await
            .unwrap();
            prompt(&session, "go").await.unwrap();
            assert_eq!(answers.all(), [decision(want)], "{changes}");
            session.close().await.unwrap();
        }
    });
}

#[test]
fn declines_a_permissions_grant_unasked_whatever_the_policy() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking(|_| {
            let files = json!({ "read": null, "write": [format!("{}/out", cwd())] });
            let files = json!({ "permissions": { "network": null, "fileSystem": files } });
            vec![
                Ask::new(PERMISSIONS_ASK, permissions(json!({}))),
                Ask::new(PERMISSIONS_ASK, permissions(files)),
            ]
        });
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "allow" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        let nothing = json!({ "permissions": {}, "scope": "turn" });
        assert_eq!(answers.all(), [nothing.clone(), nothing]);
        assert!(person.asked.is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn answers_no_ask_of_a_turn_codex_reported_complete_even_one_a_person_then_accepts() {
    local(async {
        let (said, accept) = orrery_base::Promise::with_resolver();
        let asked = Rc::new(Cell::new(0));
        let asking = asked.clone();
        let s = scripted(base().on("turn/start", |_, peer| {
            let peer = peer.clone();
            later(move || peer.say(json!({ "id": "pending", "method": COMMAND_ASK, "params": command(json!({})) })));
            Some(in_progress("turn_1"))
        }));
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "ask" }));
            o.ask_permission = Some(Rc::new(move |_, _, _| {
                asking.set(asking.get() + 1);
                Box::pin(said.clone())
            }));
        })
        .await
        .unwrap();
        let turn = prompt(&session, "go");
        until(|| asked.get() == 1).await;
        completed(&s.peer(), "turn_1");
        settle().await;
        accept.resolve(Ok(Some("accept".to_owned())));
        assert_eq!(s.peer().replied("pending").await, decision("decline"));
        turn.await.unwrap();
        // completed before turn/start answered: its ask is declined unasked
        let early = scripted(base().on("turn/start", |request, peer| {
            peer.say(json!({ "id": "early", "method": COMMAND_ASK, "params": command(json!({})) }));
            completed(peer, "turn_1");
            let (peer, request) = (peer.clone(), request.clone());
            later(move || peer.answer(&request, in_progress("turn_1")));
            None
        }));
        let person = Person::new();
        let second = open(&early, |o| {
            o.agent = with_policy(json!({ "default": "ask" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&second, "go").await.unwrap();
        assert_eq!(early.peer().replied("early").await, decision("decline"));
        assert!(person.asked.is_empty());
        session.close().await.unwrap();
        second.close().await.unwrap();
    });
}

#[test]
fn declines_an_ask_about_another_turn_or_after_cancel_and_answers_cancel_when_a_person_stops_the_turn() {
    local(async {
        // another turn's ask
        let (codex, answers) = asking(|_| vec![command_ask(json!({ "turnId": "turn_old" }))]);
        let o = scripted(codex);
        let first = open(&o, |o| o.agent = with_policy(json!({ "default": "allow" })))
            .await
            .unwrap();
        prompt(&first, "go").await.unwrap();
        assert_eq!(answers.all(), [decision("decline")]);
        first.close().await.unwrap();
        // a person stops the turn while an ask is open: cancel; an ask after that: declined unasked
        let s = scripted(
            base()
                .with("turn/start", in_progress("turn_1"))
                .on("turn/interrupt", |_, peer| {
                    let peer = peer.clone();
                    later(move || {
                        peer.say(json!({ "id": "late", "method": COMMAND_ASK, "params": command(json!({})) }));
                    });
                    Some(json!({}))
                }),
        );
        let person = Person::new();
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "ask" }));
            o.ask_permission = person.stays_silent();
        })
        .await
        .unwrap();
        let turn = prompt(&session, "go");
        started(&s.peer(), 1).await;
        s.peer()
            .say(json!({ "id": "open", "method": COMMAND_ASK, "params": command(json!({})) }));
        until(|| person.asked.len() == 1).await;
        session.cancel().await.unwrap();
        assert_eq!(s.peer().replied("late").await, decision("decline"));
        assert_eq!(s.peer().replied("open").await, decision("cancel"));
        assert_eq!(person.asked.len(), 1);
        ended(&s.peer(), "turn_1", "interrupted");
        assert_eq!(turn.await.unwrap().stop_reason, StopReason::Cancelled);
        session.close().await.unwrap();
    });
}
