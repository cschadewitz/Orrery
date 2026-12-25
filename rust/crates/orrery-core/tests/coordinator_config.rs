//! The `coordinator:` section of the configuration (#1881), its defaults, its bounds and the agent it names:
//! packages/core/test/coordinator-config-1881.test.ts.

use orrery_js::json::to_value;
use orrery_model::config::parse_orrery_config;
use orrery_model::{ORRERY_CONFIG_SCHEMA, OrreryConfig};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn config(coordinator: &Value) -> Value {
    json!({
        "agents": [{ "id": "coord", "command": "x" }],
        "remotes": [{ "id": "box", "destination": "me@box" }],
        "coordinator": coordinator,
    })
}

fn parsed(raw: &Value) -> OrreryConfig {
    parse_orrery_config(raw).unwrap()
}

/// Where each issue is, in order.
fn issues(coordinator: &Value) -> Vec<String> {
    match ORRERY_CONFIG_SCHEMA.safe_parse(&config(coordinator)) {
        Ok(_) => Vec::new(),
        Err(error) => error.issues.iter().map(orrery_schema::Issue::dotted).collect(),
    }
}

#[test]
fn fills_its_defaults_and_is_absent_unless_written() {
    let without = json!({ "agents": [{ "id": "coord", "command": "x" }] });
    assert_eq!(parsed(&without).coordinator, None);
    let coordinator = parsed(&config(&json!({ "agent": "coord" }))).coordinator.unwrap();
    assert_eq!(
        to_value(&coordinator),
        json!({
            "agent": "coord",
            "maxLiveSessions": 1,
            "idleCloseMinutes": 10,
            "summaryAfterChars": 24_000,
            "retentionDays": 30,
            "actionExpiryMinutes": 1440,
            "approvals": { "read": "allow", "message": "ask", "mutate": "ask", "run": "ask" },
            "linkedDaemons": [],
            "mandates": { "maxActions": 20, "maxHours": 24 },
        })
    );
}

#[test]
fn takes_linked_daemons_from_the_remotes_each_once() {
    let linked = |ids: &[&str]| json!({ "linkedDaemons": ids });
    let coordinator = parsed(&config(&linked(&["box"]))).coordinator.unwrap();
    assert_eq!(coordinator.linked_daemons, ["box"]);
    assert_eq!(issues(&linked(&["gone"])), ["coordinator.linkedDaemons.0"]);
    assert_eq!(issues(&linked(&["box", "box"])), ["coordinator.linkedDaemons.1"]);
    let refused = issues(&linked(&["Not An Id"]));
    assert!(
        refused.iter().any(|path| path == "coordinator.linkedDaemons.0"),
        "{refused:?}"
    );
}

#[test]
fn refuses_an_unknown_agent_an_unknown_key_and_an_approval_that_allows_a_change() {
    for (coordinator, path) in [
        (json!({ "agent": "missing" }), "coordinator.agent"),
        (json!({ "agnet": "coord" }), "coordinator"),
        (json!({ "approvals": { "run": "allow" } }), "coordinator.approvals.run"),
        (json!({ "maxLiveSessions": 0 }), "coordinator.maxLiveSessions"),
        // An action waits a day by default and at most a week (#1885).
        (
            json!({ "actionExpiryMinutes": 7 * 24 * 60 + 1 }),
            "coordinator.actionExpiryMinutes",
        ),
        (json!({ "actionExpiryMinutes": 0 }), "coordinator.actionExpiryMinutes"),
        // Mandates (#1894): 20 actions and a day by default; at most a week.
        (
            json!({ "mandates": { "maxActions": 201 } }),
            "coordinator.mandates.maxActions",
        ),
        (
            json!({ "mandates": { "maxHours": 7 * 24 + 1 } }),
            "coordinator.mandates.maxHours",
        ),
        (
            json!({ "mandates": { "maxHours": 0 } }),
            "coordinator.mandates.maxHours",
        ),
        (json!({ "mandates": { "standing": true } }), "coordinator.mandates"),
        // The turn limit of a one-off workflow (#2445): unset unless written, and never "no limit".
        (json!({ "oneOffMaxTurns": 0 }), "coordinator.oneOffMaxTurns"),
        (json!({ "oneOffMaxTurns": 1001 }), "coordinator.oneOffMaxTurns"),
    ] {
        assert_eq!(issues(&coordinator), [path], "{coordinator}");
    }
    // No actions turns them off.
    assert_eq!(
        issues(&json!({ "mandates": { "maxActions": 0, "maxHours": 1 } })),
        [""; 0]
    );
    assert_eq!(issues(&json!({ "oneOffMaxTurns": 50 })), [""; 0]);
}
