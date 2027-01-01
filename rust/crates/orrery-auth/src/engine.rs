//! What the resource checks and the subscriptions read of the engine: `orchestratorResolver` of
//! daemon/src/auth/resources.ts, and `Orchestrator`'s part as a `SubscriptionSource`.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Result, Subscription};
use orrery_js::json::to_value;
use orrery_model::OrreryEvent;
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::{EventFilter, EventRange};

use crate::changes::SubscriptionSource;
use crate::resources::{PlanName, ResourceResolver, RunFacts};

/// The engine as the resource checks and the subscriptions see it.
#[derive(Clone)]
pub struct EngineSource(Rc<dyn OrchestratorControl>);

impl EngineSource {
    pub fn new(orchestrator: Rc<dyn OrchestratorControl>) -> Rc<Self> {
        Rc::new(EngineSource(orchestrator))
    }
}

#[async_trait(?Send)]
impl ResourceResolver for EngineSource {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let page = EventRange {
            limit: Some(1),
            ..EventRange::default()
        };
        let events = self.0.stores().events.read_range(run_id, page).await?;
        Ok(events
            .first()
            .and_then(|created| RunFacts::of_first_event(&to_value(created))))
    }

    async fn input_run(&self, request_id: &str) -> Result<Option<String>> {
        let open = self.0.pending_inputs(None, None).await?;
        Ok(open
            .into_iter()
            .find(|request| request.id == request_id)
            .map(|request| request.run_id))
    }

    async fn artifact_run(&self, artifact_id: &str) -> Result<Option<String>> {
        let artifact = self.0.stores().artifacts.get(artifact_id).await?;
        Ok(artifact.map(|artifact| artifact.produced_by.run_id))
    }

    async fn claim_run(&self, work_item_id: &str) -> Result<Option<String>> {
        let claim = self.0.stores().claims.get(work_item_id).await?;
        Ok(claim.map(|claim| claim.run_id))
    }

    async fn plan(&self, id_or_key: &str) -> Result<Option<PlanName>> {
        let plans = &self.0.stores().plan.plans;
        // The lookup `PlanService.getPlan` makes: by id, then by key.
        let found = match plans.get(id_or_key).await? {
            Some(plan) => Some(plan),
            None => plans.list().await?.into_iter().find(|plan| plan.key == id_or_key),
        };
        Ok(found.map(|plan| PlanName {
            id: plan.id,
            key: plan.key,
        }))
    }

    fn workflow_exists(&self, workflow_id: &str) -> bool {
        let root = workflow_id.split_once("::").map_or(workflow_id, |(root, _)| root);
        match self.0.generations() {
            Some(generations) => generations.current().workflows.has(root),
            None => self.0.workflows().has(root),
        }
    }
}

#[async_trait(?Send)]
impl SubscriptionSource for EngineSource {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, run_id: Option<&str>) -> Subscription {
        let filter = run_id.map(EventFilter::run).unwrap_or_default();
        self.0.stores().events.subscribe(listener, filter)
    }

    async fn events_range(&self, run_id: &str, after: Option<i64>, limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        let range = EventRange {
            after,
            limit,
            ..EventRange::default()
        };
        self.0.stores().events.read_range(run_id, range).await
    }
}
