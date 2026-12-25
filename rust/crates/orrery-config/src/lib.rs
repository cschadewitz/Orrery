//! `config.get`/`set`/`apply`, the config form schema, workflow views, drafts and template authoring.
//!
//! Piece: CONFIG. See rust/PORTING.md.

pub mod config_capabilities;
pub mod config_collection_edits;
pub mod config_form_defaults;
pub mod config_form_visibility;
pub mod config_model;
pub mod config_references;
pub mod config_schema;
mod schemas;
pub mod secrets_model;
pub mod template_authoring;
pub mod template_methods;
pub mod workflow_draft_methods;
pub mod workflow_drafts;
pub mod workflow_inputs;
pub mod workflow_model;

pub use config_model::{ConfigChange, ConfigChangeKind, ConfigGenerationProvider, ConfigModel, ConfigModelOptions};
pub use secrets_model::{SecretsReadModel, SecretsSource};
pub use template_authoring::TemplateAuthoringService;
pub use template_methods::template_methods;
pub use workflow_draft_methods::workflow_draft_methods;
pub use workflow_drafts::{DraftCaller, WorkflowDraftService};
pub use workflow_inputs::WorkflowInputsModel;
pub use workflow_model::{workflow_summary_view, workflow_view};

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{LocalBoxFuture, Result};
use orrery_protocol::{ConfigApplyParams, ConfigApplyResult, ConfigGetResult};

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
    async fn exclusive<'a>(&'a self, command: LocalBoxFuture<'a, Result<()>>) -> Result<()>;

    /// Activates a generation, for a caller that holds the lock. `recheck` runs around each step.
    async fn apply_locked(&self, params: ConfigApplyParams, recheck: Option<Check>) -> Result<ConfigApplyResult>;

    /// Says that the configuration document changed.
    async fn changed(&self) -> Result<()>;

    /// The active generation's references, for validating a workflow draft (#180).
    fn validation_context(&self) -> Option<ValidationContext> {
        None
    }

    /// The `custom:*` node types the active generation has an executor for (#1376).
    fn custom_node_types(&self) -> Option<Vec<String>> {
        None
    }
}

/// Runs `command` under the configuration's lock.
pub(crate) async fn exclusive<T>(host: &dyn ConfigHost, command: impl Future<Output = Result<T>>) -> Result<T> {
    let mut made = None;
    host.exclusive(Box::pin(async {
        made = Some(command.await?);
        Ok(())
    }))
    .await?;
    made.ok_or_else(|| orrery_base::OrreryError::plain("the configuration lock ran nothing"))
}

/// `ValidationContext` of core's workflow checks. CORE's own replaces it when it lands.
#[derive(Clone, Debug, Default)]
pub struct ValidationContext {
    pub workflow_ids: Option<Vec<String>>,
    pub template_ids: Option<Vec<String>>,
    pub agent_ids: Option<Vec<String>>,
    pub roles: Option<Vec<String>>,
}
