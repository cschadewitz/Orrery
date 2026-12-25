//! The directories on the daemon's machine that agents can write, from
//! packages/core/src/hooks/program-location.ts. The roots come from the configuration: the workspace
//! provider's root (`local`), repository and worktree root (`git-worktree`, with the provider's
//! default `<repo>/../<name>-worktrees`) or task directory (`kepler`), and each local agent's
//! `claudeCode.sandbox.writePaths`. The configuration names no additional directories; a caller that
//! knows a session's passes them in.

use orrery_base::node_path::{posix, win32};
use orrery_model::hooks::PathFlavour;
use orrery_model::secrets::SecretRealm;
use orrery_model::{AgentSpecClaudeCodeSandbox, OrreryConfig, WorkspaceProviderConfig};

use super::program_location::HookRefusedRoot;
use super::real_path::HookPathRules;

pub struct HookRefusedRootsOptions<'a> {
    /// The absolute directory of the configuration file; relative roots resolve against it.
    pub config_dir: &'a str,
    /// The task directory a `kepler` workspace was started with, when the caller has one.
    pub kepler_task_dir: Option<&'a str>,
    /// Additional directories of agent sessions, when the caller knows them.
    pub additional_directories: &'a [String],
    /// `KEPLER_TASK_DIR`, as the workspace provider reads it.
    pub env_task_dir: Option<String>,
    pub rules: HookPathRules,
}

impl<'a> HookRefusedRootsOptions<'a> {
    pub fn new(config_dir: &'a str) -> Self {
        HookRefusedRootsOptions {
            config_dir,
            kepler_task_dir: None,
            additional_directories: &[],
            env_task_dir: std::env::var("KEPLER_TASK_DIR").ok(),
            rules: HookPathRules::default(),
        }
    }
}

/// The directories on the daemon's machine that agents under `config` can write.
pub fn hook_refused_roots(config: &OrreryConfig, options: &HookRefusedRootsOptions<'_>) -> Vec<HookRefusedRoot> {
    let local = |host_id: &str| SecretRealm::Hosts(&config.hosts).of(host_id) == "local";
    let root = |source: String, path: &str| HookRefusedRoot {
        source,
        path: options.rules.resolve(&[options.config_dir, path]),
    };
    let mut roots = Vec::new();
    match &config.workspace {
        WorkspaceProviderConfig::Local(workspace) if local(&workspace.host_id) => {
            roots.push(root("workspace.root".into(), workspace.root.as_deref().unwrap_or(".")));
        }
        WorkspaceProviderConfig::GitWorktree(workspace) if local(&workspace.host_id) => {
            let repo = root("workspace.repo".into(), &workspace.repo);
            let beside = worktrees_beside(&repo.path, options.rules.flavour);
            let worktrees = workspace.worktree_root.as_deref().unwrap_or(&beside);
            let worktrees = root("workspace.worktreeRoot".into(), worktrees);
            roots.extend([repo, worktrees]);
        }
        WorkspaceProviderConfig::Kepler(workspace) if local(&workspace.host_id) => {
            let task_dir = options.kepler_task_dir.or(workspace.task_dir.as_deref());
            let task_dir = task_dir.or(options.env_task_dir.as_deref());
            roots.push(root("workspace.taskDir".into(), task_dir.unwrap_or(options.config_dir)));
        }
        WorkspaceProviderConfig::Local(_)
        | WorkspaceProviderConfig::GitWorktree(_)
        | WorkspaceProviderConfig::Kepler(_) => {}
    }
    for (i, agent) in config.agents.iter().enumerate() {
        let sandbox = agent.claude_code.as_ref().and_then(|claude| claude.sandbox.as_ref());
        let Some(AgentSpecClaudeCodeSandbox::ClaudeSandboxRules(sandbox)) = sandbox else {
            continue;
        };
        if !local(&agent.host_id) {
            continue;
        }
        for (j, path) in sandbox.write_paths.iter().flatten().enumerate() {
            roots.push(root(format!("agents[{i}].claudeCode.sandbox.writePaths[{j}]"), path));
        }
    }
    for (i, path) in options.additional_directories.iter().enumerate() {
        roots.push(root(format!("additionalDirectories[{i}]"), path));
    }
    roots
}

fn worktrees_beside(repo: &str, flavour: PathFlavour) -> String {
    match flavour {
        PathFlavour::Win32 => win32::join(&[win32::dirname(repo), &format!("{}-worktrees", win32::basename(repo))]),
        PathFlavour::Posix => posix::join(&[posix::dirname(repo), &format!("{}-worktrees", posix::basename(repo))]),
    }
}
