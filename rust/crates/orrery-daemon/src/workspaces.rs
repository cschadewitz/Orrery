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
                // An empty one is none: beside the repository, not in the configuration's directory.
                worktree_root: workspace
                    .worktree_root
                    .as_deref()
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use orrery_base::{json, system_clock};
    use orrery_contracts::agents::LocalHost;
    use orrery_model::WorkItem;
    use orrery_run::workspace::ProvisionInput;
    use orrery_testkit::{TempWorkspace, local};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::config_file::parse_config;

    #[test]
    fn an_empty_worktree_root_is_none() {
        let workspace = TempWorkspace::new();
        let (repo, beside) = (workspace.join("repo"), workspace.join("repo-worktrees"));
        // Both are there, so that the provider takes the one it looks for without making it.
        fs::create_dir_all(repo.join("docs")).unwrap();
        fs::create_dir_all(beside.join("docs")).unwrap();
        fs::create_dir_all(repo.join("trees/docs")).unwrap();
        let config_dir = repo.to_str().unwrap();
        let at = "2026-10-04T10:00:00.000Z".to_owned();
        let [id, request, slug, title] = ["item", "request", "docs", "Docs"].map(str::to_owned);
        let item = WorkItem::new(id, request, slug, title, at.clone(), at);
        let provisioned = |root: &str| {
            let config = json!({ "workspace": { "provider": "git-worktree", "repo": ".", "worktreeRoot": root } });
            let agents = AgentRegistry::new(system_clock());
            agents
                .add_host(orrery_hosts::create_host(LocalHost::new("local".to_owned()).into()))
                .unwrap();
            let provider = make_workspace_provider(&parse_config(&config).unwrap(), config_dir, &agents, None).unwrap();
            let input = ProvisionInput {
                work_item: Some(item.clone()),
                ..Default::default()
            };
            local(async { provider.provision(input).await }).unwrap().cwd
        };
        assert_eq!(Path::new(&provisioned("")), beside.join("docs"));
        assert_eq!(Path::new(&provisioned("trees")), repo.join("trees/docs"));
    }
}
