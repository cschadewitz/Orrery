//! What the operator's reads take and let out (packages/protocol/test/mcp-operator-schemas.test.ts), and the
//! protocol a release says it speaks (operator-integration-compatibility.test.ts).

use orrery_protocol::generated::*;
use orrery_protocol::{PROTOCOL_WINDOW, describe_protocol_refusal, format_protocol_version, is_compatible};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn target() -> Value {
    json!({
        "workspaceId": "40000000-0000-4000-8000-000000000001",
        "instanceId": "40000000-0000-4000-8000-000000000002",
    })
}

#[test]
fn bounds_a_page_and_takes_no_actor_or_collection_of_another_kind() {
    let page = |limit: Value| json!({ "target": target(), "collection": "runs", "limit": limit });
    let read = OPERATOR_PAGE_PARAMS_SCHEMA.safe_parse(&json!({ "target": target(), "collection": "runs" }));
    assert_eq!(read.unwrap()["limit"], json!(50));
    assert!(OPERATOR_PAGE_PARAMS_SCHEMA.accepts(&page(json!(100))));
    for limit in [json!(0), json!(101), json!(-1), json!(1.5)] {
        assert!(!OPERATOR_PAGE_PARAMS_SCHEMA.accepts(&page(limit.clone())), "{limit}");
    }
    let config = json!({ "target": target(), "collection": "config.get" });
    assert!(!OPERATOR_PAGE_PARAMS_SCHEMA.accepts(&config));
    let acting = json!({ "target": target(), "purpose": "workflow", "actor": "owner" });
    assert!(!OPERATOR_PREFLIGHT_PARAMS_SCHEMA.accepts(&acting));
}

#[test]
fn lets_out_a_rows_known_fields_alone() {
    let row = json!({
        "id": "event",
        "kind": "event",
        "payload": { "secret": "x" },
        "path": "/secret",
        "config": {},
    });
    let expected = json!({ "id": "event", "kind": "event" });
    assert_eq!(OPERATOR_ROW_SCHEMA.safe_parse(&row).unwrap(), expected);
}

#[test]
fn takes_a_requests_choices_and_no_command_to_run() {
    let read = OPERATOR_PREFLIGHT_PARAMS_SCHEMA.safe_parse(&json!({
        "target": target(),
        "purpose": "request",
        "request": { "title": "Build", "body": "Draft" },
        "expectedWorkflowRevision": "revision",
        "expectedConfigGeneration": "generation",
        "overrides": {
            "roles": { "builder": "agent" },
            "model": { "agent": "model" },
            "itemWorkflow": "item",
            "templatePack": "pack",
        },
    }));
    let read = read.unwrap();
    assert_eq!(read["vars"], json!({}));
    assert_eq!(read["overrides"]["templatePack"], json!("pack"));
    let running = json!({ "target": target(), "purpose": "request", "overrides": { "command": "execute" } });
    assert!(!OPERATOR_PREFLIGHT_PARAMS_SCHEMA.accepts(&running));
}

#[test]
fn a_launch_selection_names_no_host_partial_or_configuration() {
    let read = OPERATOR_LAUNCH_SELECTION_SCHEMA.safe_parse(&json!({
        "nodeId": "build",
        "agent": { "value": "agent", "source": "config.roles", "command": "PRIVATE" },
        "host": { "value": "PRIVATE", "source": "agent.hostId" },
        "template": {
            "value": "base",
            "source": "workflow.template",
            "revision": "digest",
            "partials": [{ "body": "PRIVATE" }],
        },
        "config": { "token": "PRIVATE" },
    }));
    let expected = json!({
        "nodeId": "build",
        "agent": { "value": "agent", "source": "config.roles" },
        "template": { "value": "base", "source": "workflow.template", "revision": "digest" },
    });
    assert_eq!(read.unwrap(), expected);
}

#[test]
fn speaks_the_protocol_the_release_says() {
    let release = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../release-compatibility.json"
    ));
    let release = orrery_js::json::parse(release).unwrap();
    assert_eq!(release["protocol"], serde_json::to_value(PROTOCOL_VERSION).unwrap());
    assert_eq!(release["storeEpoch"], json!("operator-journals-v4"));
    assert_eq!(
        release["capabilities"],
        json!([
            "runs.read",
            "runs.control",
            "runs.subscribe",
            "plan.read",
            "plan.write",
            "workflows.validateInputs",
            "inputs.live",
        ])
    );
}

#[test]
fn protocol_1_10_is_compatible_in_neither_direction() {
    let read = HELLO_RESULT_SCHEMA.safe_parse(&json!({
        "protocol": { "major": 1, "minor": 10 },
        "orreryVersion": "old-test",
        "capabilities": ["runs.read"],
        "methods": ["hello", "runs.list"],
    }));
    let old: ProtocolVersion = serde_json::from_value(read.unwrap()["protocol"].clone()).unwrap();
    assert!(!is_compatible(&old, &PROTOCOL_VERSION));
    assert!(!is_compatible(&PROTOCOL_VERSION, &old));
    assert_eq!(
        describe_protocol_refusal(&[old], &PROTOCOL_WINDOW),
        format!(
            "client speaks protocol 1.10, daemon speaks {}",
            format_protocol_version(&PROTOCOL_VERSION)
        )
    );
}
