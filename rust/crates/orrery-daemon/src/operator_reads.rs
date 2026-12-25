//! What the operator reads of `serve` answer from: `operatorSources` of `serveDaemon` in
//! packages/cli/src/commands/index.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_protocol::generated::artifacts::{ArtifactsGetParams, ArtifactsGetResult};
use orrery_reads::operator_read_model::{ArtifactReads, LinkedDocuments, LiveInputs};
use orrery_reads::read_model::ReadModel;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl};
use orrery_server::{OperatorSources, RevisionSources};

use crate::bootstrap::App;
use crate::models::Models;

/// `live` is the runtime that asks people while an agent waits, and `revisions` reads where a run takes a
/// correction. A daemon that drives no runs has neither.
pub fn operator_sources(
    app: &App,
    models: &Models,
    live: Option<Rc<dyn LiveInputs>>,
    revisions: Option<&RevisionSources>,
) -> OperatorSources {
    let config = models.config.clone();
    let stores = app.orchestrator.stores();
    let events = stores.events.clone();
    let orchestrator = app.orchestrator.clone();
    OperatorSources {
        leases: Some(stores.leases.clone()),
        live,
        documents: Some(LinkedDocuments {
            events: events.clone(),
            requests: stores.requests.clone(),
            items: stores.work_items.clone(),
        }),
        definition_for: Some(Rc::new(move |id, version, stored| {
            let orchestrator = orchestrator.clone();
            Box::pin(async move { orchestrator.definition_for(&id, &version, stored).await })
        })),
        generations: Some(app.generations.clone()),
        config_status: Some(Rc::new(move || {
            let config = config.clone();
            Box::pin(async move { config.operator_status().await })
        })),
        artifacts: Some(Rc::new(Artifacts {
            orchestrator: app.orchestrator.clone(),
            reads: models.reads.clone(),
        })),
        revision_boundaries: revisions.map(|revisions| revisions.read_boundaries.clone()),
        agents: Some(models.agents.clone()),
        plans: Some(models.plans.clone()),
        ..OperatorSources::new(events)
    }
}

struct Artifacts {
    orchestrator: Rc<dyn OrchestratorControl>,
    reads: Rc<ReadModel>,
}

#[async_trait(?Send)]
impl ArtifactReads for Artifacts {
    async fn run(&self, artifact_id: &str) -> Result<Option<String>> {
        let artifact = self.orchestrator.stores().artifacts.get(artifact_id).await?;
        Ok(artifact.map(|artifact| artifact.produced_by.run_id.clone()))
    }

    async fn get(&self, _run_id: &str, artifact_id: &str, max_bytes: i64) -> Result<ArtifactsGetResult> {
        let params = ArtifactsGetParams {
            artifact_id: Some(artifact_id.to_owned()),
            max_bytes,
            run_id: None,
            name: None,
            version: None,
        };
        self.reads.artifacts_get(&params).await
    }
}
