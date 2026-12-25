//! packages/core/test/peers-collaboration.test.ts, "resolveNodeCollaboration". What the schemas
//! refuse is checked with the generated schemas, and `validateWorkflow` with the validator.

use orrery_base::{Json, json};
use orrery_core::peers::*;
use orrery_model::*;
use pretty_assertions::assert_eq;

/// `PeerCollaborationConfigSchema.parse`: a group's bound is 8 unless it says otherwise.
fn config(mut config: Json) -> PeerCollaborationConfig {
    if let Some(groups) = config["groups"].as_object_mut() {
        for group in groups.values_mut() {
            let group = group.as_object_mut().unwrap();
            group.entry("maxParticipants").or_insert(json!(8));
        }
    }
    serde_json::from_value(config).unwrap()
}
fn team() -> PeerCollaborationConfig {
    config(json!({
        "groups": { "build-team": { "maxParticipants": 4 }, "reviewers": {} },
        "limits": { "ttlMs": 600_000, "inboxTurns": 2 },
    }))
}
fn node(node: Json) -> NodeCollaboration {
    serde_json::from_value(node).unwrap()
}
fn errors(config: Option<&PeerCollaborationConfig>, input: Json) -> Vec<CollaborationIssue> {
    resolve_node_collaboration(config, &node(input)).unwrap_err()
}
fn paths(errors: &[CollaborationIssue]) -> Vec<&str> {
    errors.iter().map(|error| error.path.as_str()).collect()
}

#[test]
fn settles_a_node_against_the_ceiling() {
    let result = resolve_node_collaboration(
        Some(&team()),
        &node(json!({
            "group": ["build-team", "reviewers"],
            "can": ["discover", "send", "receive"],
            "limits": { "ttlMs": 60_000, "mailboxDepth": 500 },
        })),
    )
    .unwrap();
    assert_eq!(result.groups, ["build-team", "reviewers"]);
    assert_eq!((result.inbox_turns, result.steer), (1, false));
    let bounds: Vec<_> = result.max_participants.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    assert_eq!(bounds, [("build-team", 4), ("reviewers", 8)]);
    assert_eq!(result.limits.ttl_ms, 60_000);
    // A node cannot raise a limit past the workspace's (here the default).
    assert_eq!(result.limits.mailbox_depth, PEER_LIMIT_DEFAULTS.mailbox_depth);
}

#[test]
fn names_the_field_of_every_problem() {
    let errors = errors(
        Some(&team()),
        json!({
            "group": ["build-team", "ghosts", "build-team"], "can": ["send", "send"], "inboxTurns": 3, "steer": true,
        }),
    );
    assert_eq!(
        paths(&errors),
        [".group.1", ".group.2", ".can.1", ".inboxTurns", ".inboxTurns", ".steer"]
    );
    for (i, text) in [
        (0, "group 'ghosts' is not one the configuration names"),
        (3, "above the workspace's collaboration.limits.inboxTurns (2)"),
        (4, "inbox turns read messages"),
        (5, "must also be able to receive"),
    ] {
        assert!(errors[i].message.contains(text), "{}", errors[i].message);
    }
}

#[test]
fn knows_no_group_when_the_configuration_has_no_collaboration_section() {
    let errors = errors(None, json!({ "group": "build-team", "can": ["receive"] }));
    assert_eq!(paths(&errors), [".group"]);
    assert!(errors[0].message.contains("needs a collaboration.groups entry"));
}

#[test]
fn refuses_steering_the_workspace_turned_off_and_gives_a_node_that_cannot_receive_no_inbox_turns() {
    let off = config(json!({ "groups": { "a": {} }, "limits": { "steersPerStep": 0 } }));
    let steer = json!({ "group": "a", "can": ["receive"], "steer": true });
    assert_eq!(paths(&errors(Some(&off), steer)), [".steer"]);
    let sends = resolve_node_collaboration(Some(&off), &node(json!({ "group": "a", "can": ["send"] })));
    assert_eq!(sends.unwrap().inbox_turns, 0);
}

#[test]
fn refuses_inbox_turns_on_a_node_that_cannot_receive_instead_of_dropping_them() {
    let open = config(json!({ "groups": { "a": {} } }));
    let sends = |turns: i64| json!({ "group": "a", "can": ["send"], "inboxTurns": turns });
    let refused = errors(Some(&open), sends(1));
    assert_eq!(paths(&refused), [".inboxTurns"]);
    assert!(refused[0].message.contains("must also be able to receive"));
    assert!(resolve_node_collaboration(Some(&open), &node(sends(0))).is_ok());
}

#[test]
fn names_the_nodes_own_limits_when_it_is_what_lowered_a_limit() {
    let open = config(json!({ "groups": { "a": {} } }));
    let turns = errors(
        Some(&open),
        json!({ "group": "a", "can": ["receive"], "inboxTurns": 1, "limits": { "inboxTurns": 0 } }),
    );
    assert!(turns[0].message.contains("the workspace's and this node's .limits"));
    let steer = errors(
        Some(&open),
        json!({ "group": "a", "can": ["receive"], "steer": true, "limits": { "steersPerStep": 0 } }),
    );
    let text = "this node's .limits) collaboration.limits.steersPerStep: 0";
    assert!(steer[0].message.contains(text), "{}", steer[0].message);
}
