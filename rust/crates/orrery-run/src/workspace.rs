//! Where a run works, from packages/engine/src/workspace/provider.ts.

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};

use crate::model::{GitRefAllowance, Request, WorkItem, Workspace};

#[derive(Clone, Debug)]
pub struct ProvisionInput {
    pub run_id: String,
    pub workflow_id: String,
    pub request: Option<Request>,
    pub work_item: Option<WorkItem>,
    pub parent: Option<Workspace>,
    pub git_ref: Option<String>,
    pub git_ref_object: Option<String>,
    pub allowed_git_ref: Option<GitRefAllowance>,
}

#[derive(Clone, Debug)]
pub struct ForkWorkspaceInput {
    pub base: Workspace,
    pub run_id: String,
    pub step_run_id: String,
}

/// Makes the directory a run works in. The three `Option` methods are the optional ones.
#[async_trait(?Send)]
pub trait WorkspaceProvider {
    fn name(&self) -> &str;
    async fn provision(&self, input: ProvisionInput) -> Result<Workspace>;

    /// The object id the ref names now, or a refusal. `None`: this provider takes no git ref.
    async fn check_ref(&self, _git_ref: &str, _allowed: Option<&GitRefAllowance>) -> Option<Result<String>> {
        None
    }
    /// `None`: this provider cannot fork a workspace.
    async fn fork_workspace(&self, _input: ForkWorkspaceInput) -> Option<Result<Workspace>> {
        None
    }
    async fn validate(&self, _workspace: &Workspace) -> Result<()> {
        Ok(())
    }
    async fn release(&self, _workspace: &Workspace) -> Result<()> {
        Ok(())
    }
}

/// `gitRefRefusal`. The ref is cut to 200 UTF-16 units.
pub fn git_ref_refusal(git_ref: &str, why: &str) -> OrreryError {
    let shown = orrery_js_slice(git_ref);
    OrreryError::new(
        ErrorCode::NotSupported,
        format!("git ref '{shown}' cannot be used: {why}"),
    )
    .with_details(json!({ "gitRef": shown }))
}

/// `gitRefMoved`: a refusal that says the ref moved since it was checked.
pub fn git_ref_moved(git_ref: &str, why: &str) -> OrreryError {
    let refusal = git_ref_refusal(git_ref, why);
    let mut details = refusal.details().cloned().unwrap_or_default();
    details.insert("moved".into(), Json::Bool(true));
    refusal.with_details(details)
}

pub fn is_git_ref_moved(error: &OrreryError) -> bool {
    error.is(ErrorCode::NotSupported) && error.detail("moved") == Some(&Json::Bool(true))
}

fn orrery_js_slice(text: &str) -> String {
    orrery_js::string::slice(text, 0, Some(200))
}
