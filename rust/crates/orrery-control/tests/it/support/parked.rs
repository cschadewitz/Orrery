//! packages/daemon/test/security-harness.ts, as far as these suites use it: a run of alice's that waits
//! at a gate, and credentials that can and cannot see it.

use std::rc::Rc;

use orrery_auth::credentials::Issued;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, JsonObject, Result};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, StartRunOptions};
use orrery_store::memory_stores;

use super::operator::{Desk, Installed};
use super::people::{People, actor_of, granted, preset, scope};
use super::runs::{Runs, options, workflow};
use super::runtime::control;
use super::stores::Watched;

const GATED: &str = r#"
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
"#;

pub struct Parked {
    pub stores: Watched,
    pub runs: Rc<Runs>,
    pub people: People,
    pub alice: Issued,
    pub bob: Issued,
    /// alice's, for reading runs alone.
    pub runs_only: Issued,
    pub run_id: String,
    pub gate: String,
    desk: Rc<Desk>,
}

impl Parked {
    pub async fn new() -> Self {
        let stores = Watched::over(memory_stores(None));
        let mut options = options(stores.stores.clone(), [workflow(GATED)]);
        options.human_input = Some(Rc::new(PausingHumanInput));
        let runs = Runs::new(options);
        let people = People::new();
        let alice = people.issue(preset("alice", PresetName::Client)).await;
        let bob = people.issue(preset("bob", PresetName::Client)).await;
        let reads = granted("alice", &[Permission::RunsRead], scope("*", RunScope::Owned));
        let runs_only = people.issue(reads).await;
        let start = StartRunOptions {
            workflow_id: Some("gated".to_owned()),
            vars: Some(JsonObject::new()),
            actor: Some(actor_of(&alice)),
            ..StartRunOptions::default()
        };
        let run_id = runs.start_run(start, None).await.unwrap();
        people.own(&run_id, "alice").await;
        runs.run(&run_id).await.unwrap();
        let gate = runs.pending_inputs(Some(&run_id), None).await.unwrap().remove(0).id;
        let desk = Desk::open(runs.clone(), &control(runs.clone()), &people, Installed::default());
        Parked {
            stores,
            runs,
            people,
            alice,
            bob,
            runs_only,
            run_id,
            gate,
            desk,
        }
    }

    /// `rpc(token, method, params)`.
    pub async fn rpc(&self, caller: &Issued, method: &str, params: Json) -> Result<Json> {
        self.desk.call(caller, method, params).await
    }
}
