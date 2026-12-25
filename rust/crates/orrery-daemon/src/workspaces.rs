//! Where a run's work happens, from `makeWorkspaceProvider` in packages/cli/src/bootstrap.ts.

use std::rc::Rc;

use orrery_base::{Result, node_path as path};
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_model::{OrreryConfig, WorkspaceProviderConfig};
use orrery_run::workspace::{LocalWorkspaceProvider, WorkspaceProvider};
use orrery_triggers::kepler::KeplerTaskWorkspaceProvider;

/// `kepler_task_dir` is the task directory this process started with, for a `kepler` workspace.
pub fn make_workspace_provider(
    config: &OrreryConfig,
    config_dir: &str,
    agents: &AgentRegistry,
    kepler_task_dir: Option<&str>,
) -> Result<Rc<dyn WorkspaceProvider>> {
    // An absolute path is kept as it was written: it is recorded with a run, and compared.
    let from_config = |given: &str| {
        if path::is_absolute(given) {
            given.to_owned()
        } else {
            path::resolve(&[config_dir, given])
        }
    };
    Ok(match &config.workspace {
        WorkspaceProviderConfig::Local(workspace) => {
            let root = path::resolve(&[config_dir, workspace.root.as_deref().unwrap_or(".")]);
            Rc::new(LocalWorkspaceProvider::on_host(root, &workspace.host_id))
        }
        WorkspaceProviderConfig::GitWorktree(workspace) => {
            Rc::new(GitWorktreeProvider::new(GitWorktreeProviderOptions {
                base_branch: Some(workspace.base_branch.clone()),
                branch_prefix: Some(workspace.branch_prefix.clone()),
                isolate_roots: workspace.isolate_roots.unwrap_or(false),
                fetch_remote: workspace.fetch_remote.clone(),
                allowed_refs: workspace.allowed_refs.clone().unwrap_or_default(),
                worktree_root: (workspace.worktree_root.as_deref())
                    .filter(|root| !root.is_empty())
                    .map(from_config),
                ..GitWorktreeProviderOptions::new(agents.host(&workspace.host_id)?, from_config(&workspace.repo))
            }))
        }
        WorkspaceProviderConfig::Kepler(workspace) => {
            let task_dir = kepler_task_dir.or(workspace.task_dir.as_deref()).unwrap_or(config_dir);
            Rc::new(KeplerTaskWorkspaceProvider::new(task_dir, &workspace.host_id))
        }
    })
}
