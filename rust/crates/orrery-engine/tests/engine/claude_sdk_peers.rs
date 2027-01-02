//! A step in a collaboration group on the Claude Agent SDK route, whose peer tools are in Orrery's own
//! process: a real session of that route, over a stand-in for the `claude` program. From
//! packages/engine/test/peers-lifecycle.test.ts.

use std::rc::Rc;

use orrery_base::{Json, json, system_clock};
use orrery_core::features::only_features;
use orrery_core::peers::{PeerService as _, peer_run_scope_id};
use orrery_js::json::{stringify, to_value};
use orrery_model::{RunState, RunStatus};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, PeerStepSeam, PeerStepSeamOptions};
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::claude_sdk::ClaudeSdk;
use crate::peers_lifecycle::{FLAG, WORKFLOW, config};
use crate::sessions::{agents, assert_completed};
use crate::support::{Engine, workflow};

/// A run whose one step may send and not receive: its end, its participants and what `claude` saw.
async fn send_only(offered: bool) -> (RunState, Vec<Json>, String) {
    let journal = Rc::new(InMemoryMailboxJournal::new(system_clock()));
    let service = Rc::new(JournalPeerService::new(JournalPeerServiceOptions::new(journal)));
    let claude = ClaudeSdk::with_peers(offered);
    let engine = Engine::with([workflow(&WORKFLOW.replace("$can", "[send]"))], |options| {
        options.agents = agents(json!([{ "id": "local-a", "command": "unused" }]));
        options.session_factory = claude.clone();
        options.workspace_provider = Some(claude.workspace());
    });
    let mut options = PeerStepSeamOptions::new(service.clone());
    options.collaboration = Some(Rc::new(config));
    engine.orchestrator.peers.set(Some(Rc::new(PeerStepSeam::new(options))));
    let state = engine.start_and_run("team", json!({})).await;
    let participants = service.participants(&peer_run_scope_id(&state.run.id)).await.unwrap();
    let participants = participants.iter().map(|each| to_value(&each.participant));
    (state, participants.collect(), claude.log())
}

#[test]
fn runs_a_step_that_may_send_and_not_receive_offered_peer_send_and_no_inbox_tool() {
    let _on = only_features(FLAG);
    local(async {
        let (state, participants, log) = send_only(true).await;
        assert_completed(&state);
        assert_includes(
            &participants[0],
            json!({ "deliveryMode": "none", "closeReason": "step-completed" }),
        );
        assert!(log.contains(r#""name":"peer_send""#), "{log}");
        assert!(!log.contains(r#""name":"inbox_read""#), "{log}");
    });
}

#[test]
fn refuses_it_before_any_prompt_when_that_session_got_no_peer_tools() {
    let _on = only_features(FLAG);
    local(async {
        let (state, participants, log) = send_only(false).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let error = stringify(&to_value(&state.run.error));
        assert!(
            error.contains("work") && error.contains("cannot carry Orrery's peer tools"),
            "{error}"
        );
        assert_eq!(participants, Vec::<Json>::new());
        assert!(!log.is_empty() && !log.contains(r#""type":"user""#), "{log}");
    });
}
