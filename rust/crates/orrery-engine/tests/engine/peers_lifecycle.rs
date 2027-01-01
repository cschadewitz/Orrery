//! packages/engine/test/peers-lifecycle.test.ts: the orchestrator's peer seam (#373). An agent step
//! whose node selects `collaboration` is one participant for the step visit, registered once its
//! session opened and let go when the step ends. Inert with the flag off. The seam alone is tested in
//! crates/orrery-peers/tests/peers/lifecycle.rs.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{Json, json, system_clock};
use orrery_core::features::only_features;
use orrery_core::peers::{PeerService as _, peer_run_scope_id};
use orrery_js::json::{from_value, to_value};
use orrery_model::{PeerAction, PeerCollaborationConfig, RunState};
use orrery_peers::{
    JournalPeerService, JournalPeerServiceOptions, PeerRecoveryReport, PeerRuntimeOptions, PeerStepSeam,
    PeerStepSeamOptions, PeerStepSeat, create_peer_runtime, default_peer_session_servers,
};
use orrery_run::orchestrator::{Orchestrator as _, PeerRunStatus};
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, end_turn, engine, session};
use crate::support::Engine;

pub const WORKFLOW: &str = r#"
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: local-a
    prompt: "Go."
    collaboration: { group: build-team, can: $can }
  done: { type: end }
edges: [{ from: work, to: done }]
"#;

pub const FLAG: &[&str] = &["peer-collaboration"];

pub fn config() -> Option<PeerCollaborationConfig> {
    Some(from_value(json!({ "groups": { "build-team": { "maxParticipants": 8 } } })).unwrap())
}

struct Team {
    engine: Engine,
    service: Rc<JournalPeerService>,
    /// The names of the local servers each session was opened with.
    served: Rc<RefCell<Vec<Vec<String>>>>,
    /// The seat of the step's servers during each turn.
    seen: Rc<RefCell<Vec<Option<PeerStepSeat>>>>,
}

impl Team {
    fn new() -> Self {
        Self::whose_node_may("[discover, send, receive]")
    }

    fn whose_node_may(can: &str) -> Self {
        let journal = InMemoryMailboxJournal::new(system_clock());
        let service = Rc::new(JournalPeerService::new(JournalPeerServiceOptions::new(Rc::new(
            journal,
        ))));
        type Seat = Rc<dyn Fn() -> Option<PeerStepSeat>>;
        let seat: Rc<RefCell<Option<Seat>>> = Rc::default();
        let mut options = PeerStepSeamOptions::new(service.clone());
        options.collaboration = Some(Rc::new(config));
        options.servers = Some({
            let seat = seat.clone();
            Rc::new(move |input| {
                seat.replace(Some(input.seat.clone()));
                default_peer_session_servers(input)
            })
        });

        let served: Rc<RefCell<Vec<Vec<String>>>> = Rc::default();
        let seen: Rc<RefCell<Vec<Option<PeerStepSeat>>>> = Rc::default();
        let sessions = Sessions::new({
            let (served, seen) = (served.clone(), seen.clone());
            move |options, n| {
                let names = options.local_mcp_servers.iter().flatten();
                let names = Vec::from_iter(names.map(|server| server.name().to_owned()));
                let mut session = session(options, n);
                session.served_local_mcp_servers = Some(names.clone());
                served.borrow_mut().push(names);
                let (seat, seen) = (seat.clone(), seen.clone());
                session.on_prompt = Some(Box::new(move |_, _| {
                    let now = seat.borrow().as_ref().and_then(|seat| seat());
                    seen.borrow_mut().push(now);
                    Box::pin(async { end_turn() })
                }));
                Ok(session)
            }
        });
        let agents = json!([{ "id": "local-a", "command": "unused" }]);
        let engine = engine(&WORKFLOW.replace("$can", can), agents, &sessions, |_| {});
        engine.orchestrator.peers.set(Some(Rc::new(PeerStepSeam::new(options))));
        Team {
            engine,
            service,
            served,
            seen,
        }
    }

    async fn run(&self) -> RunState {
        self.engine.start_and_run("team", json!({})).await
    }

    async fn participants(&self, run_id: &str) -> Vec<Json> {
        let participants = self.service.participants(&peer_run_scope_id(run_id)).await.unwrap();
        participants.iter().map(|each| to_value(&each.participant)).collect()
    }
}

#[test]
fn registers_the_steps_participant_at_its_session_serves_its_seat_and_closes_it_when_the_step_completes() {
    let _on = only_features(FLAG);
    local(async {
        let team = Team::new();
        let state = team.run().await;
        assert_completed(&state);
        assert_eq!(*team.served.borrow(), [["orrery-peers"]]);
        let seen = team.seen.take();
        let seat = seen[0].as_ref().unwrap();
        assert_eq!((&seat.binding.run_id, seat.binding.generation), (&state.run.id, 1));
        assert_eq!(seat.can, [PeerAction::Discover, PeerAction::Send, PeerAction::Receive]);
        assert_includes(
            &team.participants(&state.run.id).await[0],
            json!({
                "state": "closed",
                "closeReason": "step-completed",
                "deliveryMode": "tools",
                "groups": ["build-team"],
                "binding": { "kind": "step", "runId": state.run.id, "nodeId": "work" },
            }),
        );
    });
}

#[test]
fn runs_a_step_that_may_send_and_not_receive_to_its_end_nothing_is_claimed_for_its_prompts() {
    let _on = only_features(FLAG);
    local(async {
        let team = Team::whose_node_may("[send]");
        let state = team.run().await;
        assert_completed(&state);
        assert_eq!(team.seen.take()[0].as_ref().unwrap().can, [PeerAction::Send]);
        assert_includes(
            &team.participants(&state.run.id).await[0],
            json!({ "deliveryMode": "none", "closeReason": "step-completed" }),
        );
    });
}

#[test]
fn does_nothing_with_the_flag_off() {
    let _off = only_features(&[]);
    local(async {
        let team = Team::new();
        let state = team.run().await;
        assert_eq!(*team.served.borrow(), [Vec::<String>::new()]);
        assert_eq!(team.participants(&state.run.id).await, Vec::<Json>::new());
    });
}

#[test]
fn the_runtime_gives_the_orchestrator_its_seam_once_recovered_and_takes_it_back_at_stop() {
    let _on = only_features(FLAG);
    local(async {
        let orchestrator = Engine::new([]).orchestrator;
        let mut options = PeerRuntimeOptions::new(orchestrator.clone(), Rc::new(config));
        options.allow_memory = true;
        let runtime = create_peer_runtime(options).unwrap().unwrap();
        assert!(orchestrator.peers.get().is_none());
        let nothing = PeerRecoveryReport {
            scopes: 0,
            swept: 0,
            closed: 0,
        };
        assert_eq!(runtime.start().await.unwrap(), nothing);
        assert!(Rc::ptr_eq(&orchestrator.peers.get().unwrap(), &runtime.seam));
        let status = orchestrator.peer_run_status("run_NOPE").await.unwrap();
        assert_eq!(status, PeerRunStatus::Missing);
        orchestrator.peer_write_fence("run_NOPE").unwrap();
        runtime.stop().await;
        assert!(orchestrator.peers.get().is_none());
    });
}
