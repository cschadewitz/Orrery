//! Where a run works, from packages/engine/src/workspace/provider.ts.
//!
//! The provider is asked once per run (child runs inherit the parent's workspace unless a work
//! item asks for its own). Implementations: one local directory (here), a git worktree per work
//! item or per root run (orrery-engine), and Kepler task worktrees (orrery-triggers).

use async_trait::async_trait;
use orrery_base::{ErrorCode, ExecFile, ExecFileError, Json, OrreryError, Result, json};
use orrery_js::regexp;
use orrery_js::regexp::RegExp;
use orrery_js::string::{slice, trim};

use orrery_store::unavailable;

use crate::model::{GitRefAllowance, Request, WorkItem, Workspace};

#[derive(Clone, Debug, Default)]
pub struct ProvisionInput {
    pub run_id: String,
    pub workflow_id: String,
    pub request: Option<Request>,
    pub work_item: Option<WorkItem>,
    pub parent: Option<Workspace>,
    /// A fully qualified branch or tag (`refs/heads/…`, `refs/tags/…`) the run works from (#883):
    /// the provider fetches it from its fetch remote and gives the run its own checkout of it.
    /// Only a provider with `check_ref` takes one, and only a ref its administrator allowed.
    pub git_ref: Option<String>,
    /// The object `check_ref` saw `git_ref` name (a commit, or an annotated tag's tag object). The
    /// provider fetches the ref and refuses when it now names anything else: the ref moved since
    /// it was checked, and the caller must check it again.
    pub git_ref_object: Option<String>,
    /// `git_ref` and the object it must name, when trusted composition allows it for this one run
    /// beyond the administrator's `allowedRefs` (#1852, `DirectAdmissionAuthority.gitRefAllowance`).
    /// Exact, never a pattern, and only together with `git_ref_object` equal to its `object`.
    pub allowed_git_ref: Option<GitRefAllowance>,
    /// The commit a run without a `git_ref` starts from (#2471), as `base_commit()` named it earlier,
    /// instead of what the base branch names now. Only a provider with `base_commit` honours it.
    pub base_commit: Option<String>,
}

/// `GIT_REF`: a git ref a run may name, a fully qualified branch or tag (`refs/heads/…`,
/// `refs/tags/…`), so Git's implicit short-name matching never picks between a branch and a tag.
/// Never a commit id (a commit the repository happens to hold has no provenance from the remote),
/// an option, a revision expression (`a..b`, `@{1}`, `^`, `~`, `:`), or a path a ref cannot be.
/// The provider still checks it with `git check-ref-format`.
pub fn git_ref_pattern() -> &'static RegExp {
    regexp!(
        r"^refs\/(?:heads|tags)\/(?![-/.])(?!.*(?:\.\.|\/\/|@\{|\.lock(?:\/|$)|\/\.|\.$|\/$))[A-Za-z0-9._/+@-]{1,190}$"
    )
}

/// `GIT_OBJECT`: a full git object id, lowercase hex: SHA-1 or SHA-256. Never abbreviated.
pub fn git_object_pattern() -> &'static RegExp {
    regexp!("^[a-f0-9]{40,64}$")
}

/// Whether a per-run ref allowance (#1852) is well formed: a fully qualified ref and a full object id.
pub fn git_ref_allowance_valid(allowance: &GitRefAllowance) -> bool {
    git_ref_pattern().test(&allowance.git_ref) && git_object_pattern().test(&allowance.object)
}

/// Whether the workspace administrator's `allowedRefs` (#883) admit `git_ref`: a pattern is a fully
/// qualified ref, matched exactly, or a prefix ending in `/*`, matching every ref under it.
/// No patterns admit nothing, so a `runs.admit` grant alone never selects a ref.
///
/// `allowance` (#1852) also admits its own ref, exactly, never as a pattern. It names an object
/// too: whoever provisions from it must also require that object (`ProvisionInput::allowed_git_ref`).
pub fn ref_allowed(git_ref: &str, patterns: &[String], allowance: Option<&GitRefAllowance>) -> bool {
    if allowance.is_some_and(|allowance| git_ref_allowance_valid(allowance) && git_ref == allowance.git_ref) {
        return true;
    }
    patterns.iter().any(|pattern| {
        if pattern.ends_with("/*") {
            git_ref.starts_with(&pattern[..pattern.len() - 1])
        } else {
            git_ref == pattern
        }
    })
}

/// `gitRefRefusal`.
pub fn git_ref_refusal(git_ref: &str, why: &str) -> OrreryError {
    let shown = slice(git_ref, 0, Some(200));
    OrreryError::new(
        ErrorCode::NotSupported,
        format!("git ref '{shown}' cannot be used: {why}"),
    )
    .with_details(json!({ "gitRef": shown }))
}

/// `gitRefMoved`: the refusal for a ref that no longer names the object it was admitted with
/// (#956), marked `moved`, so an admission can report it as final (`GIT_REF_MOVED`) rather than as
/// an incomplete admission to reconcile.
pub fn git_ref_moved(git_ref: &str, why: &str) -> OrreryError {
    let refusal = git_ref_refusal(git_ref, why);
    let mut details = refusal.details().cloned().unwrap_or_default();
    details.insert("moved".into(), Json::Bool(true));
    refusal.with_details(details)
}

pub fn is_git_ref_moved(error: &OrreryError) -> bool {
    error.is(ErrorCode::NotSupported) && error.detail("moved") == Some(&Json::Bool(true))
}

/// `baseBranchMissing`: the refusal where the workspace's base branch names no commit in its
/// repository (#2673).
pub fn base_branch_missing(branch: &str) -> OrreryError {
    let name = slice(branch, 0, Some(200));
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!(
            "The workspace's base branch '{name}' was not found in its repository, so no run can get a checkout. \
             Set workspace.baseBranch to a branch the repository has."
        ),
    )
    .with_details(json!({ "path": "workspace.baseBranch", "baseBranch": name }))
}

pub fn is_base_branch_missing(error: &OrreryError) -> bool {
    error.is(ErrorCode::ConfigInvalid) && error.detail("baseBranch").is_some()
}

/// What a fork step's own checkout is made from (#1140).
#[derive(Clone, Debug)]
pub struct ForkWorkspaceInput {
    /// The run's workspace, which the fork's checkout starts from (its committed state).
    pub base: Workspace,
    pub run_id: String,
    /// The fork step: its checkout and branch are named after it, one per attempt.
    pub step_run_id: String,
}

/// Decides where a run's agents work. The methods that return an `Option` are optional ones.
#[async_trait(?Send)]
pub trait WorkspaceProvider {
    fn name(&self) -> &str;
    async fn provision(&self, input: ProvisionInput) -> Result<Workspace>;

    /// Side-effect-free check, before a run naming `git_ref` is admitted, that this provider can
    /// give it a checkout of that ref (#883). Gives the object the ref names now, which
    /// provisioning is then bound to (`ProvisionInput::git_ref_object`). `None`: every ref is refused.
    /// The ref is allowed when it is exactly the ref of `allowed`. The check only looks the ref up;
    /// the object it resolves to is the caller's to compare with the allowance's, and provisioning
    /// refuses the allowance with any other pin.
    async fn check_ref(&self, _git_ref: &str, _allowed: Option<&GitRefAllowance>) -> Option<Result<String>> {
        None
    }
    /// The commit a root run's own checkout would start from now (#2471), without changing anything.
    /// Refuses when root runs get no checkout of their own, and with `base_branch_missing` when the
    /// base branch is not there (#2673), which a launch is then refused with. `None`: they never do.
    async fn base_commit(&self) -> Option<Result<String>> {
        None
    }
    /// A checkout of its own for a step that forks an earlier step's agent session (#1140), made
    /// from `base` as it is now, so the fork and the session it branched never write the same files.
    /// `None`: a fork step is refused with `NOT_SUPPORTED`.
    async fn fork_workspace(&self, _input: ForkWorkspaceInput) -> Option<Result<Workspace>> {
        None
    }
    /// Recheck owned registration before attaching execution; never repairs or cleans up. Asked only
    /// for a workspace with `root_provisioning`, so a provider that makes those checks them.
    async fn validate(&self, _workspace: &Workspace) -> Result<()> {
        Err(unavailable())
    }
    /// Cleanup (e.g. remove worktree) - never called automatically.
    async fn release(&self, _workspace: &Workspace) -> Result<()> {
        Ok(())
    }
}

/// Branch prefix shared with the git worktree provider, so a work item's branch has one name
/// whichever provider made it.
pub const WORK_ITEM_BRANCH_PREFIX: &str = "orrery/";

/// Runs work in one shared directory. When that directory is a git checkout and the run
/// is for a work item, the provider checks out `orrery/<slug>` (creating it from the current
/// HEAD if needed) so the branch an agent commits to is Orrery's choice, not a side effect of
/// the previous run, and records the branch it replaced as `previousBranch` (#139). The
/// previous branch is not restored: `release` is never called by the orchestrator.
pub struct LocalWorkspaceProvider {
    cwd: String,
    host_id: String,
}

impl LocalWorkspaceProvider {
    pub fn new(cwd: impl Into<String>) -> Self {
        Self::on_host(cwd, "local")
    }

    pub fn on_host(cwd: impl Into<String>, host_id: impl Into<String>) -> Self {
        LocalWorkspaceProvider {
            cwd: cwd.into(),
            host_id: host_id.into(),
        }
    }
}

/// What git printed, trimmed: standard output, or standard error when it failed.
async fn git(cwd: &str, args: &[&str]) -> Result<String, String> {
    match ExecFile::new("git", args.iter().copied()).cwd(cwd).run().await {
        Ok(output) => Ok(trim(&output.stdout).to_owned()),
        Err(error) => {
            let printed = error.downcast_ref::<ExecFileError>().map(|error| &*error.output.stderr);
            Err(trim(printed.unwrap_or(error.message())).to_owned())
        }
    }
}

#[async_trait(?Send)]
impl WorkspaceProvider for LocalWorkspaceProvider {
    fn name(&self) -> &str {
        "local"
    }

    async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        let base = input.parent.unwrap_or_else(|| Workspace {
            provider: Some("local".to_owned()),
            ..Workspace::new(self.host_id.clone(), self.cwd.clone())
        });
        let Some(item) = input.work_item else { return Ok(base) };
        let cwd = &base.cwd;
        if git(cwd, &["rev-parse", "--is-inside-work-tree"]).await.is_err() {
            return Ok(base);
        }
        let branch = format!("{WORK_ITEM_BRANCH_PREFIX}{}", item.slug);
        let current = match git(cwd, &["symbolic-ref", "--short", "-q", "HEAD"]).await {
            Ok(head) if !head.is_empty() => head,
            // A detached HEAD is recorded as the commit it points at.
            _ => git(cwd, &["rev-parse", "HEAD"]).await.unwrap_or_default(),
        };
        if current == branch {
            return Ok(Workspace {
                branch: Some(branch),
                ..base
            });
        }
        let own_ref = format!("refs/heads/{branch}");
        let exists = git(cwd, &["rev-parse", "--verify", "--quiet", &own_ref]).await.is_ok();
        let args = if exists {
            vec!["checkout", &branch]
        } else {
            vec!["checkout", "-b", &branch]
        };
        if let Err(error) = git(cwd, &args).await {
            return Err(
                OrreryError::new(ErrorCode::Internal, format!("git checkout of {branch} failed: {error}"))
                    .with_details(json!({ "cwd": cwd, "cmd": format!("git {}", args.join(" ")) })),
            );
        }
        let previous_branch = (!current.is_empty()).then_some(current).or(base.previous_branch);
        Ok(Workspace {
            branch: Some(branch),
            previous_branch,
            ..base
        })
    }
}

#[cfg(test)]
mod tests;
