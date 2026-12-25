//! The workspace provider a plugin set: it lives in the plugin host.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json::to_value;
use orrery_model::Workspace;
use orrery_model::submission::GitRefAllowance;
use orrery_run::workspace::{ForkWorkspaceInput, ProvisionInput, WorkspaceProvider};
use orrery_schema::Parse;
use orrery_store::unavailable;

use super::client::PluginHost;
use super::registered::RegisteredWorkspaceProvider;

pub struct PluginWorkspaceProvider {
    host: PluginHost,
    registered: RegisteredWorkspaceProvider,
}

impl PluginWorkspaceProvider {
    #[expect(clippy::new_ret_no_self, reason = "whoever sets it needs a `WorkspaceProvider`")]
    pub fn new(host: &PluginHost, registered: &RegisteredWorkspaceProvider) -> Rc<dyn WorkspaceProvider> {
        Rc::new(PluginWorkspaceProvider {
            host: host.clone(),
            registered: registered.clone(),
        })
    }

    async fn workspace(&self, method: &str, input: Json) -> Result<Workspace> {
        let answer = self.host.call(method, json!({ "input": input }), None).await?;
        Workspace::parse(&answer.unwrap_or_default()).map_err(|_| self.misshapen(method))
    }

    fn misshapen(&self, method: &str) -> OrreryError {
        let name = &self.registered.name;
        let message =
            format!("the workspace provider '{name}' answered '{method}' with something else than it promises");
        OrreryError::new(ErrorCode::Internal, message)
    }
}

/// An object of the fields that are there.
fn present<const N: usize>(fields: [(&str, Option<Json>); N]) -> Json {
    let fields = fields.into_iter();
    fields.filter_map(|(name, value)| Some((name, value?))).collect()
}

#[async_trait(?Send)]
impl WorkspaceProvider for PluginWorkspaceProvider {
    fn name(&self) -> &str {
        &self.registered.name
    }

    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        let input = present([
            ("runId", Some(input.run_id.into())),
            ("workflowId", Some(input.workflow_id.into())),
            ("request", input.request.as_ref().map(to_value)),
            ("workItem", input.work_item.as_ref().map(to_value)),
            ("parent", input.parent.as_ref().map(to_value)),
            ("gitRef", input.git_ref.map(Json::from)),
            ("gitRefObject", input.git_ref_object.map(Json::from)),
            ("allowedGitRef", input.allowed_git_ref.as_ref().map(to_value)),
        ]);
        self.workspace("workspace.provision", input).await
    }

    async fn check_ref(&self, git_ref: &str, allowed: Option<&GitRefAllowance>) -> Option<Result<String>> {
        if !self.registered.check_ref {
            return None;
        }
        let method = "workspace.checkRef";
        let params = present([("ref", Some(git_ref.into())), ("allowed", allowed.map(to_value))]);
        Some(match self.host.call(method, params, None).await {
            Ok(Some(Json::String(object))) => Ok(object),
            Ok(_) => Err(self.misshapen(method)),
            Err(error) => Err(error),
        })
    }

    async fn fork_workspace(&self, input: ForkWorkspaceInput) -> Option<Result<Workspace>> {
        if !self.registered.fork_workspace {
            return None;
        }
        let input = json!({ "base": to_value(&input.base), "runId": input.run_id, "stepRunId": input.step_run_id });
        Some(self.workspace("workspace.forkWorkspace", input).await)
    }

    async fn validate(&self, workspace: &Workspace) -> Result<()> {
        if !self.registered.validate {
            return Err(unavailable());
        }
        let params = json!({ "workspace": to_value(workspace) });
        self.host.call("workspace.validate", params, None).await.map(drop)
    }

    async fn release(&self, workspace: &Workspace) -> Result<()> {
        if !self.registered.release {
            return Ok(());
        }
        let params = json!({ "workspace": to_value(workspace) });
        self.host.call("workspace.release", params, None).await.map(drop)
    }
}
