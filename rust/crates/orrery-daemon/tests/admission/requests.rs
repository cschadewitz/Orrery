//! Requests over `orrery-daemon serve`: from request-submission-production.test.ts,
//! serve-request-wiring.test.ts, submit-settlement.test.ts and admission-recovery.test.ts.

use orrery_base::{Json, json};
use orrery_model::RequestStatus;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::program::{Daemon, eventually, stored_requests};

const CONFIG: &str = "storeDir: .orrery\nworkflows: ['workflows/*.yaml']\ntemplates: []\n";

/// A workspace with the workflows alpha and beta, whose Requests run `workflow` unless they name one.
fn workspace(workflow: &str) -> TempWorkspace {
    let workspace = TempWorkspace::new();
    for id in ["alpha", "beta"] {
        workspace.write(
            &format!("workflows/{id}.yaml"),
            &format!(
                "id: {id}\nname: {id}\nversion: '1'\nstart: s\nnodes: {{s: {{type: start}}, e: {{type: end}}}}\n\
                 edges: [{{from: s, to: e}}]\n"
            ),
        );
    }
    runs_by_default(&workspace, workflow);
    workspace
}

fn runs_by_default(workspace: &TempWorkspace, workflow: &str) {
    let config = format!("{CONFIG}program: {{ workflow: {workflow}, itemWorkflow: {workflow} }}\n");
    workspace.write("orrery.config.yaml", &config);
}

/// A submission that ends before its run is made, because no Request can be stored: what a crash there leaves.
fn interrupted(workspace: &TempWorkspace, daemon: &Daemon, mut request: Json) -> Json {
    let documents = workspace.join(".orrery/requests.json");
    std::fs::create_dir(&documents).unwrap();
    request["body"] = json!("private body");
    let prepared = daemon.ok("requests.submit", request);
    std::fs::remove_dir(&documents).unwrap();
    assert_eq!(prepared["state"], json!("recoverable-failure"), "{prepared}");
    assert_eq!(prepared.get("runId"), None);
    assert_eq!(daemon.runs(), [Json::Null; 0]);
    prepared
}

fn generation(daemon: &Daemon) -> Json {
    let target = daemon.hello()["identity"].clone();
    daemon.ok("operator.config", json!({ "target": target }))["activeGeneration"].clone()
}

#[test]
fn a_submitted_request_is_its_callers_on_disk_and_is_driven_to_its_end() {
    let workspace = workspace("alpha");
    let daemon = Daemon::start(&workspace, &[]);
    let accepted = daemon.ok("requests.submit", json!({ "title": "one", "body": "body" }));
    assert_eq!(accepted["state"], json!("accepted"));
    let run_id = accepted["runId"].as_str().unwrap();
    let owners: Json = orrery_js::json::parse(&workspace.read("auth/ownership.json")).unwrap();
    assert_eq!(owners["runs"], json!({ run_id: "local-owner" }));
    let run = daemon.run_once(&accepted["runId"], "succeeded");
    assert_eq!(run["run"]["workflowId"], json!("alpha"));
}

#[test]
fn recovers_a_request_without_a_run_under_the_configuration_it_was_submitted_to() {
    let workspace = workspace("alpha");
    let first = Daemon::start(&workspace, &[]);
    let submitted_to = generation(&first);
    let request = json!({ "title": "private request", "expectedConfigGeneration": submitted_to });
    let prepared = interrupted(&workspace, &first, request);
    first.crash();

    runs_by_default(&workspace, "beta");
    let second = Daemon::start(&workspace, &[]);
    assert_ne!(generation(&second), submitted_to);
    let admission = json!({ "admissionId": prepared["admissionId"] });
    let recovered = second.ok("requests.reconcile", admission.clone());
    assert_eq!(recovered["state"], json!("accepted"), "{recovered}");
    let run = second.run_once(&recovered["runId"], "succeeded");
    assert_eq!(run["run"]["workflowId"], json!("alpha"));
    assert_eq!(second.ok("requests.reconcile", admission), recovered);
    let stale = json!({ "title": "another", "body": "", "expectedConfigGeneration": submitted_to });
    assert_eq!(second.refused("requests.submit", stale), json!("CONFIG_STALE"));
    assert_eq!(second.runs(), [recovered["runId"].clone()]);
}

/// The daemon's side of `orrery admissions list`, `inspect` and `reconcile`.
#[test]
fn finds_and_reconciles_after_a_restart_what_a_crash_left_prepared() {
    let workspace = workspace("alpha");
    let first = Daemon::start(&workspace, &[]);
    let prepared = interrupted(&workspace, &first, json!({ "title": "private title" }));
    first.crash();

    let second = Daemon::start(&workspace, &[]);
    let listed = second.ok("requests.admissions", json!({}));
    assert_eq!(listed, json!({ "admissions": [prepared] }));
    let admission = json!({ "admissionId": prepared["admissionId"] });
    assert_eq!(second.ok("requests.admission", admission.clone()), prepared);
    assert_eq!(second.runs(), [Json::Null; 0]);
    let accepted = second.ok("requests.reconcile", admission.clone());
    let run_id = &accepted["runId"];
    assert_eq!(
        accepted,
        json!({
            "state": "accepted",
            "admissionId": prepared["admissionId"],
            "requestId": prepared["requestId"],
            "runId": run_id,
        })
    );
    second.run_once(run_id, "succeeded");
    second.crash();

    let third = Daemon::start(&workspace, &[]);
    assert_eq!(third.runs(), std::slice::from_ref(run_id));
    assert_eq!(third.ok("requests.reconcile", admission), accepted);
    assert_eq!(third.runs(), std::slice::from_ref(run_id));
}

/// Everything the daemon keeps of its work, but the locks and the sign of life that come and go, and the place its
/// own round through the admissions has come to, which it writes every few seconds.
fn kept(workspace: &TempWorkspace) -> Vec<(String, Vec<u8>)> {
    let names = workspace.list(".orrery").into_iter();
    let names = names.filter(|name| !name.contains("lock") && !name.starts_with(".store-writers"));
    let names = names.filter(|name| name != "admission-retries/cursor.json");
    let names = names.map(|name| format!(".orrery/{name}"));
    let files = names.filter(|name| workspace.join(name).is_file());
    let files = files.chain(["auth/ownership.json".to_owned()]);
    let read = |name: String| (std::fs::read(workspace.join(&name)).unwrap(), name);
    files.map(read).map(|(bytes, name)| (name, bytes)).collect()
}

#[test]
fn a_strict_workflow_gets_the_request_alone_and_a_refused_submission_writes_nothing() {
    let workspace = workspace("alpha");
    workspace.write(
        "workflows/alpha.yaml",
        "id: alpha
name: Alpha
version: '1'
inputSchema:
  unknown: reject
  fields:
    request: {type: object, required: true}
start: s
nodes: {s: {type: start}, e: {type: end}}
edges: [{from: s, to: e}]
",
    );
    let daemon = Daemon::start(&workspace, &[]);
    let admitted = daemon.ok("requests.submit", json!({ "title": "Strict Request", "body": "" }));
    let run = daemon.run_once(&admitted["runId"], "succeeded");
    let vars: Vec<&String> = run["vars"].as_object().unwrap().keys().collect();
    assert_eq!(vars, ["request"]);
    // Nothing of the first submission is still being written.
    settled(&workspace, RequestStatus::Completed);
    let admissions = daemon.ok("requests.admissions", json!({}));
    let before = kept(&workspace);
    for (workflow, code) in [(None, "WORKFLOW_INPUT_INVALID"), (Some("beta"), "WORKFLOW_NOT_FOUND")] {
        let mut request = json!({ "title": "Bad", "body": "", "vars": { "itemWorkflow": "undeclared" } });
        if let Some(workflow) = workflow {
            request["workflowId"] = json!(workflow);
        }
        assert_eq!(daemon.refused("requests.submit", request), json!(code));
    }
    assert_eq!(daemon.ok("requests.admissions", json!({})), admissions);
    assert_eq!(daemon.runs(), [admitted["runId"].clone()]);
    assert_eq!(kept(&workspace), before);
}

/// The workspace's one Request, once it has this status.
fn settled(workspace: &TempWorkspace, status: RequestStatus) {
    eventually(|| match &stored_requests(workspace)[..] {
        [request] if request.status == status => Ok(()),
        requests => Err(json!(format!("{requests:?}"))),
    });
}

/// Each Request is stored as its run ended, and one whose run waits stays as it was.
#[test]
fn a_run_settles_its_request_as_it_ended() {
    const GATE: &str = "{ type: gate, question: \"Continue?\", options: [yes, no] }";
    const MISSING: &str = "{ type: agent, agent: missing, prompt: \"work\" }";
    const SILENT: &str = "{ type: agent, agent: silent, prompt: \"work\" }";
    // One is not there, and the other works on its prompt until it is cancelled.
    let wedged = concat!(env!("CARGO_MANIFEST_DIR"), "/../orrery-acp/tests/it/agents/wedged.mjs");
    let agents = format!(
        "agents:\n  - {{ id: missing, command: orrery-test-no-such-agent }}\n  \
         - {{ id: silent, command: node, args: ['{wedged}'], env: {{ COOPERATIVE: '1' }} }}\n"
    );
    for (outcome, work, run_status, expected) in [
        ("success", None, "succeeded", RequestStatus::Completed),
        ("failure", None, "failed", RequestStatus::Failed),
        ("execution", Some(MISSING), "failed", RequestStatus::Failed),
        ("cancelled", Some(SILENT), "cancelled", RequestStatus::Cancelled),
        ("paused", Some(GATE), "waiting", RequestStatus::Decomposing),
    ] {
        let workspace = TempWorkspace::with_config(&format!("{CONFIG}{agents}program: {{ itemWorkflow: program }}\n"));
        let (work, edges) = match work {
            Some(work) => (
                format!("  work: {work}\n"),
                "{ from: s, to: work }, { from: work, to: end }",
            ),
            None => (String::new(), "{ from: s, to: end }"),
        };
        let end = if outcome == "failure" { "failure" } else { "success" };
        workspace.write(
            "workflows/program.yaml",
            &format!(
                "id: program\nname: Program\nstart: s\nnodes:\n  s: {{ type: start }}\n{work}  \
                 end: {{ type: end, outcome: {end} }}\nedges: [{edges}]\n"
            ),
        );
        let daemon = Daemon::start(&workspace, &[]);
        let request = json!({ "title": "Requested task", "body": "Do the requested work" });
        let run_id = daemon.ok("requests.submit", request)["runId"].clone();
        if outcome == "cancelled" {
            eventually(|| {
                let turns = json!({ "runId": run_id, "types": ["agent.turn.started"] });
                let turns = daemon.ok("runs.events", turns)["events"].clone();
                (turns != json!([])).then_some(()).ok_or(turns)
            });
            daemon.ok(
                "runs.cancel",
                json!({ "runId": run_id, "reason": "operator cancelled" }),
            );
        }
        let run = daemon.run_once(&run_id, run_status);
        if outcome == "failure" {
            assert_eq!(run["run"]["outcome"], json!("failure"));
        }
        settled(&workspace, expected);
        let [request] = &stored_requests(&workspace)[..] else {
            unreachable!()
        };
        assert_eq!(
            (request.title.as_str(), request.body.as_str()),
            ("Requested task", "Do the requested work")
        );
        assert_eq!(request.program_run_id.as_deref(), run_id.as_str());
    }
}

/// Requests need a caller who signs in, and a daemon that drives runs.
#[test]
fn takes_requests_only_where_callers_sign_in_and_runs_are_driven() {
    const REQUESTS: [&str; 4] = [
        "requests.submit",
        "requests.reconcile",
        "requests.admission",
        "requests.admissions",
    ];
    for (read_only, unauthenticated) in [(false, false), (true, false), (false, true), (true, true)] {
        let workspace = workspace("alpha");
        let mut options = Vec::new();
        options.extend(read_only.then_some("--read-only"));
        options.extend(unauthenticated.then_some("--unauthenticated-loopback"));
        let daemon = Daemon::start(&workspace, &options);
        assert_eq!(daemon.token.is_none(), unauthenticated, "{options:?}");
        let hello = daemon.hello();
        let mounted = |method: &str| hello["methods"].as_array().unwrap().contains(&json!(method));
        let expected = !read_only && !unauthenticated;
        assert_eq!(REQUESTS.map(mounted), [expected; 4], "{options:?}");
        assert_eq!(mounted("runs.cancel"), !read_only, "{options:?}");
        let submitted = daemon.answer(
            daemon.token.as_deref(),
            "requests.submit",
            &json!({ "title": "one", "body": "" }),
        );
        if expected {
            assert_eq!(submitted["result"]["state"], json!("accepted"), "{submitted}");
        } else {
            assert_eq!(submitted["error"]["code"], json!("PROTOCOL_METHOD"), "{options:?}");
            assert_eq!(daemon.runs(), [Json::Null; 0]);
        }
    }
}
