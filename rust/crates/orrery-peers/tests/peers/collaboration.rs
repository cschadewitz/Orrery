//! packages/engine/test/peers-collaboration.test.ts: nested selections, the digest that joins the
//! launch provenance, refusals and the flag. The cases that go through the configuration
//! generations are orrery-admission's.

use orrery_core::features::only_features;
use orrery_core::workflow::CollaborationCheck;
use orrery_model::{PeerCollaborationConfig, WorkflowGraph};
use orrery_peers::{
    check_node_collaboration, collaboration_provenance, collaboration_selections, workflow_collaboration,
};
use orrery_schema::Parse;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

/// The workflow with this selection on its `api` node.
fn team(api: &Value) -> WorkflowGraph {
    let graph = json!({
        "start": "start",
        "nodes": {
            "start": { "type": "start" },
            "api": { "type": "agent", "agent": { "role": "builder" }, "prompt": "api", "collaboration": api },
            "fan": { "type": "parallel", "branches": { "ui": { "graph": {
                "start": "start",
                "nodes": {
                    "start": { "type": "start" },
                    "web": {
                        "type": "agent", "agent": { "role": "builder" }, "prompt": "web",
                        "collaboration": { "group": ["build-team", "reviewers"], "can": ["receive"], "inboxTurns": 0 },
                    },
                    "done": { "type": "end" },
                },
                "edges": [{ "from": "start", "to": "web" }, { "from": "web", "to": "done" }],
            } } } },
            "done": { "type": "end" },
        },
        "edges": [
            { "from": "start", "to": "api" }, { "from": "api", "to": "fan" }, { "from": "fan", "to": "done" },
        ],
    });
    WorkflowGraph::parse(&graph).unwrap()
}

fn builders() -> WorkflowGraph {
    team(&json!({ "group": "build-team", "can": ["discover", "send", "receive"] }))
}

fn config(reviewers: Value, mailbox_depth: i64) -> PeerCollaborationConfig {
    let config = json!({
        "groups": { "build-team": { "maxParticipants": 5 }, "reviewers": reviewers },
        "limits": { "mailboxDepth": mailbox_depth },
    });
    PeerCollaborationConfig::parse(&config).unwrap()
}

#[test]
fn finds_collaborating_nodes_in_nested_inline_graphs_under_their_qualified_ids() {
    let graph = builders();
    let found = collaboration_selections(&graph);
    let found: Vec<_> = found
        .iter()
        .map(|s| (s.node_id, s.qualified_id.as_str(), s.path.as_str()))
        .collect();
    let web = "workflow.nodes.fan.branches.ui.nodes.web.collaboration";
    assert_eq!(
        found,
        [
            ("api", "api", "workflow.nodes.api.collaboration"),
            ("web", "fan::ui::web", web)
        ]
    );
}

#[test]
fn settles_every_node_and_digests_the_whole_resolution_limits_and_group_bounds_included() {
    let _on = only_features(&["peer-collaboration"]);
    let resolved = |config| workflow_collaboration(&builders(), Some(&config)).unwrap().unwrap();
    let first = resolved(config(json!({}), 32));
    // The digest TypeScript's `workflowCollaboration` gives for the same workflow and configuration.
    let digest = "sha256:e2054a71e6f24e7f18e2f2700190312a261c48eb90b718ba044693f62aba2324";
    let provenance = serde_json::to_value(collaboration_provenance(&first)).unwrap();
    let expected = json!({ "digest": digest, "nodes": [
        {
            "nodeId": "api", "groups": ["build-team"], "can": ["discover", "send", "receive"], "inboxTurns": 1,
            "steer": false,
        },
        {
            "nodeId": "fan::ui::web", "groups": ["build-team", "reviewers"], "can": ["receive"], "inboxTurns": 0,
            "steer": false,
        },
    ] });
    assert_eq!(provenance, expected);
    assert_eq!(resolved(config(json!({}), 32)), first);
    for other in [config(json!({}), 16), config(json!({ "maxParticipants": 2 }), 32)] {
        assert_ne!(resolved(other).digest, first.digest);
    }
}

#[test]
fn is_nothing_for_a_workflow_without_collaboration_and_refuses_one_with_it_while_the_flag_is_off() {
    let plain = json!({
        "start": "s",
        "nodes": { "s": { "type": "start" }, "e": { "type": "end" } },
        "edges": [{ "from": "s", "to": "e" }],
    });
    let _off = only_features(&[]);
    assert_eq!(
        workflow_collaboration(&WorkflowGraph::parse(&plain).unwrap(), None).unwrap(),
        None
    );
    let error = workflow_collaboration(&builders(), Some(&config(json!({}), 32))).unwrap_err();
    assert_eq!(error.code().as_str(), "PEER_UNAVAILABLE");
    assert!(
        error
            .message()
            .starts_with("peer collaboration is off here: it needs the experimental")
    );
    assert_eq!(error.detail("nodeIds"), Some(&json!(["api", "fan::ui::web"])));
}

#[test]
fn refuses_an_unresolved_node_with_config_invalid_naming_each_field() {
    let _on = only_features(&["peer-collaboration"]);
    let ghosts = json!({ "group": "ghosts", "can": ["discover", "send", "receive"], "inboxTurns": 3 });
    let (graph, config) = (team(&ghosts), config(json!({}), 32));
    let error = workflow_collaboration(&graph, Some(&config)).unwrap_err();
    assert_eq!(error.code().as_str(), "CONFIG_INVALID");
    let paths = [
        "workflow.nodes.api.collaboration.group",
        "workflow.nodes.api.collaboration.inboxTurns",
    ];
    let named = |issue: &Value| issue["path"].as_str().unwrap().to_owned();
    let errors = error.detail("errors").unwrap().as_array().unwrap();
    assert_eq!(errors.iter().map(named).collect::<Vec<_>>(), paths);
    let selection = &collaboration_selections(&graph)[0];
    let check = CollaborationCheck {
        node_id: selection.node_id,
        collaboration: selection.collaboration,
        path: &selection.path,
    };
    let issues = check_node_collaboration(Some(&config), &check);
    assert_eq!(
        issues
            .errors
            .iter()
            .map(|issue| issue.path.as_str())
            .collect::<Vec<_>>(),
        paths
    );
}
