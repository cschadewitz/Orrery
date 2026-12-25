//! `api.lifecycle` (#1932, experimental flag `hooks`; docs/hooks.md): through the daemon's bootstrap, a
//! plugin observes `run.finished` and gates `step.pre`. With the flag off a plugin sees no
//! `api.lifecycle`, no gate is asked, no bus is started and runs log exactly what they logged before. A
//! harmless synthetic canary sent through a gate that throws and through a gate's reason never reaches
//! the run's public log, its private execution record, the step's error or the daemon's log unredacted.
//! From packages/cli/test/lifecycle-plugin-1932.test.ts.

use orrery_base::{Json, json};
use orrery_daemon::bootstrap::App;
use orrery_js::json::{stringify, to_value};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::execution_events;
use orrery_testkit::assert_includes;

use crate::installation::{Installation, TELL, TINY, events, run, with_plugins};

/// What its gate does is in `probe.json`.
const PLUGIN: &str = r#"
import { readFileSync } from "node:fs";
const probe = JSON.parse(readFileSync(new URL("probe.json", import.meta.url), "utf8"));
export default {
  name: "lifecycle-probe",
  register(api) {
    tell("has-lifecycle", "lifecycle" in api);
    if (!api.lifecycle) return;
    api.lifecycle.on("run.finished", (event) => tell("finished", event));
    api.lifecycle.gate(
      "step.pre",
      (event) => {
        tell("asked", event);
        if (!probe.block) return undefined;
        if (probe.mode === "throw") throw new Error("could not reach the freeze list: " + probe.reason);
        return { decision: "block", reason: probe.reason };
      },
      { id: "release-freeze", retainReason: probe.retain },
    );
  },
};
"#;

/// Synthetic: no real credential. Its tail has i/l/o/u, which no ULID or hex id holds, so any six
/// characters of it found anywhere are a disclosure.
const CANARY: &str = "SYNTHETIC-CANARY-HOOKGATE-k3uR8iL5oQ2uX7iN";

fn leaks(value: &Json) -> bool {
    let text = stringify(value).to_lowercase();
    let tail = CANARY.rsplit('-').next().unwrap().to_lowercase();
    (0..=tail.len() - 6).any(|at| text.contains(&tail[at..at + 6]))
}

const SECRETIVE: &str = "id: secretive
name: Secretive
inputSchema:
  fields:
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
";

fn daemon(probe: &Json) -> Installation {
    let files = Installation::new(&format!("{TELL}{PLUGIN}"), TINY);
    files.files.write("secretive.yaml", SECRETIVE);
    files.files.write("probe.json", &stringify(probe));
    files.set("workflows", json!(["flow.yaml", "secretive.yaml"]));
    files
}

async fn start(app: &App, workflow: &str, vars: Json) -> String {
    let options = StartRunOptions {
        workflow_id: Some(workflow.to_owned()),
        vars: vars.as_object().cloned(),
        ..StartRunOptions::default()
    };
    app.orchestrator.start_run(options, None).await.unwrap()
}

/// The log, with only what an error says for a program.
fn shape(events: &[Json]) -> Vec<Json> {
    let shape = |event: &Json| match event["type"].as_str() {
        Some("step.failed") => {
            let payload = &event["payload"];
            json!({ "code": payload["error"]["code"], "willRetry": payload["willRetry"] })
        }
        _ => event["type"].clone(),
    };
    events.iter().map(shape).collect()
}

fn failed(events: &[Json]) -> &Json {
    let failed = events.iter().find(|event| event["type"] == json!("step.failed"));
    &failed.expect("a failed step")["payload"]
}

/// What a run leaves behind that began with the canary as its sensitive input.
struct CanaryRun {
    status: String,
    log: Vec<Json>,
    /// Where the canary must not be: the public log, the private record without its launch input, the
    /// run and the daemon's own log.
    evidence: Json,
    /// The step's error in the private record.
    error: Json,
    lines: Vec<Json>,
}

async fn canary_run(probe: Json) -> CanaryRun {
    let files = daemon(&probe);
    let app = files.boot().await;
    let id = start(&app, "secretive", json!({ "token": CANARY })).await;
    let state = app.orchestrator.run(&id).await.unwrap();
    app.lifecycle.as_ref().unwrap().settled().await;
    let stores = app.orchestrator.stores();
    let public = stores.events.read(&id).await.unwrap();
    let log: Vec<Json> = public.iter().map(to_value).collect();
    // The private record kept for authoritative replay: what each event held before the public log
    // scrubbed it.
    let private = execution_events(public, &*stores.execution).await.unwrap();
    let mut private: Vec<Json> = private.iter().map(to_value).collect();
    // It holds the canary once, by design: the launch input itself, as `run.created` recorded it. That
    // is what makes it a secret of this run; everything else in the record is checked for it.
    assert_eq!(private[0]["type"], json!("run.created"));
    assert!(leaks(&private[0]["payload"]["vars"]));
    private[0]["payload"]["vars"] = json!("(the launch input)");
    let error = failed(&private)["error"].clone();
    let lines = files.lines.all().into_iter();
    let lines: Vec<Json> = lines
        .map(|line| json!({ "msg": line.message, "fields": line.fields }))
        .collect();
    app.close().await;
    CanaryRun {
        status: state.run.status.to_string(),
        evidence: json!([log, private, to_value(&state.run), lines]),
        log,
        error,
        lines,
    }
}

#[test]
fn lets_a_plugin_observe_run_finished() {
    with_plugins(&["hooks"], async || {
        let files = daemon(&json!({ "block": false }));
        let app = files.boot().await;
        assert_eq!(files.told("has-lifecycle"), [json!(true)]);
        let id = start(&app, "tiny", Json::Null).await;
        assert_eq!(run(&app, &id).await, "completed");
        app.lifecycle.as_ref().unwrap().settled().await;
        let finished = files.told("finished");
        assert_eq!(finished.len(), 1);
        assert_includes(
            &finished[0],
            json!({
                "version": 1, "name": "run.finished", "runId": id,
                "payload": { "status": "completed", "outcome": "success" },
            }),
        );
        // The gate was asked before each step started, and let both run.
        let asked = files.told("asked");
        let names: Vec<&Json> = asked.iter().map(|event| &event["name"]).collect();
        assert_eq!(names, [&json!("step.pre"), &json!("step.pre")]);
        assert_includes(&asked[0], json!({ "runId": id, "payload": { "inputArtifactIds": [] } }));
        app.close().await;
    });
}

#[test]
fn lets_a_plugin_gate_step_pre() {
    with_plugins(&["hooks"], async || {
        let files = daemon(&json!({ "block": true, "reason": "frozen for the release" }));
        let app = files.boot().await;
        let id = start(&app, "tiny", Json::Null).await;
        assert_eq!(run(&app, &id).await, "failed");
        // The step fails before it starts, and is not tried again.
        let log = events(&app, &id).await;
        assert_eq!(
            shape(&log),
            [
                json!("run.created"),
                json!("run.started"),
                json!("step.scheduled"),
                json!({ "code": "HOOK_BLOCKED", "willRetry": false }),
                json!("run.failed"),
            ]
        );
        assert_includes(
            failed(&log),
            json!({
                "effect": "none",
                "error": {
                    "message": "step.pre gate release-freeze blocked the step",
                    "details": { "gate": "release-freeze", "failed": false },
                },
            }),
        );
        // The gate did not opt in to keep its reason, so none is recorded.
        assert!(!stringify(&json!(log)).contains("frozen for the release"));
        app.lifecycle.as_ref().unwrap().settled().await;
        let finished = files.told("finished");
        assert_eq!(finished.len(), 1);
        assert_includes(
            &finished[0]["payload"],
            json!({ "status": "failed", "outcome": "failure", "errorCode": "HOOK_BLOCKED" }),
        );
        app.close().await;
    });
}

#[test]
fn never_records_what_a_gate_throws() {
    with_plugins(&["hooks"], async || {
        let probe = json!({ "block": true, "mode": "throw", "retain": true, "reason": CANARY });
        let left = canary_run(probe).await;
        assert_eq!(left.status, "failed");
        assert_eq!(
            left.error,
            json!({
                "code": "HOOK_BLOCKED",
                "message": "step.pre gate release-freeze failed (HOOK_GATE_THREW), which counts as a block",
                "details": { "gate": "release-freeze", "failed": true, "failure": "HOOK_GATE_THREW" },
            })
        );
        // The daemon logged the failure by its code and fixed message.
        let logged = left
            .lines
            .iter()
            .find(|line| line["msg"] == json!("lifecycle gate failed"));
        assert_includes(
            &logged.expect("a line about the gate")["fields"],
            json!({ "gateId": "release-freeze", "code": "HOOK_GATE_THREW", "message": "the gate threw" }),
        );
        assert!(!leaks(&left.evidence));
    });
}

#[test]
fn drops_a_gates_reason_unless_the_gate_opted_in() {
    with_plugins(&["hooks"], async || {
        let probe = json!({ "block": true, "retain": false, "reason": format!("frozen: {CANARY}") });
        let left = canary_run(probe).await;
        assert_eq!(
            left.error,
            json!({
                "code": "HOOK_BLOCKED",
                "message": "step.pre gate release-freeze blocked the step",
                "details": { "gate": "release-freeze", "failed": false },
            })
        );
        assert!(!leaks(&left.evidence));
    });
}

/// In the public log and the private record alike.
#[test]
fn keeps_an_opted_in_reason_redacted_by_the_runs_redaction() {
    with_plugins(&["hooks"], async || {
        let probe = json!({ "block": true, "retain": true, "reason": format!("frozen: {CANARY}") });
        let left = canary_run(probe).await;
        let details = json!({ "gate": "release-freeze", "failed": false, "reason": "frozen: [REDACTED]" });
        assert_eq!(
            left.error,
            json!({
                "code": "HOOK_BLOCKED",
                "message": "step.pre gate release-freeze blocked the step",
                "details": details,
            })
        );
        assert_eq!(failed(&left.log)["error"]["details"], details);
        assert!(!leaks(&left.evidence));
    });
}

#[test]
fn changes_nothing_with_the_flag_off() {
    with_plugins(&[], async || {
        let files = daemon(&json!({ "block": true }));
        let app = files.boot().await;
        assert_eq!(files.told("has-lifecycle"), [json!(false)]);
        assert!(app.lifecycle.is_none());
        assert!(app.orchestrator.lifecycle_gates.get().is_none());
        let id = start(&app, "tiny", Json::Null).await;
        assert_eq!(run(&app, &id).await, "completed");
        assert_eq!(
            shape(&events(&app, &id).await),
            [
                "run.created",
                "run.started",
                "step.scheduled",
                "step.started",
                "step.completed",
                "step.scheduled",
                "step.started",
                "step.completed",
                "run.completed",
            ]
        );
        assert!(files.told("asked").is_empty() && files.told("finished").is_empty());
        app.close().await;
    });
}
