//! Asks and threads bound to this machine's environment.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::child_process::Signal;
use orrery_contracts::agents::startup_termination;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::asking::*;
use crate::codex_session_fixture::*;

const OTHER_MACHINE: &str = "environment other than this machine";

fn connected(peer: &Proc, environment_id: &str) {
    peer.notify(
        "thread/environment/connected",
        json!({ "threadId": "thr_1", "environmentId": environment_id }),
    );
}

fn api_key() -> Value {
    json!({ "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true })
}

#[test]
fn declines_unasked_a_command_in_another_of_codexs_environments() {
    local(async {
        let person = Person::new();
        let (codex, answers) = asking(|_| {
            let environments = [json!("local"), json!("devbox"), json!(7)];
            environments
                .map(|id| Ask::new(COMMAND_ASK, command(json!({ "environmentId": id }))))
                .into()
        });
        let s = scripted(codex);
        let session = open(&s, |o| {
            o.agent = with_policy(json!({ "default": "allow" }));
            o.ask_permission = person.says("accept");
        })
        .await
        .unwrap();
        prompt(&session, "go").await.unwrap();
        let given: Vec<Value> = answers.all().iter().map(|a| a["decision"].clone()).collect();
        assert_eq!(given, ["accept", "decline", "decline"]);
        assert!(person.asked.is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn keeps_going_when_codex_reports_this_machines_environment() {
    local(async {
        let (codex, answers) =
            asking(|_| vec![Ask::new(COMMAND_ASK, command(json!({}))).after(|peer| connected(peer, "local"))]);
        let s = scripted(codex);
        let session = open(&s, |o| o.agent = with_policy(json!({ "default": "allow" })))
            .await
            .unwrap();
        prompt(&session, "go").await.unwrap();
        assert_eq!(answers.all(), [json!({ "decision": "accept" })]);
        session.close().await.unwrap();
    });
}

#[test]
fn stops_the_session_when_codex_connects_the_thread_to_another_environment_mid_turn() {
    local(async {
        let s = scripted(turns(|peer, _| connected(peer, "devbox")));
        let session = open(&s, |_| {}).await.unwrap();
        for text in ["go", "again"] {
            assert_contains(failure(prompt(&session, text).await).message(), OTHER_MACHINE);
        }
        until(|| s.peer().was_killed()).await;
    });
}

#[test]
fn refuses_the_open_when_codex_connected_the_thread_to_another_environment_while_it_opened() {
    local(async {
        let s = scripted(base().on("thread/start", |_, peer| {
            connected(peer, "devbox");
            Some(thread(json!({})))
        }));
        assert_fails(
            open(&s, |_| {}).await,
            json!({ "details": { "reason": "codex-foreign-environment" } }),
        );
        assert!(!s.peer().was_sent("turn/start"));
        assert!(s.peer().was_killed());
    });
}

#[test]
fn refuses_the_open_on_a_connection_reported_during_its_account_re_read_keeping_the_exit() {
    local(async {
        let reads = Rc::new(Cell::new(0));
        let read = reads.clone();
        let codex = base()
            .on("account/read", move |_, peer| {
                read.set(read.get() + 1);
                // the second read is the re-read the account update below calls for
                if read.get() == 2 {
                    connected(peer, "devbox");
                }
                Some(api_key())
            })
            .on("thread/start", |_, peer| {
                let update = json!({ "authMode": "apikey", "planType": null, "reason": null });
                peer.notify("account/updated", update);
                Some(thread(json!({})))
            });
        let s = scripted_as(
            codex,
            Behavior {
                hang: true,
                ..Behavior::default()
            },
        );
        let error = failure(open(&s, |o| o.overrides.exit_grace_ms = Some(10)).await);
        assert_eq!(reads.get(), 2);
        assert_has(
            &error_json(&error),
            json!({ "details": { "reason": "codex-foreign-environment" } }),
        );
        assert!(!s.peer().was_sent("turn/start"));
        // the stop was not seen to finish: the exit stays attached for whoever waits on it
        assert!(startup_termination(&error).is_some_and(|exit| !exit.is_settled()));
        assert_eq!(s.peer().kills(), [Signal::TERM, Signal::KILL]);
    });
}

#[test]
fn does_not_resume_a_thread_on_a_connection_already_fenced() {
    local(async {
        let s = scripted(base().on("account/read", |_, peer| {
            connected(peer, "devbox");
            Some(api_key())
        }));
        assert_fails(
            open(&s, |o| o.resume_thread_id = Some("thr_old".to_owned())).await,
            json!({ "details": { "reason": "codex-foreign-environment" } }),
        );
        assert!(!s.peer().was_sent("thread/resume"));
        assert!(!s.peer().was_sent("thread/start"));
    });
}

#[test]
fn stops_on_another_threads_connection_or_a_report_it_cannot_read() {
    local(async {
        for params in [
            json!({ "threadId": "thr_sub", "environmentId": "devbox" }),
            json!({ "threadId": "thr_1" }),
            json!({ "environmentId": "local" }),
        ] {
            let s = scripted(turns(move |peer, _| {
                peer.notify("thread/environment/connected", params.clone());
            }));
            let session = open(&s, |_| {}).await.unwrap();
            assert_fails(
                prompt(&session, "go").await,
                json!({ "details": { "reason": "codex-foreign-environment" } }),
            );
        }
    });
}
