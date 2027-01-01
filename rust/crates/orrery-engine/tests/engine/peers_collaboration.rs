//! What a run's launch record says of its nodes' collaboration (#373): the digest and each node's
//! selection. From packages/engine/test/peers-collaboration.test.ts, where only the provenance itself is
//! built. That, and the refusal at load, are in orrery-admission's `configuration_generation.rs`; the
//! resolver's own cases are in orrery-peers' `collaboration.rs`.

use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_base::json;
use orrery_core::config::parse_orrery_config;
use orrery_core::features::only_features;
use orrery_js::json::to_value;
use orrery_peers::workflow_collaboration;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::generations::boot;
use crate::peers_integration::FLAG;
use crate::support::{Engine, workflow};

const TEAM: &str = r#"
id: team
name: Team
version: '1'
start: start
nodes:
  start: {type: start}
  api: {type: agent, agent: {role: builder}, prompt: api, collaboration: {group: build-team, can: [discover, send, receive]}}
  fan:
    type: parallel
    branches:
      ui:
        graph:
          start: start
          nodes:
            start: {type: start}
            web: {type: agent, agent: {role: builder}, prompt: web, collaboration: {group: [build-team, reviewers], can: [receive], inboxTurns: 0}}
            done: {type: end}
          edges: [{from: start, to: web}, {from: web, to: done}]
  done: {type: end}
edges:
  - {from: start, to: api}
  - {from: api, to: fan}
  - {from: fan, to: done}
"#;

#[test]
fn records_the_digest_and_each_nodes_selection_in_the_provenance_of_the_run() {
    let _on = only_features(FLAG);
    local(async {
        let team = workflow(TEAM);
        let config = json!({
            "agents": [{ "id": "a", "command": "test", "roles": ["builder"] }],
            "roles": { "builder": "a" },
            "collaboration": {
                "groups": { "build-team": { "maxParticipants": 5 }, "reviewers": {} },
                "limits": { "mailboxDepth": 32 },
            },
        });
        let engine = Engine::new([team.clone()]);
        let generations = boot(&engine, std::slice::from_ref(&team), &config, "one").await;
        let launch = generations.capture_launch(LaunchSelection::workflow("team")).await;
        let run_id = launch.unwrap().start_run(StartRunOptions::default()).await.unwrap();
        let state = engine.orchestrator.get_state(&run_id).await.unwrap();
        let settled = parse_orrery_config(&config).unwrap().collaboration;
        let digest = workflow_collaboration(&team, settled.as_ref()).unwrap().unwrap().digest;
        let recorded = state.run.provenance.unwrap().collaboration;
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
        assert_eq!(to_value(&recorded), expected);
    });
}
