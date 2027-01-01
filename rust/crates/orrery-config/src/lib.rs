//! `config.get`/`set`/`apply`, the config form schema, workflow views, drafts and template authoring.
//!
//! Piece: CONFIG. See rust/PORTING.md.

pub mod config_capabilities;
pub mod config_collection_edits;
pub mod config_form_defaults;
pub mod config_form_schema;
pub mod config_form_visibility;
pub mod config_model;
pub mod config_references;
pub mod config_schema;
pub mod generated;
mod refusals;
mod schemas;
pub mod secrets_model;
mod source_files;
pub mod template_authoring;
pub mod template_methods;
pub mod workflow_draft_methods;
pub mod workflow_drafts;
pub mod workflow_inputs;
pub mod workflow_model;

pub use config_model::{ConfigChange, ConfigChangeKind, ConfigGenerationProvider, ConfigModel, ConfigModelOptions};
pub use secrets_model::{SecretsReadModel, SecretsSource};
pub use source_files::atomic_source;
pub use template_authoring::TemplateAuthoringService;
pub use template_methods::template_methods;
pub use workflow_draft_methods::{DryRunBound, DryRunControl, RecordedRuns, workflow_draft_methods};
pub use workflow_drafts::{DraftCaller, Recorded, WorkflowDraftService};
pub use workflow_inputs::WorkflowInputsModel;
pub use workflow_model::{workflow_summary_view, workflow_view};

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, LocalBoxFuture, Result, Work, carry};
use orrery_core::workflow::ValidationContext;
use orrery_model::OrreryConfig;
use orrery_model::config::parse_orrery_config;
use orrery_protocol::generated::config::ConfigApplyResultOutcome;
use orrery_protocol::{ConfigApplyParams, ConfigApplyResult, ConfigGetResult};

use refusals::invalid;

/// A check that is made again at each point where it matters: the caller's current authority, or
/// that what was read is still what is there.
pub type Check = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>;

pub(crate) async fn checked(check: Option<&Check>) -> Result<()> {
    match check {
        Some(check) => check().await,
        None => Ok(()),
    }
}

/// What template and workflow authoring need of the configuration they belong to.
/// [`ConfigModel`] gives them its own; a test can give them another.
#[async_trait(?Send)]
pub trait ConfigHost {
    async fn read_config(&self) -> Result<ConfigGetResult>;

    /// Runs `command` under the lock that every writer of the configuration takes. See
    /// [`exclusive`], which also gives back what the command made.
    async fn exclusive(&self, command: Work<'_>) -> Result<()>;

    /// Activates a generation, for a caller that holds the lock. `recheck` runs around each step.
    async fn apply_locked(
        self: Rc<Self>,
        params: ConfigApplyParams,
        recheck: Option<Check>,
    ) -> Result<ConfigApplyResult>;

    /// Says that the configuration document changed.
    async fn changed(&self) -> Result<()>;

    /// The active generation's references, for validating a workflow draft (#180).
    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        None
    }

    /// The `custom:*` node types the active generation has an executor for (#1376).
    fn custom_node_types(&self) -> Option<Vec<String>> {
        None
    }
}

/// Runs `command` under the configuration's lock.
pub(crate) async fn exclusive<T>(host: &dyn ConfigHost, command: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
    carry(command, async |command| host.exclusive(command).await).await
}

/// Activates the configuration as it is on disk. `refused` names what an activation that finds it
/// invalid refused.
pub(crate) async fn activate(
    host: &Rc<dyn ConfigHost>,
    expected_revision: String,
    expected_generation: String,
    recheck: Check,
    refused: &str,
) -> Result<ConfigApplyResult> {
    let params = ConfigApplyParams {
        validate_only: Some(false),
        ..ConfigApplyParams::new(expected_revision, expected_generation)
    };
    let apply = host.clone().apply_locked(params, Some(recheck)).await?;
    if apply.outcome != ConfigApplyResultOutcome::Invalid {
        return Ok(apply);
    }
    Err(invalid(match apply.validation.errors.first() {
        Some(first) => format!("Activation refused {refused}: {}: {}", first.path, first.message),
        None => format!("Activation refused {refused}."),
    }))
}

/// The configuration of a view, with its defaults.
pub(crate) fn config_of(view: &ConfigGetResult) -> Result<OrreryConfig> {
    parse_orrery_config(view.config.parsed.as_ref().unwrap_or(&Json::Null))
}
