//! A workflow launch bound to the configuration it was captured under. From
//! packages/engine/src/configuration-generation.ts and direct-admission.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_model::{RunCoordinator, RunCoordinatorAttribution};
use orrery_run::generation::WorkflowIdentity;
use orrery_run::orchestrator::StartRunOptions;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchPurpose {
    Workflow,
    /// The launch of a Request's program run: its workflow and item workflow have configured
    /// defaults.
    Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSelection {
    pub purpose: LaunchPurpose,
    pub workflow_id: Option<String>,
    pub workflow_version: Option<String>,
    pub expected_workflow_revision: Option<String>,
    pub expected_config_generation: Option<String>,
    /// `expected_config_generation` may be from before a restart of this daemon, when nothing it recorded
    /// changed (#2677). Only for a start the coordinator proposed and a person approved: anyone else names
    /// the generation they read from this daemon, and is refused one that is not in use.
    pub across_restart: bool,
}

impl LaunchSelection {
    pub fn workflow(workflow_id: impl Into<String>) -> Self {
        LaunchSelection {
            workflow_id: Some(workflow_id.into()),
            ..Self::of(LaunchPurpose::Workflow)
        }
    }

    pub fn request() -> Self {
        Self::of(LaunchPurpose::Request)
    }

    fn of(purpose: LaunchPurpose) -> Self {
        LaunchSelection {
            purpose,
            workflow_id: None,
            workflow_version: None,
            expected_workflow_revision: None,
            expected_config_generation: None,
            across_restart: false,
        }
    }
}

/// Whether this daemon's own coordinator makes a start, for an action a person approved: what
/// `LaunchSelection::across_restart` is for. Only the daemon records `verified`, never a caller.
pub(crate) fn by_own_coordinator(coordinator: Option<&RunCoordinator>) -> bool {
    coordinator.is_some_and(|by| by.attribution == RunCoordinatorAttribution::Verified)
}

/// What the check of a launch pinned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchCheck {
    /// For a `gitRef`, the object it named when it was checked (#883).
    pub git_ref_object: Option<String>,
}

/// One workflow under one configuration. The workflow, its version and its revision in the options
/// are ignored: this launch has its own.
#[async_trait(?Send)]
pub trait CapturedLaunch {
    fn generation_id(&self) -> &str;
    fn workflow(&self) -> &WorkflowIdentity;
    /// `requestAdmissionCorrelation`: a run started here records the admission it came from.
    fn correlates_admissions(&self) -> bool {
        true
    }
    /// `admissionRunIds`: a run started here takes the id that was reserved for it.
    fn takes_reserved_run_ids(&self) -> bool {
        true
    }
    async fn validate_start_run(&self, options: StartRunOptions) -> Result<LaunchCheck>;
    async fn start_run(&self, options: StartRunOptions) -> Result<String>;
}

/// A launch as its admission recorded it. Trusted recovery only: the values come from the
/// authorized, durable admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedLaunch {
    pub generation_id: String,
    pub workflow: WorkflowIdentity,
}

/// Where launches come from. `ConfigurationGenerations` is the daemon's.
#[async_trait(?Send)]
pub trait Launches {
    async fn capture_launch(&self, selection: LaunchSelection) -> Result<Rc<dyn CapturedLaunch>>;
    /// The launch of a Request that was admitted before, for that Request alone.
    async fn restore_launch(&self, recorded: RecordedLaunch, request_id: &str) -> Result<Rc<dyn CapturedLaunch>>;
    async fn restore_direct_launch(&self, recorded: RecordedLaunch) -> Result<Rc<dyn CapturedLaunch>>;
}
