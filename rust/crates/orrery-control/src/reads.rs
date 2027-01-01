//! What the control model shows its results with, from the daemon's own models.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::ConfigurationGenerations;
use orrery_base::{Json, Result, Subscription};
use orrery_config::Check;
use orrery_config::config_model::{ChangedWorkflow, ConfigGenerationProvider, ConfigModel};
use orrery_core::workflow::ValidationContext;
use orrery_protocol::{
    ClaimView, ClaimsListParams, ConfigApplyResult, ConfigDocument, ConfigGenerationStatus, ConfigValidationError,
    RunSummaryView, RunsGetParams,
};
use orrery_reads::ReadModel;

use crate::control::{ConfigAnnouncer, ControlReads};

#[async_trait(?Send)]
impl ControlReads for ReadModel {
    async fn run_view(&self, run_id: &str) -> Result<RunSummaryView> {
        Ok(self.runs_get(&RunsGetParams::new(run_id.to_owned())).await?.run)
    }

    async fn claim_view(&self, work_item_id: &str) -> Result<Option<ClaimView>> {
        let params = ClaimsListParams {
            run_id: None,
            work_item_id: Some(work_item_id.to_owned()),
        };
        Ok(self.claims_list(&params, None).await?.claims.into_iter().next())
    }
}

#[async_trait(?Send)]
impl ConfigAnnouncer for ConfigModel {
    async fn announce(&self, document: ConfigDocument) -> Result<()> {
        ConfigModel::announce(self, document).await
    }
}

/// The active configuration generation as the configuration model reads and changes it.
pub struct ActiveGenerations(pub Rc<ConfigurationGenerations>);

#[async_trait(?Send)]
impl ConfigGenerationProvider for ActiveGenerations {
    fn effective_config(&self) -> Json {
        self.0.effective_config()
    }

    fn status(&self, raw: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus> {
        Ok(self.0.status(raw, revision))
    }

    async fn apply(
        &self,
        raw: Option<Json>,
        revision: &str,
        expected_generation: &str,
        validate_only: bool,
        recheck: Check,
    ) -> Result<ConfigApplyResult> {
        self.0
            .apply(raw.as_ref(), revision, expected_generation, validate_only, &*recheck)
            .await
    }

    fn on_change(&self, listener: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription {
        self.0.on_change(move |change| {
            let workflows: Vec<ChangedWorkflow> = change
                .workflows
                .iter()
                .map(|workflow| ChangedWorkflow {
                    id: workflow.id.clone(),
                    version: workflow.version.clone(),
                    removed: workflow.removed.then_some(true),
                })
                .collect();
            listener(&change.status, &workflows);
        })
    }

    async fn restart_problem(&self, raw: &Json) -> Result<Option<ConfigValidationError>> {
        self.0.restart_problem(Some(raw)).await
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        Some(self.0.validation_context())
    }

    fn custom_node_types(&self) -> Option<Vec<String>> {
        Some(self.0.custom_node_types())
    }
}
