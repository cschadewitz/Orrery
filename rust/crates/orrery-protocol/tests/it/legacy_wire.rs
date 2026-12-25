//! What was renamed with the product: a field on the wire, and the names of a first-run workspace.
//!
//! That the current name wins and one of the two is required is in the recorded answers of
//! `protocol/wire.hello-result`.

use std::fs;

use orrery_protocol::first_run_fence::{FirstRunLayout, first_run_layout, holds_first_run_ownership};
use orrery_protocol::legacy_wire::{LEGACY_VERSION_FIELD, VERSION_FIELD};
use orrery_protocol::{HELLO_RESULT_SCHEMA, OPERATOR_DISCOVERY_SCHEMA, PROTOCOL_VERSION};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn hello() -> Value {
    json!({ "protocol": PROTOCOL_VERSION, "capabilities": ["runs.read"] })
}

fn discovery() -> Value {
    json!({
        "target": {
            "workspaceId": "6f1c1f8e-3a52-4b8e-9d1c-0a8e1b2c3d4e",
            "instanceId": "0b7a3e8f-1c2d-4e5f-8a9b-0c1d2e3f4a5b",
        },
        "protocol": { "major": 2, "minor": 76 },
        "principalId": "p",
        "authentication": "credential",
        "scope": { "runs": "all", "workflows": "*", "permissions": [] },
        "operations": [],
        "collections": [],
        "asOf": "2026-11-25T00:00:00.000Z",
    })
}

#[test]
fn reads_a_daemon_from_before_the_rename_which_sends_only_the_old_name() {
    for (schema, mut sent) in [
        (&HELLO_RESULT_SCHEMA, hello()),
        (&OPERATOR_DISCOVERY_SCHEMA, discovery()),
    ] {
        sent[LEGACY_VERSION_FIELD] = json!("0.8.3");
        assert_eq!(schema.safe_parse(&sent).unwrap()[VERSION_FIELD], "0.8.3");
    }
}

#[test]
fn keeps_both_names_in_what_a_daemon_sends_so_a_client_from_before_the_rename_finds_its_own() {
    let mut sent = hello();
    sent[LEGACY_VERSION_FIELD] = json!("0.9.0");
    sent[VERSION_FIELD] = json!("0.9.0");
    let read = HELLO_RESULT_SCHEMA.safe_parse(&sent).unwrap();
    assert_eq!(read[VERSION_FIELD], "0.9.0");
    assert_eq!(read[LEGACY_VERSION_FIELD], "0.9.0");
}

fn root(workspace: &TempWorkspace) -> &str {
    workspace.path().to_str().unwrap()
}

fn at(workspace: &TempWorkspace, name: &str) -> String {
    workspace.join(name).to_str().unwrap().to_owned()
}

/// Every name from before the rename.
fn legacy_layout(workspace: &TempWorkspace) -> FirstRunLayout {
    FirstRunLayout {
        journal: at(workspace, ".orca-first-run-ownership"), // rename-keep: the old journal is the fixture
        anchor: at(workspace, ".orca-first-run-ownership.json"), // rename-keep: the old anchor is the fixture
        store: at(workspace, ".orca"),                       // rename-keep: the old store is the fixture
        config: at(workspace, "orca.config.yaml"),           // rename-keep: the old config is the fixture
    }
}

#[test]
fn a_workspace_set_up_before_the_rename_is_recognised_and_read_under_its_old_names() {
    let legacy = TempWorkspace::new();
    fs::create_dir(legacy.join(".orca-first-run-ownership")).unwrap(); // rename-keep: the old journal is the fixture
    assert!(holds_first_run_ownership(root(&legacy)).unwrap());
    assert_eq!(first_run_layout(root(&legacy)).unwrap(), legacy_layout(&legacy));

    let current = TempWorkspace::new();
    assert!(!holds_first_run_ownership(root(&current)).unwrap());
    fs::create_dir(current.join(".orrery-first-run-ownership")).unwrap();
    assert!(holds_first_run_ownership(root(&current)).unwrap());
    let layout = first_run_layout(root(&current)).unwrap();
    assert_eq!(layout.store, at(&current, ".orrery"));
    assert_eq!(layout.config, at(&current, "orrery.config.yaml"));
}

/// It has no ownership yet, so its config alone decides which names it opens under.
#[test]
fn a_workspace_set_up_before_the_rename_and_never_started_opens_under_the_names_of_its_config() {
    let unstarted = TempWorkspace::new();
    unstarted.write("orca.config.yaml", "version: 1\n"); // rename-keep: the old config is the fixture
    assert_eq!(first_run_layout(root(&unstarted)).unwrap(), legacy_layout(&unstarted));
    // Once the current config is there too, or only it, the current names win.
    unstarted.write("orrery.config.yaml", "version: 1\n");
    let layout = first_run_layout(root(&unstarted)).unwrap();
    assert_eq!(layout.config, at(&unstarted, "orrery.config.yaml"));
    assert_eq!(layout.store, at(&unstarted, ".orrery"));

    let fresh = TempWorkspace::new();
    let layout = first_run_layout(root(&fresh)).unwrap();
    assert_eq!(layout.config, at(&fresh, "orrery.config.yaml"));
}
