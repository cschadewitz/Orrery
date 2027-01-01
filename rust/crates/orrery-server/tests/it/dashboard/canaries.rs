//! The canary cases of `packages/daemon/test/dashboard-reads-2004.test.ts` and
//! `dashboard-reads-2005.test.ts`: nothing a run, an ask, an agent, an artifact, an error, the
//! configuration or the host collector holds reaches a dashboard reply.

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_core::util::hash::sha256;
use orrery_js::json::{from_value, stringify};
use orrery_protocol::{
    DASHBOARD_AGENTS_METHOD, DASHBOARD_ATTENTION_METHOD, DASHBOARD_FLEET_METHOD, DASHBOARD_METHODS,
    DASHBOARD_OVERVIEW_METHOD, DASHBOARD_RUN_METHOD, DASHBOARD_RUNS_METHOD,
};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::flag_on;
use super::reads_fixture::{Boot, Collector, Live, Populated, canary, column, ok, populated, rows, spawn_failed, text};
use crate::support::{Client, run};

/// Agent output, an artifact, and two runs that failed: one with a path and an error's text beside its
/// code, one whose code is no machine word and so is text too. The failed runs are returned.
async fn plant(h: &Populated) -> (String, String) {
    let working = &h.working.run_id;
    let output = json!({
        "stepRunId": h.working.step_run_id,
        "sessionId": "s-1",
        "update": { "kind": "agent_message_chunk", "text": canary::OUTPUT },
    });
    h.append("agent.update", working, output).await;
    let body = format!("# {}\n", canary::ARTIFACT);
    let artifact = json!({
        "id": "artifact-canary",
        "kind": "spec",
        "name": "spec",
        "path": format!("/tmp/{}.md", canary::ARTIFACT),
        "mediaType": "text/markdown",
        "contentHash": sha256(&body),
        "size": body.len(),
        "version": 1,
        "producedBy": { "runId": working, "stepRunId": h.working.step_run_id, "agentId": "builder" },
        "parents": [],
        "data": { "secret": canary::ARTIFACT },
        "createdAt": h.working.requested_at,
    });
    let stored = from_value(artifact.clone()).unwrap();
    h.kept.stores.artifacts.put(stored, body.into_bytes()).await.unwrap();
    let recorded = json!({ "stepRunId": h.working.step_run_id, "artifact": artifact });
    h.append("artifact.recorded", working, recorded).await;

    let failing = h.launch(h.token("owner"), "gated").await;
    let error = json!({
        "code": "STEP_TIMEOUT",
        "message": format!("the build failed: {}", canary::ERROR),
        "details": { "path": format!("/srv/{}", canary::PATH), "stderr": canary::ERROR },
    });
    h.append("run.failed", &failing, json!({ "error": error })).await;
    let worded = h.launch(h.token("owner"), "gated").await;
    let error = json!({ "code": format!("failed: {}", canary::CODE), "message": canary::ERROR });
    h.append("run.failed", &worded, json!({ "error": error })).await;
    h.health().record_failure("builder", &spawn_failed());
    (failing, worded)
}

/// Each canary is there for the owner's direct reads, so each was really planted.
async fn is_planted(h: &Populated, failing: &str) {
    let working = json!({ "runId": h.working.run_id });
    let failed = json!({ "status": ["failed"] });
    for (method, params, canaries) in [
        ("runs.get", working.clone(), &[canary::VARIABLE][..]),
        ("runs.get", json!({ "runId": failing }), &[canary::ERROR]),
        ("runs.events", working, &[canary::OUTPUT, canary::PATH]),
        ("runs.events", json!({ "runId": failing }), &[canary::PATH]),
        ("runs.list", failed, &[canary::ERROR, canary::CODE]),
        (
            "artifacts.get",
            json!({ "artifactId": "artifact-canary" }),
            &[canary::ARTIFACT],
        ),
        ("inputs.list", json!({}), &[canary::QUESTION, canary::OPTION]),
        ("agents.list", json!({}), &[canary::COMMAND, canary::ERROR]),
        ("config.get", json!({}), &[canary::CONFIG]),
    ] {
        let reply = h.result(h.token("owner"), method, params).await;
        for planted in canaries {
            assert!(stringify(&reply).contains(planted), "{method} has no {planted}");
        }
    }
    let hello = h.hello(h.token("owner")).await;
    assert!(text(&hello["storeDir"]).contains(canary::CONFIG));
}

/// The rows cover the planted work: the failures with their codes, the ask with its place, the agent with
/// its health.
async fn is_covered(h: &Live, owner: &str, ask: &str, failing: &str, worded: &str) {
    let failed = h.every(owner, "runs", json!({ "status": ["failed"] }), 100).await;
    for (run_id, code) in [(failing, "STEP_TIMEOUT"), (worded, "UNKNOWN")] {
        let row = failed.iter().find(|row| row["runId"] == run_id).expect("a row");
        assert_eq!(row["failure"], json!({ "code": code }));
    }
    let attention = h.every(owner, "attention", json!({}), 100).await;
    assert!(column(&attention, "requestId").contains(&ask.into()));
    assert!(attention.iter().any(|row| row["failure"]["code"] == "STEP_TIMEOUT"));
    let agents = h.data(owner, "agents", json!({})).await;
    let builder = json!({ "agentId": "builder", "health": "down", "failure": { "code": "INTERNAL" } });
    assert_includes(&rows(ok(&agents["agents"]))[0], builder);
    let overview = h.data(owner, "overview", json!({})).await;
    let counts = json!({ "counts": { "waiting": 6, "failed": 4 }, "total": 12 });
    assert_includes(ok(&overview["runs"]), counts);
    assert_eq!(*ok(&overview["attention"]), json!({ "waiting": 6 }));
    assert_includes(ok(&overview["agents"]), json!({ "health": { "down": 2 } }));
    ok(&overview["host"]);
}

#[test]
fn nothing_planted_in_the_store_the_agents_or_the_configuration_reaches_a_dashboard_reply() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let (failing, worded) = plant(&h).await;
        is_planted(&h, &failing).await;
        is_covered(&h, h.token("owner"), &h.working.id, &failing, &worded).await;

        let every_run = h.listed(h.token("owner"), json!({})).await;
        let mut replies: Vec<Json> = Vec::new();
        for name in ["owner", "viewer", "client"] {
            let token = h.token(name);
            let mut asked = vec![
                (DASHBOARD_RUNS_METHOD, json!({ "limit": 100 })),
                (DASHBOARD_RUNS_METHOD, json!({ "status": ["failed"] })),
                (DASHBOARD_ATTENTION_METHOD, json!({ "limit": 100 })),
                (DASHBOARD_AGENTS_METHOD, json!({})),
            ];
            asked.extend(
                every_run
                    .iter()
                    .map(|id| (DASHBOARD_RUN_METHOD, json!({ "runId": id }))),
            );
            for (method, params) in asked {
                replies.push(h.rpc(token, method, params).await.json());
            }
            // Each read once more over the socket.
            let mut socket = Client::open_as(&h.daemon, token).await;
            for method in DASHBOARD_METHODS.iter().filter(|name| **name != DASHBOARD_FLEET_METHOD) {
                let params = match *method {
                    DASHBOARD_RUN_METHOD => json!({ "runId": h.working.run_id }),
                    _ => json!({}),
                };
                let over_http = h.rpc(token, method, params.clone()).await.json();
                let over_socket = socket.call(method, params).await;
                for reply in [over_http, over_socket] {
                    assert_eq!(reply["ok"], true, "{method}: {reply}");
                    replies.push(reply);
                }
            }
        }
        for reply in &replies {
            holds_nothing_planted(reply);
            for (_, token) in h.callers() {
                assert!(!stringify(reply).contains(token));
            }
        }
        h.close().await;
    });
}

#[test]
fn a_collectors_error_is_a_fixed_word() {
    run(async {
        let _flag = flag_on();
        let h = Live::start(Boot {
            collector: Collector::Failing,
            ..Boot::default()
        })
        .await;
        let owner = h.issue("owner", PresetName::Owner).await;
        let reply = h.rpc(&owner, DASHBOARD_OVERVIEW_METHOD, json!({})).await.json();
        let busy = json!({ "state": "unavailable", "reason": "busy" });
        assert_eq!(reply["result"]["data"]["host"], busy);
        holds_nothing_planted(&reply);
        assert!(!stringify(&reply).contains("EACCES"), "{reply}");
        h.close().await;
    });
}

fn holds_nothing_planted(reply: &Json) {
    let written = stringify(reply);
    let folded = written.to_lowercase();
    for planted in canary::ALL {
        assert!(!written.contains(planted), "{planted} is in {written}");
        // Nor any eight-character window of its tail, whatever the case.
        let tail = planted.rsplit('-').next().unwrap().to_lowercase();
        for start in 0..=tail.len() - 8 {
            let window = &tail[start..start + 8];
            assert!(!folded.contains(window), "{window} of {planted} is in {written}");
        }
    }
    // No answered packet names a member that could hold what is withheld. (A refusal is the daemon's own
    // error, with the message of a run that is not found.)
    if reply["ok"] == true {
        for member in [
            "vars",
            "question",
            "options",
            "message",
            "command",
            "cwd",
            "path",
            "workspace",
        ] {
            assert!(!written.contains(&format!("\"{member}\":")), "{member} is in {written}");
        }
    }
}
