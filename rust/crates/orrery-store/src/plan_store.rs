//! Persistence for the planning layer: document collections for plans, dependencies, risks and
//! decisions, plus the append-only plan journal.
//!
//! Files: `<dir>/plans.json`, `<dir>/dependencies.json`, `<dir>/risks.json`, `<dir>/decisions.json`,
//! `<dir>/plans/<planId>.jsonl` (journal).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, Logger, Result, Subscription};

use crate::document_store::DocumentStore;
use crate::pending::{Decision, Dependency, Plan, PlanEvent, PlanEventInput, Risk};

pub type PlanEventListener = Rc<dyn Fn(&PlanEvent)>;

#[async_trait(?Send)]
pub trait PlanJournal {
    async fn append(&self, input: PlanEventInput) -> Result<PlanEvent>;
    async fn read(&self, plan_id: &str) -> Result<Vec<PlanEvent>>;
    async fn list_plans(&self) -> Result<Vec<String>>;
    /// Every event, or those of `plan_id`. Dropping the subscription ends it.
    #[must_use = "dropping the subscription removes the listener"]
    fn subscribe(&self, listener: PlanEventListener, plan_id: Option<&str>) -> Subscription;
}

#[derive(Clone)]
pub struct PlanStores {
    pub plans: Rc<dyn DocumentStore<Plan>>,
    pub dependencies: Rc<dyn DocumentStore<Dependency>>,
    pub risks: Rc<dyn DocumentStore<Risk>>,
    pub decisions: Rc<dyn DocumentStore<Decision>>,
    pub journal: Rc<dyn PlanJournal>,
}

pub fn file_plan_stores(dir: &str, clock: Option<Rc<dyn Clock>>, logger: Option<Rc<dyn Logger>>) -> PlanStores {
    let _ = (dir, clock, logger);
    todo!("STORE: file_plan_stores")
}

pub fn memory_plan_stores(clock: Option<Rc<dyn Clock>>) -> PlanStores {
    let _ = clock;
    todo!("STORE: memory_plan_stores")
}
