//! One git worktree and branch per work item, created on the agent's host via `git worktree add`.
//! Works for remote hosts too because it only uses `AgentHost::exec`. From
//! packages/engine/src/workspace/git-worktree.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::{AgentHost, ExecOptions, ExecResult, shell_quote};
use orrery_js::regexp;
use orrery_js::string::trim;
use orrery_run::model::{GitRefAllowance, Workspace};
use orrery_run::workspace::{
    ForkWorkspaceInput, ProvisionInput, WORK_ITEM_BRANCH_PREFIX, WorkspaceProvider, git_ref_refusal,
};

use super::owned_root_worktree::OwnedRootWorktree;

#[derive(Clone)]
pub struct GitWorktreeProviderOptions {
    pub host: Rc<dyn AgentHost>,
    /// Path of the main checkout on the host.
    pub repo: String,
    /// Directory under which worktrees are created. Defaults to `<repo>/../<repo-name>-worktrees`.
    pub worktree_root: Option<String>,
    pub base_branch: Option<String>,
    pub branch_prefix: Option<String>,
    pub isolate_roots: bool,
    /// The git remote a run's named ref is fetched from (#883). Default `origin`.
    pub fetch_remote: Option<String>,
    /// The refs a delegated run may name (#883): fully qualified refs, or prefixes ending in `/*`.
    /// Empty, every ref is refused.
    pub allowed_refs: Vec<String>,
    /// Deadline for each remote Git operation a ref needs. Default 30s to list, 120s to fetch.
    pub remote_timeout_ms: Option<i64>,
}

impl GitWorktreeProviderOptions {
    pub fn new(host: Rc<dyn AgentHost>, repo: impl Into<String>) -> Self {
        GitWorktreeProviderOptions {
            host,
            repo: repo.into(),
            worktree_root: None,
            base_branch: None,
            branch_prefix: None,
            isolate_roots: false,
            fetch_remote: None,
            allowed_refs: Vec::new(),
            remote_timeout_ms: None,
        }
    }
}

pub struct GitWorktreeProvider(OwnedRootWorktree);

impl GitWorktreeProvider {
    pub const NAME: &str = "git-worktree";

    pub fn new(options: GitWorktreeProviderOptions) -> Self {
        GitWorktreeProvider(OwnedRootWorktree::new(options))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn with_roots(roots: OwnedRootWorktree) -> Self {
        GitWorktreeProvider(roots)
    }

    fn options(&self) -> &GitWorktreeProviderOptions {
        self.0.options()
    }

    fn worktree_root(&self) -> String {
        let options = self.options();
        options.worktree_root.clone().unwrap_or_else(|| {
            let name = options
                .repo
                .split(['\\', '/'])
                .rfind(|part| !part.is_empty())
                .unwrap_or("repo");
            options
                .host
                .join_path(&[&options.repo, "..", &format!("{name}-worktrees")])
        })
    }

    fn branch(&self, name: &str) -> String {
        let prefix = self.options().branch_prefix.as_deref();
        format!("{}{name}", prefix.unwrap_or(WORK_ITEM_BRANCH_PREFIX))
    }

    fn workspace(&self, cwd: String, branch: Option<String>) -> Workspace {
        let options = self.options();
        Workspace {
            repo: Some(options.repo.clone()),
            branch,
            provider: Some(Self::NAME.to_owned()),
            ..Workspace::new(options.host.id().to_owned(), cwd)
        }
    }

    async fn exec(&self, command: &str, cwd: &str) -> Result<ExecResult> {
        let options = ExecOptions {
            cwd: Some(cwd.to_owned()),
            ..Default::default()
        };
        self.options().host.exec(command, options).await
    }

    async fn worktree_add(&self, command: String, dir: &str) -> Result<()> {
        let added = self.exec(&command, &self.options().repo).await?;
        if added.code == Some(0) {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::Internal,
            format!("git worktree add failed: {}", trim(&added.stderr)),
        )
        .with_details(json!({ "cmd": command, "dir": dir })))
    }

    /// A fork step's own worktree (#1140): `<worktreeRoot>/forks/<stepRunId>` on a new branch
    /// `<branchPrefix>forks/<stepRunId>`, from the commit the run's workspace has checked out now.
    /// Uncommitted changes in the run's workspace are not carried over. An attempt that was
    /// interrupted finds its own worktree again; anything else already at that path is refused.
    async fn fork(&self, input: ForkWorkspaceInput) -> Result<Workspace> {
        let host = &self.options().host;
        let base = &input.base;
        let step_run_id = &input.step_run_id;
        if !regexp!("^[A-Za-z0-9_-]{1,128}$").test(step_run_id) {
            return Err(
                OrreryError::new(ErrorCode::Internal, "a fork's step run id cannot name a worktree")
                    .with_details(json!({ "stepRunId": step_run_id })),
            );
        }
        if base.host_id != host.id() {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!("a fork's worktree is made on host {}, not {}", host.id(), base.host_id),
            )
            .with_details(json!({ "hostId": base.host_id })));
        }
        let root = self.worktree_root();
        let dir = host.join_path(&[&root, "forks", step_run_id]);
        let branch = self.branch(&format!("forks/{step_run_id}"));
        let workspace = self.workspace(dir.clone(), Some(branch.clone()));
        if host.fs().exists(&dir).await? {
            let on = self.exec("git symbolic-ref --short -q HEAD", &dir).await?;
            if on.code == Some(0) && trim(&on.stdout) == branch {
                return Ok(workspace);
            }
            return Err(OrreryError::new(
                ErrorCode::RunState,
                format!("a fork's worktree path is taken by something Orrery did not make for it: {dir}"),
            )
            .with_details(json!({ "dir": dir })));
        }
        let head = self.exec("git rev-parse --verify HEAD^{commit}", &base.cwd).await?;
        let commit = trim(&head.stdout);
        if head.code != Some(0) || !regexp!("^[0-9a-f]{40,64}$").test(commit) {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "the run's workspace has no commit checked out to fork from",
            )
            .with_details(json!({ "cwd": base.cwd })));
        }
        host.fs().mkdirp(&host.join_path(&[&root, "forks"])).await?;
        let command = format!(
            "git worktree add -b {} {} {}",
            shell_quote(&branch),
            shell_quote(&dir),
            shell_quote(commit)
        );
        self.worktree_add(command, &dir).await?;
        Ok(workspace)
    }
}

#[async_trait(?Send)]
impl WorkspaceProvider for GitWorktreeProvider {
    fn name(&self) -> &str {
        Self::NAME
    }

    /// Only an owned root (`isolateRoots`) takes a named ref: each such run gets its own checkout.
    async fn check_ref(&self, git_ref: &str, allowed: Option<&GitRefAllowance>) -> Option<Result<String>> {
        if !self.options().isolate_roots {
            return Some(Err(git_ref_refusal(
                git_ref,
                "the remote's workspace gives runs their own checkout only with isolateRoots",
            )));
        }
        Some(self.0.check_ref(git_ref, allowed).await)
    }

    async fn base_commit(&self) -> Option<Result<String>> {
        Some(self.0.base_commit().await)
    }

    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        let options = self.options();
        // An empty ref is no ref, as in the TypeScript.
        if let Some(git_ref) = input.git_ref.as_deref().filter(|git_ref| !git_ref.is_empty())
            && (input.work_item.is_some() || input.parent.is_some() || !options.isolate_roots)
        {
            return Err(git_ref_refusal(
                git_ref,
                "only a root run of an isolateRoots workspace takes a ref",
            ));
        }
        let Some(item) = &input.work_item else {
            // Runs without a work item (e.g. the program run itself) work in the main checkout.
            return match input.parent {
                Some(parent) => Ok(parent),
                None if options.isolate_roots => self.0.provision(input).await,
                None => Ok(self.workspace(options.repo.clone(), None)),
            };
        };
        let host = &options.host;
        let branch = self.branch(&item.slug);
        let root = self.worktree_root();
        let dir = host.join_path(&[&root, &item.slug]);
        let workspace = self.workspace(dir.clone(), Some(branch.clone()));
        if host.fs().exists(&dir).await? {
            return Ok(workspace);
        }
        host.fs().mkdirp(&root).await?;
        let base = options.base_branch.as_deref().unwrap_or("main");
        let (quoted_dir, quoted_branch) = (shell_quote(&dir), shell_quote(&branch));
        let exists = format!("git rev-parse --verify --quiet refs/heads/{quoted_branch}");
        let command = if self.exec(&exists, &options.repo).await?.code == Some(0) {
            format!("git worktree add {quoted_dir} {quoted_branch}")
        } else {
            format!("git worktree add -b {quoted_branch} {quoted_dir} {}", shell_quote(base))
        };
        self.worktree_add(command, &dir).await?;
        Ok(workspace)
    }

    async fn fork_workspace(&self, input: ForkWorkspaceInput) -> Option<Result<Workspace>> {
        Some(self.fork(input).await)
    }

    async fn validate(&self, workspace: &Workspace) -> Result<()> {
        if workspace.root_provisioning.is_some() {
            self.0.validate(workspace).await?;
        }
        Ok(())
    }

    async fn release(&self, workspace: &Workspace) -> Result<()> {
        if workspace.root_provisioning.is_some() {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "Owned root worktrees require explicit reconciliation; automatic removal is refused",
            ));
        }
        let repo = workspace.repo.as_deref().filter(|repo| !repo.is_empty());
        let Some(repo) = repo.filter(|_| workspace.provider.as_deref() == Some(Self::NAME)) else {
            return Ok(());
        };
        let command = format!("git worktree remove --force {}", shell_quote(&workspace.cwd));
        self.exec(&command, repo).await?;
        Ok(())
    }
}
