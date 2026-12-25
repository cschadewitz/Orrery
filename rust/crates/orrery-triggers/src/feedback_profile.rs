//! The execution profile check `orrery triggers enroll` and `orrery serve` run (#449; experimental
//! flag `feedback-triggers`, #1852), against this workspace's config: [`check_feedback_profile`] over
//! the configured agent, workflow, workspace and the agent's effective permission policy (config,
//! every sidecar, defaults).
//!
//! It reads only. It writes no permission rule: the binding's `prepare` and `verify` vectors run
//! on a grant scoped to the one trigger execution (`FeedbackTrustedCommand`), never on a standing
//! rule in the agent's shared policy.

use std::fmt;
use std::rc::Rc;

use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::release_assets::release_assets;
use orrery_core::workflow::{load_workflows, workflow_revision};
use orrery_guards::permissions::{PolicyLoad, load_effective_permission_policy, permission_policy_path};
use orrery_model::permission::PermissionPolicy;
use orrery_model::{FeedbackArgv, FeedbackBinding, OrreryConfig};
use orrery_sys::{fs, os};

use crate::profile::{FeedbackProfileInput, FeedbackProfileResult, FeedbackProfileWorkflow, check_feedback_profile};

#[cfg(test)]
mod tests;

/// The workspace's configuration as it reads now, and the directory it is in.
#[derive(Clone, Debug)]
pub struct FeedbackProfileConfig {
    pub config: OrreryConfig,
    pub config_dir: String,
}

/// Reads the workspace's configuration. The daemon gives its own loader, which is above this crate.
pub type FeedbackProfileConfigReader = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<FeedbackProfileConfig>>>;

/// What a binding asks to run, and as whom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackProfileRequest {
    pub workflow_id: String,
    pub agent_id: String,
    pub prepare: Option<FeedbackArgv>,
    pub verify: Vec<FeedbackArgv>,
}

impl From<&FeedbackBinding> for FeedbackProfileRequest {
    fn from(binding: &FeedbackBinding) -> Self {
        FeedbackProfileRequest {
            workflow_id: binding.workflow_id.clone(),
            agent_id: binding.agent_id.clone(),
            prepare: binding.prepare.clone(),
            verify: binding.verify.clone(),
        }
    }
}

/// Where the workflow and its template come from when the config does not name them (#2325): a
/// managed server ships them under `${ORRERY_RELEASE}`, the desktop package beside the app.
const WORKFLOW_HINT: &str = "the workflow is not configured (add the shipped workflows/address-feedback.yaml and \
     templates/feedback/address.md to the config's workflows: and templates:; a managed server \
     ships them under ${ORRERY_RELEASE}, the Linux desktop package under \
     /opt/Orrery/resources/starters; see docs/feedback-triggers.md, \"Setting up a host\")";

fn refused(problems: Vec<String>) -> OrreryError {
    let hinted = |problem: String| {
        if problem == "the workflow is not configured" {
            WORKFLOW_HINT.to_owned()
        } else {
            problem
        }
    };
    let problems: Vec<String> = problems.into_iter().map(hinted).collect();
    let message = format!(
        "the execution profile is not the one feedback triggers accept (profile-unsupported): {}",
        problems.join("; ")
    );
    OrreryError::new(ErrorCode::ConfigInvalid, message)
        .with_details(json!({ "reason": "profile-unsupported", "problems": problems }))
}

/// The profile check for a workspace: checks and digests the profile as the config reads now.
#[derive(Clone)]
pub struct WorkspaceProfileCheck {
    config: FeedbackProfileConfigReader,
    platform: &'static str,
}

impl fmt::Debug for WorkspaceProfileCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspaceProfileCheck")
            .field("platform", &self.platform)
            .finish_non_exhaustive()
    }
}

impl WorkspaceProfileCheck {
    pub fn new(config: FeedbackProfileConfigReader) -> Self {
        Self::on(os::PLATFORM, config)
    }

    /// The check for a daemon on `platform` (`process.platform`).
    pub fn on(platform: &'static str, config: FeedbackProfileConfigReader) -> Self {
        WorkspaceProfileCheck { config, platform }
    }

    /// The digest of the profile `request` runs in. `CONFIG_INVALID`, with every problem named, when
    /// it is not the one feedback triggers accept.
    pub async fn profile_digest(&self, request: &FeedbackProfileRequest) -> Result<String> {
        let FeedbackProfileConfig { config, config_dir } = (self.config)().await?;
        let agent = config.agents.iter().find(|agent| agent.id == request.agent_id);
        let assets = release_assets(&config.templates, &config.workflows)?;
        let dir = config_dir.clone();
        let workflows = fs::blocking(move || load_workflows(&assets.workflows, &dir)).await?;
        let definition = workflows.list().find(|workflow| workflow.id == request.workflow_id);
        let workflow = definition.map(|definition| FeedbackProfileWorkflow {
            id: definition.id.clone(),
            revision: workflow_revision(definition),
        });
        let policy = match agent {
            Some(agent) => {
                let files = [permission_policy_path(&config_dir)];
                load_effective_permission_policy(&agent.id, &agent.permissions, &files, PolicyLoad::default()).await?
            }
            None => PermissionPolicy::default(),
        };
        let result = check_feedback_profile(&FeedbackProfileInput {
            platform: self.platform,
            workspace: &config.workspace,
            agent_id: &request.agent_id,
            agent,
            workflow: workflow.as_ref(),
            policy: &policy,
            prepare: request.prepare.as_ref(),
            verify: &request.verify,
        })?;
        match result {
            FeedbackProfileResult::Accepted { profile_digest } => Ok(profile_digest),
            FeedbackProfileResult::Unsupported { problems } => Err(refused(problems)),
        }
    }
}
