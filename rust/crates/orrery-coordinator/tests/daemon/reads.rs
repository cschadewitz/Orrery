//! What the daemon answers over the fixtures of packages/daemon/test/fixture.ts: its reads against what
//! TypeScript answered over the same ones (rust/vectors/reads/read-model.rec.mjs), and that a socket
//! hears its store.

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_js::json::{parse, to_value};
use orrery_testkit::{local, until};
use orrery_vectors::load;
use pretty_assertions::assert_eq;
use serde::Deserialize;

use crate::daemon::{Daemon, Parts, hello, refused};
use crate::fixture::Fixture;

#[derive(Deserialize)]
struct Call {
    store: String,
    method: String,
    params: Json,
    /// The runs a scoped caller does not see. An owner sees them all.
    hidden: Option<Vec<String>>,
}

/// An event's id is made up, and the recording has one instead; so has a lease's machine.
fn as_recorded(method: &str, answer: &mut Json) {
    if method == "runs.events" {
        for event in answer["events"].as_array_mut().unwrap() {
            let id = format!("evt-{}-{}", event["runId"].as_str().unwrap(), event["seq"]);
            event["id"] = json!(id);
        }
    }
    let runs = match answer.get_mut("runs") {
        Some(runs) => runs.as_array_mut().unwrap().iter_mut().collect(),
        None => Vec::from_iter(answer.get_mut("run")),
    };
    for run in runs {
        if let Some(host) = run.pointer_mut("/operations/owner/host") {
            *host = json!("host");
        }
    }
}

#[test]
fn the_reads_of_an_owner_answer_over_the_wire_what_typescript_does() {
    local(async {
        let recorded = load("reads/read-model.calls");
        for (store, fixture) in [
            ("empty", Fixture::empty()),
            ("runs", Fixture::runs().await),
            ("artifacts", Fixture::artifacts().await),
        ] {
            let daemon = Daemon::start(Parts::over(fixture)).await;
            let token = daemon.issue("laptop", PresetName::Owner).await.token;
            let mut asked = 0;
            for case in recorded.cases() {
                let call: Call = case.input();
                if call.store != store || call.hidden.is_some() {
                    continue;
                }
                asked += 1;
                let said = match daemon.call(&token, &call.method, call.params).await {
                    Ok(mut answer) => {
                        as_recorded(&call.method, &mut answer);
                        json!({ "answer": answer })
                    }
                    Err(error) => json!({ "code": error.code, "message": error.message }),
                };
                let expected = match &case.answer {
                    // A daemon says of each listed gate which action takes a correction, from the workflow
                    // the run was pinned to. The fixture's run has none, so TypeScript's daemon refuses the
                    // list too, which its read model alone (what is recorded) answers.
                    orrery_vectors::Answer::Output(answer)
                        if call.method == "inputs.list" && parse(answer).unwrap()["answer"]["inputs"] != json!([]) =>
                    {
                        json!({
                            "code": "RUN_STATE",
                            "message": "The pinned input declaration is unavailable",
                        })
                    }
                    orrery_vectors::Answer::Output(answer) => parse(answer).unwrap(),
                    orrery_vectors::Answer::Error(error) => {
                        let error = parse(error).unwrap();
                        json!({ "code": error["code"], "message": error["message"] })
                    }
                };
                assert_eq!(said, expected, "{}", case.name);
            }
            assert!(asked > 0, "nothing is recorded over {store}");
            daemon.close().await;
        }
    });
}

#[test]
fn a_daemon_says_who_it_is_audits_what_it_refuses_and_pushes_what_its_store_takes() {
    local(async {
        let daemon = Daemon::start(Parts::over(Fixture::runs().await)).await;
        let owner = daemon.issue("laptop", PresetName::Owner).await.token;
        let greeted = daemon.call(&owner, "hello", hello()).await.unwrap();
        assert_eq!(greeted["identity"], to_value(&daemon.target));

        let viewer = daemon.issue("viewer", PresetName::Viewer).await.token;
        let cancelled = daemon
            .call(&viewer, "runs.cancel", json!({ "runId": "run-gate" }))
            .await;
        assert_eq!(refused(&cancelled), ("AUTH_FORBIDDEN", None));
        let audited = to_value(daemon.audit.records.borrow().last().unwrap());
        assert_eq!(audited["operation"], json!("runs.cancel"));
        assert_eq!(audited["outcome"], json!("denied"));
        assert_eq!(audited["actor"]["principal"], json!("viewer"));

        let socket = daemon.socket(&owner).await;
        socket.call("subscribe", json!({ "runId": "run-gate" })).await.unwrap();
        daemon.fixture.append("run.resumed", "run-gate", json!({})).await;
        until(|| !socket.heard("event.appended").is_empty()).await;
        let heard = &socket.heard("event.appended")[0];
        assert_eq!(heard["event"]["type"], json!("run.resumed"), "{heard}");
        daemon.close().await;
    });
}
