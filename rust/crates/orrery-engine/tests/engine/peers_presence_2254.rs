//! Live presence (#2254) where it depends on the orchestrator: who holds a run's lease, and the session
//! its step holds while the run is driven. From packages/engine/test/peers-presence-2254.test.ts; the
//! cases about a step's session alone, `live_peer_presence` and presence-only changes are in orrery-peers'
//! `presence.rs`.

use std::rc::Rc;

use orrery_base::{AbortController, Promise, Resolver, Result, json};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::TurnResult;
use orrery_core::features::only_features;
use orrery_core::peers::{
    PeerCaller, PeerService as _, PeerWaitOptions, PeerWaitOutcome, peer_run_scope_id, resolve_node_collaboration,
};
use orrery_js::json::from_value;
use orrery_model::{PeerPresence, RunState};
use orrery_peers::{PeerRuntime, PeerRuntimeOptions, PeerStepInput, PeerStepParticipant, create_peer_runtime};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, PeerRunHolder, run_lease_resource};
use orrery_store::LeaseRequest;
use orrery_testkit::{FakeSession, local, settle};
use pretty_assertions::assert_eq;

use crate::peers_integration::{FLAG, config, offered};
use crate::sessions::{Sessions, agents, assert_completed, session};
use crate::support::{Engine, workflow};

const WORKFLOW: &str = r#"
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: local-a
    prompt: "Go."
    collaboration: { group: build-team, can: [discover, send, receive], inboxTurns: 0 }
  done: { type: end }
edges: [{ from: work, to: done }]
"#;

struct Fixture {
    engine: Engine,
    runtime: PeerRuntime,
    /// Settled once the step's turn runs.
    in_turn: Promise<()>,
    end_turn: Resolver<()>,
}

impl Fixture {
    /// Made with the flag on.
    fn new() -> Self {
        let (in_turn, begun) = Promise::with_resolver();
        let (ended, end_turn) = Promise::with_resolver();
        let sessions = Sessions::new(move |options, n| {
            let (begun, ended) = (begun.clone(), ended.clone());
            let mut session = session(options, n);
            session.served_local_mcp_servers = Some(offered(options));
            session.on_prompt = Some(Box::new(move |_, _| {
                begun.resolve(());
                let ended = ended.clone();
                Box::pin(async move {
                    ended.await;
                    Ok(TurnResult::new(StopReason::EndTurn, 1))
                })
            }));
            Ok(session)
        });
        let engine = Engine::with([workflow(WORKFLOW)], |options| {
            options.agents = agents(json!([{ "id": "local-a", "command": "unused" }]));
            options.session_factory = sessions;
        });
        let mut options = PeerRuntimeOptions::new(engine.orchestrator.clone(), Rc::new(config));
        options.allow_memory = true;
        options.clock = Some(Rc::new(engine.clock.clone()));
        Fixture {
            engine,
            runtime: create_peer_runtime(options).unwrap().unwrap(),
            in_turn,
            end_turn,
        }
    }

    /// `orchestrator.run(runId)`, not waited for.
    fn driving(&self, run_id: &str) -> Promise<Result<RunState>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::spawn(async move { orchestrator.run(&run_id).await })
    }

    async fn presence(&self, scope_id: &str, participant_id: &str) -> PeerPresence {
        let all = self.runtime.service.participants(scope_id).await.unwrap();
        let mine = all.iter().find(|one| one.participant.participant_id == participant_id);
        mine.unwrap().presence
    }

    async fn presence_of(&self, step: &PeerStepParticipant) -> PeerPresence {
        self.presence(&step.scope_id, &step.participant_id).await
    }

    async fn holder(&self, run_id: &str) -> PeerRunHolder {
        self.engine.orchestrator.peer_run_holder(run_id).await.unwrap()
    }

    /// `holder` takes the run's lease.
    async fn lease(&self, run_id: &str, holder: &str, ttl_ms: Option<i64>) {
        let request = LeaseRequest {
            resource: run_lease_resource(run_id),
            holder: holder.to_owned(),
            ttl_ms,
            note: None,
        };
        let leases = &self.engine.orchestrator.stores().leases;
        assert_eq!(leases.acquire(request).await.unwrap().holder, holder);
    }
}

/// A step of `run_id` that is its own delegation.
fn step_input(run_id: &str) -> PeerStepInput {
    let node = json!({ "group": "build-team", "can": ["discover", "send", "receive"] });
    let node = from_value(node).unwrap();
    PeerStepInput {
        root_run_id: run_id.to_owned(),
        owner_principal_id: "owner".to_owned(),
        run_id: run_id.to_owned(),
        step_run_id: "step_1".to_owned(),
        delegation_id: "step_1".to_owned(),
        node_id: "step_1".to_owned(),
        label: "step_1".to_owned(),
        role: None,
        branch_key: None,
        collaboration: resolve_node_collaboration(config().as_ref(), &node).unwrap(),
    }
}

#[test]
fn reads_busy_while_the_steps_turn_runs_listening_inside_its_inbox_wait_then_terminal() {
    let _on = only_features(FLAG);
    local(async {
        let t = Fixture::new();
        t.runtime.start().await.unwrap();
        let run_id = t.engine.open("team").await;
        let scope_id = peer_run_scope_id(&run_id);
        let done = t.driving(&run_id);
        t.in_turn.clone().await;
        let service = &t.runtime.service;
        let snapshot = service.participants(&scope_id).await.unwrap().remove(0);
        assert_eq!(snapshot.presence, PeerPresence::Busy);
        // This orchestrator holds the run's lease while it drives it.
        assert_eq!(t.holder(&run_id).await, PeerRunHolder::Here);

        // A blocking wait of the current generation, made in the turn: listening until it ends.
        let id = snapshot.participant.participant_id;
        let caller = PeerCaller {
            scope_id: scope_id.clone(),
            participant_id: id.clone(),
            generation: snapshot.participant.generation,
        };
        let abort = AbortController::new();
        let options = PeerWaitOptions {
            timeout_ms: 60_000,
            signal: Some(abort.signal()),
        };
        let waiting = service.clone();
        let waited = Promise::spawn(async move { waiting.wait(&caller, options).await });
        settle().await;
        assert_eq!(t.presence(&scope_id, &id).await, PeerPresence::Listening);
        abort.abort_default();
        assert_eq!(waited.await.unwrap(), PeerWaitOutcome::Cancelled);
        assert_eq!(t.presence(&scope_id, &id).await, PeerPresence::Busy);

        t.end_turn.resolve(());
        assert_completed(&done.await.unwrap());
        assert_eq!(t.presence(&scope_id, &id).await, PeerPresence::Terminal);
        t.runtime.stop().await;
    });
}

#[test]
fn reads_disconnected_with_no_live_lease_and_unknown_when_another_process_holds_it() {
    let _on = only_features(FLAG);
    local(async {
        let t = Fixture::new();
        t.runtime.start().await.unwrap();
        let run_id = "run_AWAY";
        let step = t.runtime.seam.for_step(step_input(run_id));
        step.servers();
        let mut session = FakeSession::new("sess_1", "local-a");
        session.served_local_mcp_servers = Some(vec!["orrery-peers".to_owned()]);
        step.opened(Rc::new(session), "local-a").await.unwrap();
        // No process holds the run's lease (the daemon that drove it stopped): disconnected, even though a
        // stale step object here still holds a session.
        assert_eq!(t.holder(run_id).await, PeerRunHolder::None);
        assert_eq!(t.presence_of(&step).await, PeerPresence::Disconnected);
        // Another live process holds it: that process drives the run and its sessions, so unknown.
        t.lease(run_id, "orc_ELSEWHERE", None).await;
        assert_eq!(t.holder(run_id).await, PeerRunHolder::Elsewhere);
        assert_eq!(t.presence_of(&step).await, PeerPresence::Unknown);
        // This process takes the run over but its step holds no session for the participant yet (before its
        // session opens, or between attempts): disconnected, never idle.
        let orchestrator = &t.engine.orchestrator;
        let leases = &orchestrator.stores().leases;
        leases.force_release(&run_lease_resource(run_id)).await.unwrap();
        t.lease(run_id, orchestrator.lease_holder(), None).await;
        assert_eq!(t.presence_of(&step).await, PeerPresence::Idle);
        step.detach();
        assert_eq!(t.presence_of(&step).await, PeerPresence::Disconnected);
        t.runtime.stop().await;
    });
}

#[test]
fn reads_a_lapsed_lease_as_no_live_process() {
    let _on = only_features(FLAG);
    local(async {
        let t = Fixture::new();
        t.lease("run_LAPSED", "orc_GONE", Some(1)).await;
        assert_eq!(t.holder("run_LAPSED").await, PeerRunHolder::Elsewhere);
        t.engine.clock.advance(5);
        assert_eq!(t.holder("run_LAPSED").await, PeerRunHolder::None);
    });
}
