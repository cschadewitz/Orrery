//! One admission over HTTP, the socket and the methods from before there were keys: from
//! admission-retry-wiring.test.ts. The app's own list of what it admitted, which that suite goes on to,
//! is TypeScript.

use orrery_auth::principal::PresetName;
use orrery_base::{Json, json};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::program::{Daemon, auth, issue_preset, revoke, stored_requests};

const CONFIG: &str = "storeDir: .orrery\nworkflows: ['workflows/*.yaml']\ntemplates: []\n\
                      program: { itemWorkflow: program }\n";
const PROGRAM: &str = "id: program\nname: Program\nversion: '1'\nstart: s\n\
                       nodes: {s: {type: start}, e: {type: end}}\nedges: [{from: s, to: e}]\n";

fn with(params: &Json, name: &str, value: Json) -> Json {
    let mut params = params.clone();
    params[name] = value;
    params
}

#[test]
fn http_the_socket_and_a_plain_start_share_one_admission_its_owner_and_the_current_rights() {
    let workspace = TempWorkspace::with_config(CONFIG);
    workspace.write("workflows/program.yaml", PROGRAM);
    let daemon = Daemon::start(&workspace, &[]);
    let alice = issue_preset(&workspace, "alice", PresetName::Owner);
    let viewer = issue_preset(&workspace, "viewer", PresetName::Viewer);
    let (owner, viewer) = (Some(alice.token.as_str()), Some(viewer.token.as_str()));
    let ok = |method: &str, params: &Json| daemon.ok_as(owner, method, params.clone());
    let refused = |method: &str, params: &Json| daemon.refused_as(owner, method, params.clone());

    // Who may not admit is not told what is wrong with the command.
    let invalid = daemon.refused_as(viewer, "runs.admit", json!({ "invalid": true }));
    assert_eq!(invalid, json!("AUTH_FORBIDDEN"));
    let mut socket = daemon.socket(&alice.token);
    let command = json!({ "workflowId": "program", "idempotencyKey": "direct-intent" });
    let workspace_id = daemon.hello()["identity"]["workspaceId"].clone();
    let scope = |principal: &str| json!({ "principalId": principal, "workspaceId": workspace_id });
    let elsewhere = with(&command, "expectedScope", scope("bob"));
    assert_eq!(refused("runs.admit", &elsewhere), json!("AUTH_FORBIDDEN"));
    assert_eq!(daemon.runs(), [Json::Null; 0]);

    let first = ok("runs.admit", &with(&command, "expectedScope", scope("alice")));
    assert_eq!(first["state"], json!("accepted"), "{first}");
    let run_id = &first["runId"];
    let owned = auth(&workspace).ownership.owner(run_id.as_str().unwrap()).unwrap();
    assert_eq!(owned.as_deref(), Some("alice"));
    daemon.run_once(run_id, "succeeded");
    assert_eq!(socket.call(2, "runs.admit", &command)["result"], first);
    let receipt = json!({ "operationId": first["operationId"] });
    let read = ok("admissions.get", &receipt);
    assert_eq!((&read["state"], &read["result"]["runId"]), (&json!("resolved"), run_id));
    assert_eq!(ok("runs.start", &command)["runId"], *run_id);
    let started = json!({ "runId": run_id, "types": ["run.started"] });
    assert_eq!(ok("runs.events", &started)["events"].as_array().unwrap().len(), 1);
    assert_eq!(daemon.runs(), std::slice::from_ref(run_id));
    assert_eq!(stored_requests(&workspace), []);

    let request = json!({ "title": "request", "body": "body", "idempotencyKey": "request-intent" });
    let one = ok("requests.submit", &request);
    assert_eq!(one["state"], json!("accepted"), "{one}");
    daemon.run_once(&one["runId"], "succeeded");
    assert_eq!(ok("requests.submit", &request), one);
    assert_eq!(stored_requests(&workspace).len(), 1);
    let changed = with(&command, "vars", json!({ "changed": true }));
    assert_eq!(refused("runs.admit", &changed), json!("RETRY_CONFLICT"));

    let may = |token| {
        let found = daemon.ok_as(token, "operator.discover", json!({}));
        let operations = found["operations"].as_array().unwrap().clone();
        ["runs.admit", "operator.admitRun"].map(|name| operations.contains(&json!(name)))
    };
    assert_eq!(may(owner), [true, true]);
    assert_eq!(may(viewer), [false, false]);

    revoke(&workspace, &alice.credential.id);
    assert_eq!(refused("admissions.get", &receipt), json!("AUTH_INVALID"));
    assert_eq!(daemon.runs().len(), 2);
}
