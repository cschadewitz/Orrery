//! Corrections that a person gives a run instead of an answer, over `orrery-daemon serve`: from
//! revision-bootstrap.test.ts, and what revision-rpc-wiring.test.ts checks of the daemon that the
//! `orrery revisions` command asks.

use orrery_auth::Permission;
use orrery_auth::credentials::{IssueOptions, Issued};
use orrery_auth::principal::{Grant, ResourceScope, RunScope};
use orrery_base::{Json, json};
use orrery_testkit::{TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;

use crate::program::{Daemon, eventually, issue, revoke};

const CONFIG: &str = "storeDir: .orrery\nworkflows: ['workflows/*.yaml']\ntemplates: []\n\
                      agents: [{ id: worker, command: orrery-test-no-such-agent }]\n";
const REVISE: &str = "
id: revise
name: Revise
version: '1'
start: start
nodes:
  start: {type: start}
  gate:
    type: gate
    question: Continue?
    options: [changes, done]
    revision:
      actionId: changes
      destinationNodeId: agent
      payload: {kind: text, maxBytes: 65536}
      composition: replace-revision-slot
  agent: {type: agent, agent: worker, prompt: Original}
  end: {type: end}
edges:
  - {from: start, to: gate}
  - {from: gate, to: agent, when: \"choice == 'changes'\"}
  - {from: gate, to: end, when: \"choice == 'done'\"}
  - {from: agent, to: end}
";

/// A run of alice's that waits at a gate which takes a correction.
struct Fixture {
    workspace: TempWorkspace,
    daemon: Daemon,
    writer: Issued,
    reader: Issued,
    other: Issued,
    run_id: Json,
}

impl Fixture {
    fn new() -> Fixture {
        let workspace = TempWorkspace::with_config(CONFIG);
        workspace.write("workflows/revise.yaml", REVISE);
        let daemon = Daemon::start(&workspace, &[]);
        let grant = |principal: &str, permissions: &[Permission]| {
            let scope = ResourceScope {
                workflows: Grant::Only(vec!["revise".to_owned()]),
                runs: RunScope::Owned,
                plans: None,
            };
            let options = IssueOptions {
                principal: principal.to_owned(),
                permissions: Some(permissions.to_vec()),
                scope: Some(scope),
                ..IssueOptions::default()
            };
            issue(&workspace, options)
        };
        let correct = [Permission::RunsRead, Permission::InputsAnswer, Permission::RunsControl];
        // The run is started over the wire here, which takes one permission more.
        let writer = grant("alice", &[&correct[..], &[Permission::RunsStart]].concat());
        let reader = grant("alice", &correct[..1]);
        let other = grant("bob", &correct);
        let admission = json!({ "workflowId": "revise", "idempotencyKey": "one" });
        let run_id = daemon.ok_as(Some(&writer.token), "runs.admit", admission)["runId"].clone();
        let f = Fixture {
            workspace,
            daemon,
            writer,
            reader,
            other,
            run_id,
        };
        eventually(|| {
            let run = f.ok("runs.get", json!({ "runId": f.run_id }))["run"].clone();
            (run["status"] == json!("waiting")).then_some(()).ok_or(run)
        });
        f
    }

    #[track_caller]
    fn ok(&self, method: &str, params: Json) -> Json {
        self.daemon.ok_as(Some(&self.writer.token), method, params)
    }

    #[track_caller]
    fn refused(&self, credential: &Issued, method: &str, params: Json) -> Json {
        self.daemon.refused_as(Some(&credential.token), method, params)
    }

    /// `inputs.list` as `orrery revisions discover` asks it.
    #[track_caller]
    fn discover(&self) -> Json {
        self.ok(
            "inputs.list",
            json!({ "runId": self.run_id, "revisionRunIds": [self.run_id] }),
        )
    }

    /// A correction of the run at its gate.
    #[track_caller]
    fn correction(&self, key: &str) -> Json {
        let boundary = &self.discover()["inputs"][0]["revision"];
        json!({
            "command": {
                "target": boundary["target"],
                "actionId": "changes",
                "payload": { "kind": "text", "text": "PRIVATE CORRECTION" },
            },
            "retry": { "idempotencyKey": key },
        })
    }

    fn log(&self) -> String {
        let run_id = self.run_id.as_str().unwrap();
        self.workspace.read(&format!(".orrery/runs/{run_id}.jsonl"))
    }

    fn events(&self) -> Vec<Json> {
        let log = self.log();
        log.lines().map(|line| orrery_js::json::parse(line).unwrap()).collect()
    }

    /// Nothing went on with the run, and nothing of the text is in its public log.
    #[track_caller]
    fn assert_parked(&self) {
        let events = self.events();
        let went_on = |event: &&Json| [json!("run.resumed"), json!("step.scheduled")].contains(&event["type"]);
        let scheduled: Vec<_> = events
            .iter()
            .filter(went_on)
            .map(|event| &event["payload"]["nodeId"])
            .collect();
        assert_eq!(scheduled, [&json!("start"), &json!("gate")]);
        assert!(!self.log().contains("PRIVATE"));
        assert_eq!(
            self.ok("runs.get", json!({ "runId": self.run_id }))["run"]["status"],
            json!("waiting")
        );
    }
}

#[test]
fn a_run_parks_where_it_takes_a_correction_and_not_the_action_as_an_answer() {
    let f = Fixture::new();
    let listed = f.discover();
    let [input] = &listed["inputs"].as_array().unwrap()[..] else {
        panic!("one input: {listed}")
    };
    assert_eq!(listed["waiting"], json!(1));
    let boundary = &input["revision"];
    assert_includes(
        boundary,
        json!({
            "target": { "runId": f.run_id, "stepRunId": input["stepRunId"], "requestId": input["id"] },
            "capability": {
                "actionId": "changes",
                "destinationNodeId": "agent",
                "payload": { "kind": "text", "maxBytes": 65536 },
            },
        }),
    );
    assert_eq!(listed["pendingRevisions"], json!({ "items": [], "incomplete": false }));
    let marked = |f: &Fixture| {
        let events = f.events().into_iter();
        events
            .filter(|event| event["type"] == json!("revision.recorded"))
            .collect::<Vec<_>>()
    };
    let [marker] = &marked(&f)[..] else {
        panic!("one record: {:?}", marked(&f))
    };
    assert!(marker["executionPayloadRef"].is_string(), "{marker}");

    let answer = json!({ "requestId": input["id"], "runId": f.run_id, "optionId": "changes" });
    assert_eq!(f.refused(&f.writer, "inputs.answer", answer), json!("NOT_SUPPORTED"));
    let still = &f.discover()["inputs"];
    assert_eq!(still.as_array().unwrap().len(), 1);
    assert_eq!(still[0]["revision"], *boundary);
    assert_eq!(marked(&f).len(), 1);
    f.assert_parked();
}

#[test]
fn a_correction_is_given_replayed_inspected_and_replaced_without_going_on_with_the_run() {
    let f = Fixture::new();
    let submission = f.correction(" retained key ");
    let first = f.ok("inputs.revise", submission.clone());
    assert_eq!(
        (&first["state"], &first["replayed"]),
        (&json!("resolved"), &json!(false)),
        "{first}"
    );
    let replay_of = |receipt: &Json| {
        let mut replay = receipt.clone();
        replay["replayed"] = json!(true);
        replay
    };
    assert_eq!(f.ok("inputs.revise", submission.clone()), replay_of(&first));
    let mut different = submission.clone();
    different["command"]["payload"]["text"] = json!("different");
    assert_eq!(
        f.refused(&f.writer, "inputs.revise", different),
        json!("RETRY_CONFLICT")
    );

    let receipt = &first["result"];
    let target = json!({
        "runId": f.run_id,
        "revisionId": receipt["revisionId"],
        "destinationId": receipt["target"]["destinationId"],
        "attemptId": receipt["attemptId"],
    });
    let inspect = |target: &Json| json!({ "target": target });
    assert_includes(
        &f.ok("inputs.revisionPending", inspect(&target)),
        json!({ "payload": submission["command"]["payload"], "replacementAllowed": true }),
    );
    let found = f.discover();
    assert_eq!(found["inputs"], json!([]));
    assert_includes(
        &found["pendingRevisions"],
        json!({ "items": [{ "target": target }], "incomplete": false }),
    );
    assert!(!orrery_js::json::stringify(&found).contains("PRIVATE CORRECTION"));

    let replacement = json!({
        "command": {
            "target": target,
            "expectedRevision": receipt["expectedRevision"],
            "payload": { "kind": "text", "text": "PRIVATE REPLACEMENT" },
        },
        "retry": { "idempotencyKey": "replacement-key" },
    });
    let changed = f.ok("inputs.replaceRevision", replacement.clone());
    assert_eq!(changed["state"], json!("resolved"), "{changed}");
    assert_ne!(changed["result"]["revisionId"], receipt["revisionId"]);
    assert_eq!(f.ok("inputs.replaceRevision", replacement.clone()), replay_of(&changed));
    let mut current = target.clone();
    current["revisionId"] = changed["result"]["revisionId"].clone();
    let pending = f.ok("inputs.revisionPending", inspect(&current));
    assert_eq!(pending["payload"], replacement["command"]["payload"]);

    let shown = f
        .daemon
        .ok_as(Some(&f.reader.token), "inputs.revisionPending", inspect(&current));
    assert_eq!(
        (shown.get("payload"), &shown["replacementAllowed"]),
        (None, &json!(false))
    );
    let mut denied = submission;
    denied["retry"]["idempotencyKey"] = json!("denied-key");
    assert_eq!(f.refused(&f.reader, "inputs.revise", denied), json!("AUTH_FORBIDDEN"));
    let hidden = f.refused(&f.other, "inputs.revisionPending", inspect(&current));
    assert_eq!(hidden, json!("RUN_NOT_FOUND"));
    f.assert_parked();
    revoke(&f.workspace, &f.writer.credential.id);
    let gone = f.refused(&f.writer, "inputs.revisionPending", inspect(&current));
    assert_eq!(gone, json!("AUTH_INVALID"));
}

#[test]
fn a_correction_whose_answer_was_lost_is_kept_once_and_replayed_under_its_key() {
    let f = Fixture::new();
    let submission = f.correction("retain-after-loss");
    // Its answer is on the way, and the connection ends before the caller has read any of it.
    let connection = f.daemon.send(Some(&f.writer.token), "inputs.revise", &submission);
    assert_eq!(connection.peek(&mut [0]).unwrap(), 1);
    drop(connection);
    let pending = f.discover()["pendingRevisions"].clone();
    assert_eq!(pending["items"][0]["state"], json!("pending"), "{pending}");
    let replay = f.ok("inputs.revise", submission);
    assert_includes(&replay, json!({ "state": "resolved", "replayed": true }));
    assert_eq!(
        replay["result"]["revisionId"],
        pending["items"][0]["target"]["revisionId"]
    );
    assert_eq!(f.discover()["pendingRevisions"], pending);
    f.assert_parked();
}
