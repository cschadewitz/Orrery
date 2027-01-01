//! What the seam's tests run against: an orchestrator that only knows who holds a run, and sessions
//! of an agent.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{Clock, Result};
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, TurnResult};
use orrery_core::peers::resolve_node_collaboration;
use orrery_model::*;
use orrery_peers::{PeerOrchestrator, PeerStepInput, PeerStepSeam};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::*;
use orrery_schema::Parse;
use orrery_store::{Stores, memory_stores};
use orrery_testkit::FakeSession;
use serde_json::json;

pub fn config() -> Option<PeerCollaborationConfig> {
    let config = json!({ "groups": { "build-team": { "maxParticipants": 8 } } });
    Some(PeerCollaborationConfig::parse(&config).unwrap())
}

/// A step of `run_id` that is its own delegation.
pub fn step_input(run_id: &str, step: &str, node_id: &str) -> PeerStepInput {
    let node = json!({ "group": "build-team", "can": ["discover", "send", "receive"] });
    let node = NodeCollaboration::parse(&node).unwrap();
    PeerStepInput {
        root_run_id: run_id.into(),
        owner_principal_id: "owner".into(),
        run_id: run_id.into(),
        step_run_id: step.into(),
        delegation_id: step.into(),
        node_id: node_id.into(),
        label: node_id.into(),
        role: None,
        branch_key: None,
        collaboration: resolve_node_collaboration(config().as_ref(), &node).unwrap(),
    }
}

/// A session that says it serves these local servers. Its turns end when `turn` does.
pub fn session_with(id: &str, served: &[&str], turn: Option<orrery_base::Promise<()>>) -> FakeSession {
    let mut session = FakeSession::new(id, "local-a");
    session.served_local_mcp_servers = Some(served.iter().map(|&name| name.to_owned()).collect());
    session.on_prompt = Some(Box::new(move |_, _| {
        let turn = turn.clone();
        Box::pin(async move {
            if let Some(turn) = turn {
                turn.await;
            }
            Ok(TurnResult::new(StopReason::EndTurn, 1))
        })
    }));
    session
}

pub fn session(id: &str) -> Rc<dyn AgentSession> {
    Rc::new(session_with(id, &["orrery-peers"], None))
}

/// An orchestrator that drives nothing.
pub struct Runs {
    stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
    peers: RefCell<Option<Rc<PeerStepSeam>>>,
    /// Who holds a run's lease. Nobody by default.
    pub holders: RefCell<HashMap<String, PeerRunHolder>>,
}

impl Runs {
    pub fn new() -> Rc<Self> {
        Rc::new(Runs {
            stores: Rc::new(memory_stores(None)),
            clock: orrery_base::system_clock(),
            peers: RefCell::default(),
            holders: RefCell::default(),
        })
    }

    pub fn held(&self, run_id: &str, holder: PeerRunHolder) {
        self.holders.borrow_mut().insert(run_id.to_owned(), holder);
    }
}

impl PeerOrchestrator for Runs {
    fn peers(&self) -> Option<Rc<PeerStepSeam>> {
        self.peers.borrow().clone()
    }
    fn set_peers(&self, peers: Option<Rc<PeerStepSeam>>) {
        *self.peers.borrow_mut() = peers;
    }
}

#[async_trait(?Send)]
impl Orchestrator for Runs {
    fn stores(&self) -> &Rc<Stores> {
        &self.stores
    }
    fn clock(&self) -> &Rc<dyn Clock> {
        &self.clock
    }
    fn peer_write_fence(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn peer_run_holder(&self, run_id: &str) -> Result<PeerRunHolder> {
        Ok(self
            .holders
            .borrow()
            .get(run_id)
            .copied()
            .unwrap_or(PeerRunHolder::None))
    }

    async fn peer_run_status(&self, _: &str) -> Result<PeerRunStatus> {
        unimplemented!()
    }
    async fn peer_artifact_visible(&self, _: &str, _: Option<&str>, _: Option<&str>) -> bool {
        unimplemented!()
    }
    async fn validate_start_run(
        &self,
        _: &StartRunOptions,
        _: Option<Rc<GenerationMaterial>>,
    ) -> Result<ValidatedStart> {
        unimplemented!()
    }
    async fn start_run(&self, _: StartRunOptions, _: Option<Rc<GenerationMaterial>>) -> Result<String> {
        unimplemented!()
    }
    async fn run(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn resume(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn cancel(&self, _: &str, _: Option<String>, _: Option<MutationActor>, _: Option<CancelGuard>) -> Result<()> {
        unimplemented!()
    }
    async fn start_checkpoint_attempt(&self, _: CheckpointAttemptOptions) -> Result<String> {
        unimplemented!()
    }
    async fn retire_checkpoint_reservation(&self, _: &str, _: &str) -> Result<()> {
        unimplemented!()
    }
    async fn get_state(&self, _: &str) -> Result<RunState> {
        unimplemented!()
    }
    async fn get_summary(&self, _: &str) -> Result<RunSummary> {
        unimplemented!()
    }
    async fn definition_for(&self, _: &str, _: &str, _: bool) -> Result<Arc<WorkflowDefinition>> {
        unimplemented!()
    }
    fn hook_run(&self, _: &str) -> Option<HookAdmittingRun> {
        unimplemented!()
    }
    fn hook_generations(&self) -> Vec<Rc<GenerationMaterial>> {
        unimplemented!()
    }
}
