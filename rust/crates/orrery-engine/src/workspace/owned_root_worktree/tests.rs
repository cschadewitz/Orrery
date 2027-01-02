//! packages/engine/test/owned-root-worktree.test.ts.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;
use std::process::Command;

use async_trait::async_trait;
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, ExecOptions, ExecResult, HostFileSystem, HostSpec, LocalHost,
    ReadBytesOptions, SpawnAgentOptions, SshHost, WriteBytesSource,
};
use orrery_run::model::WorkItem;
use orrery_run::workspace::WorkspaceProvider as _;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use super::*;
use crate::workspace::GitWorktreeProvider;

struct Host {
    spec: HostSpec,
    /// Whether it stands for Orrery's own host for this machine, or one over SSH.
    own: bool,
}

impl Host {
    fn new(id: &str, r#type: &str) -> Rc<Self> {
        let id = id.to_owned();
        let spec = match r#type {
            "local" => LocalHost::new(id).into(),
            _ => SshHost::new(id, "host.invalid".to_owned()).into(),
        };
        Rc::new(Host { spec, own: true })
    }
}

struct Files;

#[async_trait(?Send)]
impl HostFileSystem for Files {
    async fn read_file(&self, _: &str) -> Result<String> {
        unreachable!()
    }
    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        unreachable!()
    }
    async fn write_file(&self, _: &str, _: &str) -> Result<()> {
        unreachable!()
    }
    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        unreachable!()
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(Path::new(path).exists())
    }
    async fn exists_many(&self, _: &[String]) -> Result<Vec<bool>> {
        unreachable!()
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        fs::create_dir_all(path).node("mkdir", path)
    }
}

#[async_trait(?Send)]
impl AgentHost for Host {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        Rc::new(Files)
    }
    fn is_local_host(&self) -> bool {
        self.own && self.spec.r#type() == "local"
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!()
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        assert_eq!(self.spec.r#type(), "local", "{command} ran on a remote host");
        let output = Command::new("sh")
            .args(["-c", command])
            .current_dir(options.cwd.unwrap())
            .output()
            .unwrap();
        Ok(ExecResult {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        })
    }
    fn join_path(&self, parts: &[&str]) -> String {
        join(parts)
    }
}

fn git(cwd: &str, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

const AUTHOR: [&str; 4] = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"];

fn commit(repo: &str) {
    let message = run_id();
    git(
        repo,
        &[&AUTHOR[..], &["commit", "--allow-empty", "-qm", &message]].concat(),
    );
}

/// `run_${randomUUID()}`.
fn run_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("run_{n:08x}-0000-4000-8000-{:012x}", std::process::id())
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap()
}

fn missing(path: &str) -> bool {
    !Path::new(path).exists()
}

struct Fixture {
    _dir: TempWorkspace,
    dir: String,
    repo: String,
    trees: String,
    options: GitWorktreeProviderOptions,
    provider: GitWorktreeProvider,
    input: ProvisionInput,
    receipt: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempWorkspace::new();
        let dir = temp.path().to_str().unwrap().to_owned();
        let (repo, trees) = (join(&[&dir, "repo"]), join(&[&dir, "trees"]));
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        commit(&repo);
        let host = Host::new("local", "local");
        let options = GitWorktreeProviderOptions {
            worktree_root: Some(trees.clone()),
            isolate_roots: true,
            ..GitWorktreeProviderOptions::new(host, repo.clone())
        };
        let input = input();
        // rename-keep: persisted name kept on purpose
        let receipt = join(&[&repo, ".git", "orca-root-workspaces", &format!("{}.json", input.run_id)]);
        Fixture {
            _dir: temp,
            dir,
            repo,
            trees,
            provider: GitWorktreeProvider::new(options.clone()),
            options,
            input,
            receipt,
        }
    }

    fn path(&self, parts: &[&str]) -> String {
        join(&[&[&*self.dir][..], parts].concat())
    }

    /// A provider that calls `before` ahead of each effect.
    fn watched(&self, before: impl Fn(Effect<'_>) -> Result<()> + 'static) -> GitWorktreeProvider {
        GitWorktreeProvider::with_roots(OwnedRootWorktree::watched(self.options.clone(), before))
    }

    fn again(&self) -> GitWorktreeProvider {
        GitWorktreeProvider::new(self.options.clone())
    }

    fn worktrees(&self) -> String {
        git(&self.repo, &["worktree", "list", "--porcelain"])
    }

    /// Whether any run has a receipt.
    fn has_receipts(&self) -> bool {
        // rename-keep: persisted name kept on purpose
        !missing(&join(&[&self.repo, ".git", "orca-root-workspaces"]))
    }
}

fn input() -> ProvisionInput {
    ProvisionInput {
        run_id: run_id(),
        workflow_id: "test".to_owned(),
        ..Default::default()
    }
}

fn injected(what: &str) -> Result<()> {
    Err(OrreryError::plain(format!("injected {what}")))
}

#[test]
fn isolates_concurrent_roots_by_reserved_identity_and_retains_dirty_owned_work_on_reuse() {
    local(async {
        let f = Fixture::new();
        let (a, b) = tokio::try_join!(f.provider.provision(f.input.clone()), f.provider.provision(input())).unwrap();
        assert_ne!(a.cwd, b.cwd);
        assert_ne!(a.branch, b.branch);
        let partial = join(&[&a.cwd, "partial.txt"]);
        fs::write(&partial, "keep me").unwrap();
        assert_eq!(f.again().provision(f.input.clone()).await.unwrap(), a);
        assert_eq!(read(&partial), "keep me");
        assert!(f.provider.release(&a).await.unwrap_err().is(ErrorCode::RunState));
        assert_eq!(git(&f.repo, &["branch", "--show-current"]), "main");
    });
}

#[test]
fn preserves_default_roots_child_inheritance_and_work_item_branches() {
    local(async {
        let f = Fixture::new();
        let shared = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            isolate_roots: false,
            ..f.options.clone()
        });
        assert_eq!(shared.provision(f.input.clone()).await.unwrap().cwd, f.repo);
        let parent = f.provider.provision(f.input.clone()).await.unwrap();
        let child = ProvisionInput {
            parent: Some(parent.clone()),
            ..f.input.clone()
        };
        assert_eq!(f.provider.provision(child).await.unwrap(), parent);
        let [id, request_id, slug, title] = ["wi_1", "req_1", "existing-item", "t"].map(str::to_owned);
        let at = "2026-01-01T00:00:00.000Z".to_owned();
        let item = ProvisionInput {
            work_item: Some(WorkItem::new(id, request_id, slug, title, at.clone(), at)),
            ..f.input.clone()
        };
        let made = f.provider.provision(item.clone()).await.unwrap();
        assert_eq!(made.branch.as_deref(), Some("orrery/existing-item"));
        assert_eq!(made.root_provisioning, None);
        assert_eq!(made.cwd, join(&[&f.trees, "existing-item"]));
        assert_eq!(git(&made.cwd, &["branch", "--show-current"]), "orrery/existing-item");
        // The worktree is there: the same item gets it again, and only it can be released.
        assert_eq!(f.provider.provision(item).await.unwrap(), made);
        f.provider.release(&made).await.unwrap();
        assert!(missing(&made.cwd));
    });
}

#[test]
fn freezes_the_base_in_the_durable_receipt_before_worktree_add() {
    local(async {
        let f = Fixture::new();
        let base = git(&f.repo, &["rev-parse", "HEAD"]);
        let provider = f.watched({
            let (repo, trees, receipt, base) = (f.repo.clone(), f.trees.clone(), f.receipt.clone(), base.clone());
            move |effect| {
                if effect == Effect::Mkdir(&trees) {
                    let receipt: Value = json::parse(&read(&receipt)).unwrap();
                    assert_eq!(receipt["baseCommit"], json!(base));
                    commit(&repo);
                }
                Ok(())
            }
        });
        let workspace = provider.provision(f.input.clone()).await.unwrap();
        assert_eq!(git(&workspace.cwd, &["rev-parse", "HEAD"]), base);
        assert_ne!(git(&f.repo, &["rev-parse", "HEAD"]), base);
    });
}

#[test]
fn writes_the_receipt_the_typescript_reads() {
    local(async {
        let f = Fixture::new();
        let workspace = f.provider.provision(f.input.clone()).await.unwrap();
        let (run, base) = (&f.input.run_id, git(&f.repo, &["rev-parse", "main"]));
        assert_eq!(
            read(&f.receipt),
            format!(
                "{{\"version\":1,\"runId\":\"{run}\",\"repo\":\"{0}\",\"commonDir\":\"{0}/.git\",\"baseCommit\":\"{base}\",\
                 \"branch\":\"orrery/roots/{run}\",\"path\":\"{1}/{run}\"}}\n",
                f.repo, f.trees
            )
        );
        assert_eq!(
            read(&format!("{}.ready", f.receipt)),
            format!("{{\"gitDir\":\"{}/.git/worktrees/{run}\"}}\n", f.repo)
        );
        let mode = |path: &str| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&f.receipt), mode(dirname(&f.receipt))), (0o600, 0o700));
        assert_eq!(
            serde_json::to_value(&workspace).unwrap(),
            json!({
                "hostId": "local", "cwd": format!("{}/{run}", f.trees), "repo": f.repo,
                "branch": format!("orrery/roots/{run}"), "provider": "git-worktree",
                "rootProvisioning": { "runId": run, "baseCommit": base },
            })
        );
        // A receipt with a field nobody wrote, or an explicit null, is not this daemon's.
        let good = read(&f.receipt);
        for bad in [
            good.replace("\"version\":1", "\"version\":2"),
            good.replace('}', ",\"extra\":1}"),
            good.replace('}', ",\"ref\":null}"),
            good[..40].to_owned(),
        ] {
            fs::write(&f.receipt, bad).unwrap();
            f.provider.validate(&workspace).await.unwrap_err();
        }
        fs::write(&f.receipt, good).unwrap();
        f.provider.validate(&workspace).await.unwrap();
    });
}

#[test]
fn retains_pending_evidence_and_refuses_to_repeat_git_after_a_failure_before_or_after_add() {
    for before_add in [true, false] {
        local(async move {
            let f = Fixture::new();
            let provider = f.watched({
                let (trees, ready) = (f.trees.clone(), format!("{}.ready", f.receipt));
                move |effect| match effect {
                    Effect::Mkdir(path) if before_add && path == trees => injected("before add"),
                    Effect::Open(path) if !before_add && path == ready => injected("after add"),
                    _ => Ok(()),
                }
            });
            let error = provider.provision(f.input.clone()).await.unwrap_err();
            assert!(error.message().starts_with("injected"), "{error}");
            let (before, receipt) = (f.worktrees(), read(&f.receipt));
            assert_eq!(before.contains(&f.input.run_id), !before_add);
            f.again().provision(f.input.clone()).await.unwrap_err();
            assert_eq!(read(&f.receipt), receipt);
            assert_eq!(f.worktrees(), before);
        });
    }
}

#[test]
fn retains_evidence_before_git_when_a_sync_fails() {
    for parent in [true, false] {
        local(async move {
            let f = Fixture::new();
            let before = f.worktrees();
            let target = if parent {
                join(&[&f.repo, ".git"])
            } else {
                f.receipt.clone()
            };
            let provider = f.watched(move |effect| {
                if effect == Effect::Sync(&target) {
                    return injected("sync failure");
                }
                Ok(())
            });
            let error = provider.provision(f.input.clone()).await.unwrap_err();
            assert_eq!(error.message(), "injected sync failure");
            assert!(read(&f.receipt).contains(&f.input.run_id));
            assert_eq!(f.worktrees(), before);
            let branch = format!("refs/heads/orrery/roots/{}", f.input.run_id);
            assert_eq!(git(&f.repo, &["for-each-ref", "--format=%(refname)", &branch]), "");
            assert!(missing(&join(&[&f.trees, &f.input.run_id])));
            f.provider.provision(f.input.clone()).await.unwrap_err();
            assert_eq!(f.worktrees(), before);
        });
    }
}

#[test]
fn syncs_the_receipt_and_its_directory_and_parent_before_the_first_git_mutation() {
    local(async {
        let f = Fixture::new();
        let git_dir = join(&[&f.repo, ".git"]);
        let expected = [f.receipt.clone(), dirname(&f.receipt).to_owned(), git_dir];
        let (synced, checked) = (Rc::new(RefCell::new(Vec::new())), Rc::new(std::cell::Cell::new(false)));
        let provider = f.watched({
            let (repo, trees, run, checked) =
                (f.repo.clone(), f.trees.clone(), f.input.run_id.clone(), checked.clone());
            move |effect| {
                match effect {
                    Effect::Sync(path) => synced.borrow_mut().push(path.to_owned()),
                    Effect::Mkdir(path) if path == trees => {
                        assert_eq!(*synced.borrow(), expected);
                        assert!(!git(&repo, &["worktree", "list", "--porcelain"]).contains(&run));
                        checked.set(true);
                    }
                    _ => {}
                }
                Ok(())
            }
        });
        provider.provision(f.input.clone()).await.unwrap();
        assert!(checked.get());
    });
}

#[test]
fn refuses_what_it_does_not_own_at_its_path_or_branch_without_cleanup() {
    for kind in ["directory", "dirty-worktree", "symlink", "branch"] {
        local(async move {
            let f = Fixture::new();
            let path = join(&[&f.trees, &f.input.run_id]);
            let branch = format!("orrery/roots/{}", f.input.run_id);
            fs::create_dir(&f.trees).unwrap();
            match kind {
                "directory" => fs::create_dir(&path).unwrap(),
                "symlink" => symlink(&f.repo, &path).unwrap(),
                "branch" => _ = git(&f.repo, &["branch", &branch]),
                _ => {
                    git(&f.repo, &["worktree", "add", "-qb", &branch, &path]);
                    fs::write(join(&[&path, "partial"]), "unowned").unwrap();
                }
            }
            let before = f.worktrees();
            f.provider.provision(f.input.clone()).await.unwrap_err();
            assert_eq!(f.worktrees(), before);
            assert!(missing(&f.receipt), "{kind}");
            if kind == "dirty-worktree" {
                assert_eq!(read(&join(&[&path, "partial"])), "unowned");
            }
        });
    }
}

#[test]
fn refuses_a_workspace_that_changed_on_reuse() {
    for kind in ["branch", "base", "registration", "repository", "symlink", "receipt"] {
        local(async move {
            let f = Fixture::new();
            let workspace = f.provider.provision(f.input.clone()).await.unwrap();
            f.provider.validate(&workspace).await.unwrap();
            let (cwd, branch) = (&*workspace.cwd, workspace.branch.as_deref().unwrap());
            match kind {
                "branch" => _ = git(cwd, &["checkout", "-qb", "wrong"]),
                "base" => {
                    git(cwd, &["checkout", "-q", "--orphan", "unrelated"]);
                    commit(cwd);
                    git(cwd, &["branch", "-f", branch, "HEAD"]);
                    git(cwd, &["checkout", "-q", branch]);
                }
                "registration" => {
                    let git_dir = git(cwd, &["rev-parse", "--absolute-git-dir"]);
                    fs::write(join(&[&git_dir, "gitdir"]), f.path(&["wrong", ".git"])).unwrap();
                }
                "repository" => {
                    fs::rename(join(&[cwd, ".git"]), join(&[cwd, ".git.saved"])).unwrap();
                    git(cwd, &["init", "-q", "-b", branch]);
                    commit(cwd);
                }
                "symlink" => {
                    let saved = format!("{cwd}-saved");
                    fs::rename(cwd, &saved).unwrap();
                    symlink(&saved, cwd).unwrap();
                }
                _ => {
                    let mut receipt = json::parse(&read(&f.receipt)).unwrap();
                    receipt["runId"] = json!(run_id());
                    fs::write(&f.receipt, json::stringify(&receipt)).unwrap();
                }
            }
            assert!(f.provider.validate(&workspace).await.is_err(), "{kind}");
        });
    }
}

#[test]
fn says_when_the_base_branch_is_not_in_the_repository_and_not_when_there_is_no_repository() {
    local(async {
        let f = Fixture::new();
        let provider = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            base_branch: Some("mian".to_owned()),
            ..f.options.clone()
        });
        let missing = |error: OrreryError| {
            assert!(error.is(ErrorCode::ConfigInvalid), "{error:?}");
            assert_eq!(error.detail("baseBranch"), Some(&json!("mian")));
        };
        missing(provider.base_commit().await.unwrap().unwrap_err());
        missing(provider.provision(f.input.clone()).await.unwrap_err());
        fs::remove_dir_all(Path::new(&f.repo).join(".git")).unwrap();
        let error = provider.base_commit().await.unwrap().unwrap_err();
        assert!(!error.is(ErrorCode::ConfigInvalid), "{error:?}");
    });
}

#[test]
fn refuses_traversal_identities_and_symlinked_configured_parents_before_effects() {
    local(async {
        let f = Fixture::new();
        let outside = ProvisionInput {
            run_id: "../../outside".to_owned(),
            ..f.input.clone()
        };
        f.provider.provision(outside).await.unwrap_err();
        symlink(&f.repo, &f.trees).unwrap();
        f.provider.provision(f.input.clone()).await.unwrap_err();
        assert!(missing(&f.receipt));
    });
}

#[test]
fn refuses_remote_opt_in_roots_rather_than_falling_back_to_the_shared_checkout() {
    local(async {
        let f = Fixture::new();
        let provider = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            host: Host::new("remote", "ssh"),
            ..f.options.clone()
        });
        let error = provider.provision(f.input.clone()).await.unwrap_err();
        assert!(error.is(ErrorCode::RunState));
        assert!(missing(&f.receipt));
    });
}

/// TypeScript asks `host instanceof LocalHost`: the host of a plugin is none, whatever its spec says.
#[test]
fn refuses_a_host_that_only_says_that_it_is_this_machine() {
    local(async {
        let f = Fixture::new();
        let spec = LocalHost::new("local".to_owned()).into();
        let provider = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            host: Rc::new(Host { spec, own: false }),
            ..f.options.clone()
        });
        let error = provider.provision(f.input.clone()).await.unwrap_err();
        assert!(error.is(ErrorCode::RunState));
        assert!(missing(&f.receipt));
    });
}

/// A repository whose `origin` is a bare repository with a `feature` branch ahead of `main`,
/// and whose administrator allows `allowed_refs` only.
struct RefFixture {
    f: Fixture,
    work: String,
    feature: String,
}

impl RefFixture {
    fn new(allowed_refs: &[&str]) -> Self {
        let mut f = Fixture::new();
        let (upstream, work) = (f.path(&["upstream.git"]), f.path(&["upstream-work"]));
        git(&f.dir, &["clone", "-q", "--bare", &f.repo, &upstream]);
        git(&f.dir, &["clone", "-q", &upstream, &work]);
        git(&work, &["checkout", "-q", "-b", "feature"]);
        commit(&work);
        git(&work, &["push", "-q", "origin", "feature"]);
        git(&f.repo, &["remote", "add", "origin", &upstream]);
        f.options.allowed_refs = allowed_refs.iter().map(ToString::to_string).collect();
        f.provider = f.again();
        let feature = git(&work, &["rev-parse", "HEAD"]);
        RefFixture { f, work, feature }
    }

    async fn check(&self, git_ref: &str) -> Result<String> {
        self.f.provider.check_ref(git_ref, None).await.unwrap()
    }

    fn input(&self, git_ref: &str, object: Option<&str>) -> ProvisionInput {
        ProvisionInput {
            git_ref: Some(git_ref.to_owned()),
            git_ref_object: object.map(ToOwned::to_owned),
            ..self.f.input.clone()
        }
    }

    async fn provision(&self, git_ref: &str, object: Option<&str>) -> Result<Workspace> {
        self.f.provider.provision(self.input(git_ref, object)).await
    }
}

const FEATURE: &str = "refs/heads/feature";

fn refused(result: Result<impl std::fmt::Debug>, why: &str) {
    let error = result.unwrap_err();
    assert!(error.message().contains(why), "{error} does not say {why:?}");
}

#[test]
fn checks_out_an_allowed_ref_into_a_runs_own_root_running_no_hook() {
    local(async {
        let r = RefFixture::new(&[FEATURE]);
        let f = &r.f;
        // Shared repository state the fetch must leave alone: stale remote-tracking refs (which the
        // configured refspec would update, and pruning would delete) and FETCH_HEAD.
        let main = git(&f.repo, &["rev-parse", "main"]);
        git(&f.repo, &["update-ref", "refs/remotes/origin/feature", &main]);
        git(&f.repo, &["update-ref", "refs/remotes/origin/gone", &main]);
        git(&f.repo, &["config", "fetch.prune", "true"]);
        git(&f.repo, &["config", "gc.auto", "1"]);
        let shared = || {
            let format = "--format=%(refname) %(objectname)";
            git(&f.repo, &["for-each-ref", format, "--exclude=refs/heads/orrery/"])
        };
        // Repository hooks would run outside the agent sandbox: none may fire while provisioning.
        let ran = f.path(&["hook-ran"]);
        for hook in ["post-checkout", "reference-transaction"] {
            let path = join(&[&f.repo, ".git", "hooks", hook]);
            fs::create_dir_all(dirname(&path)).unwrap();
            fs::write(&path, format!("#!/bin/sh\necho {hook} >> '{ran}'\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let before = shared();
        // The local repository has never seen the branch: provisioning fetches the object checked.
        let object = r.check(FEATURE).await.unwrap();
        assert_eq!(object, r.feature);
        let workspace = r.provision(FEATURE, Some(&object)).await.unwrap();
        assert_eq!(shared(), before);
        assert!(missing(&join(&[&f.repo, ".git", "FETCH_HEAD"])));
        assert_eq!(
            serde_json::to_value(&workspace.root_provisioning).unwrap(),
            json!({ "runId": f.input.run_id, "baseCommit": r.feature, "ref": FEATURE, "refObject": r.feature })
        );
        assert_eq!(git(&workspace.cwd, &["rev-parse", "HEAD"]), r.feature);
        assert!(missing(&ran));
        // The run-private fetch ref is gone; the run's own branch holds the commit.
        assert_eq!(git(&f.repo, &["for-each-ref", "refs/orrery"]), "");
        // Reuse is from the receipt, never a second fetch, and only for the same ref and pin.
        assert_eq!(r.provision(FEATURE, Some(&object)).await.unwrap(), workspace);
        refused(r.provision(FEATURE, Some(&main)).await, "unavailable");
        refused(f.provider.provision(f.input.clone()).await, "unavailable");
    });
}

#[test]
fn refuses_a_ref_that_is_not_fully_qualified_allowed_and_advertised_under_exactly_that_name() {
    local(async {
        let r = RefFixture::new(&[FEATURE, "refs/heads/team/*"]);
        // The remote has `refs/heads/team/refs/heads/ghost`: Git's tail matching would find it for
        // `refs/heads/ghost`, an exact name does not.
        git(
            &r.work,
            &["push", "-q", "origin", "feature:refs/heads/team/refs/heads/ghost"],
        );
        for git_ref in [
            "-u",
            "a..b",
            "feature",
            "main",
            &r.feature,
            "refs/heads/feature@{1}",
            "refs/heads/x:y",
            "refs/remotes/origin/feature",
            "refs/heads/main",
            "refs/tags/feature",
            "refs/heads/team/nope",
        ] {
            let error = r.check(git_ref).await.unwrap_err();
            assert!(error.is(ErrorCode::NotSupported));
            assert_eq!(error.detail("gitRef"), Some(&json!(git_ref)));
        }
        let with = |allowed: &[&str], isolate_roots| {
            GitWorktreeProvider::new(GitWorktreeProviderOptions {
                allowed_refs: allowed.iter().map(ToString::to_string).collect(),
                isolate_roots,
                ..r.f.options.clone()
            })
        };
        let any_branch = with(&["refs/heads/*"], true);
        let ghost = any_branch.check_ref("refs/heads/ghost", None).await.unwrap();
        refused(ghost, "does not have it");
        let nested = r.check("refs/heads/team/refs/heads/ghost").await;
        assert_eq!(nested.unwrap(), r.feature);
        // An empty allowlist allows nothing: a `runs.admit` grant alone never selects a ref.
        let unlisted = with(&[], true);
        refused(unlisted.check_ref(FEATURE, None).await.unwrap(), "does not allow it");
        refused(unlisted.provision(r.input(FEATURE, None)).await, "does not allow it");
        let shared = with(&[FEATURE], false);
        let checked = shared.check_ref(FEATURE, None).await.unwrap();
        assert!(checked.unwrap_err().is(ErrorCode::NotSupported));
        let provisioned = shared.provision(r.input(FEATURE, None)).await;
        assert!(provisioned.unwrap_err().is(ErrorCode::NotSupported));
        assert!(!r.f.has_receipts());
    });
}

#[test]
fn takes_an_allowance_for_exactly_its_ref_and_object() {
    local(async {
        let r = RefFixture::new(&[]);
        let main = git(&r.f.repo, &["rev-parse", "main"]);
        let allowance = |git_ref: &str, object: &str| GitRefAllowance {
            git_ref: git_ref.to_owned(),
            object: object.to_owned(),
        };
        let own = allowance(FEATURE, &r.feature);
        let checked = r.f.provider.check_ref(FEATURE, Some(&own)).await.unwrap();
        assert_eq!(checked.unwrap(), r.feature);
        let with = |allowed: GitRefAllowance| ProvisionInput {
            allowed_git_ref: Some(allowed),
            ..r.input(FEATURE, Some(&r.feature))
        };
        let other_object = with(allowance(FEATURE, &main));
        refused(
            r.f.provider.provision(other_object).await,
            "allowance is for another object",
        );
        let other_ref = with(allowance("refs/heads/main", &r.feature));
        refused(r.f.provider.provision(other_ref).await, "does not allow it");
        let workspace = r.f.provider.provision(with(own)).await.unwrap();
        assert_eq!(git(&workspace.cwd, &["rev-parse", "HEAD"]), r.feature);
    });
}

#[test]
fn writes_an_allowed_refs_files_as_stored_running_no_filter_driver_the_repository_configures() {
    local(async {
        let r = RefFixture::new(&[FEATURE]);
        // The selected content asks for a filter the repository configures (as git-lfs does globally).
        fs::write(join(&[&r.work, ".gitattributes"]), "*.x filter=evil\n").unwrap();
        fs::write(join(&[&r.work, "a.x"]), "stored\n").unwrap();
        git(&r.work, &["add", "."]);
        commit(&r.work);
        git(&r.work, &["push", "-q", "origin", "feature"]);
        let ran = r.f.path(&["filter-ran"]);
        let set = |name: &str, value: &str| git(&r.f.repo, &["config", name, value]);
        set("filter.evil.smudge", &format!("sh -c 'touch {ran}; echo smudged'"));
        set("filter.evil.process", &format!("sh -c 'touch {ran}'"));
        set("filter.evil.required", "true");
        // The machine's own configuration may name more drivers.
        let filters = no_filters(&r.f.repo).await.unwrap();
        assert!(filters.ends_with(&[
            "-c".to_owned(),
            "filter.evil.clean=".to_owned(),
            "-c".to_owned(),
            "filter.evil.smudge=".to_owned(),
            "-c".to_owned(),
            "filter.evil.process=".to_owned(),
            "-c".to_owned(),
            "filter.evil.required=false".to_owned(),
        ]));
        let object = r.check(FEATURE).await.unwrap();
        let workspace = r.provision(FEATURE, Some(&object)).await.unwrap();
        assert_eq!(read(&join(&[&workspace.cwd, "a.x"])), "stored\n");
        assert!(missing(&ran));
        // The worktree is registered and pristine: reuse validates it.
        assert_eq!(r.provision(FEATURE, Some(&object)).await.unwrap(), workspace);
        // A driver whose name `-c` cannot carry refuses.
        set("filter.a=b.clean", "x");
        refused(no_filters(&r.f.repo).await, "unavailable");
    });
}

#[test]
fn refuses_a_ref_when_its_remote_does_not_answer_in_time_or_cannot_be_reached() {
    local(async {
        let r = RefFixture::new(&[FEATURE]);
        let slow = r.f.path(&["slow-upload-pack"]);
        orrery_testkit::write_program(&slow, "#!/bin/sh\nsleep 5\n");
        git(&r.f.repo, &["config", "remote.origin.uploadpack", &slow]);
        let hung = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            remote_timeout_ms: Some(300),
            ..r.f.options.clone()
        });
        refused(
            hung.check_ref(FEATURE, None).await.unwrap(),
            "listing refs of 'origin' did not finish within 0s",
        );
        refused(
            hung.provision(r.input(FEATURE, Some(&r.feature))).await,
            "fetching it from 'origin' did not finish within 0s",
        );
        git(&r.f.repo, &["config", "--unset", "remote.origin.uploadpack"]);
        let gone = r.f.path(&["missing.git"]);
        git(&r.f.repo, &["remote", "set-url", "origin", &gone]);
        assert!(r.check(FEATURE).await.unwrap_err().is(ErrorCode::NotSupported));
        assert!(!r.f.has_receipts());
    });
}

#[test]
fn binds_provisioning_to_the_object_the_ref_named_when_checked_and_refuses_it_once_it_moved() {
    local(async {
        let r = RefFixture::new(&[FEATURE, "refs/tags/*"]);
        // Unchecked provisioning has nothing to bind to.
        refused(r.provision(FEATURE, None).await, "was not checked");
        let checked = r.check(FEATURE).await.unwrap();
        // The branch moves on the remote between the check and the fetch.
        commit(&r.work);
        git(&r.work, &["push", "-q", "origin", "feature"]);
        let moved = git(&r.work, &["rev-parse", "HEAD"]);
        let error = r.provision(FEATURE, Some(&checked)).await.unwrap_err();
        assert!(
            orrery_run::workspace::is_git_ref_moved(&error) && error.message().contains("moved"),
            "{error}"
        );
        assert!(!r.f.has_receipts());
        assert_eq!(git(&r.f.repo, &["for-each-ref", "refs/orrery"]), "");
        // Admitting again checks again, and provisions what the ref names now.
        let again = r.check(FEATURE).await.unwrap();
        assert_eq!(again, moved);
        let workspace = r.provision(FEATURE, Some(&again)).await.unwrap();
        assert_eq!(workspace.root_provisioning.unwrap().base_commit, moved);
        let receipt = json::parse(&read(&r.f.receipt)).unwrap();
        assert_eq!(receipt["refObject"], json!(moved));
        // An annotated tag names its tag object: that is what is checked and bound, then peeled.
        let tag = [&AUTHOR[..], &["tag", "-a", "v1", "-m", "v1", &r.feature]].concat();
        git(&r.work, &tag);
        git(&r.work, &["push", "-q", "origin", "v1"]);
        let tag = r.check("refs/tags/v1").await.unwrap();
        assert_eq!(tag, git(&r.work, &["rev-parse", "v1"]));
        assert_ne!(tag, r.feature);
        let tagged = |object: &str| ProvisionInput {
            run_id: run_id(),
            ..r.input("refs/tags/v1", Some(object))
        };
        let from_tag = r.f.provider.provision(tagged(&tag)).await.unwrap();
        assert_eq!(from_tag.root_provisioning.unwrap().base_commit, r.feature);
        assert_eq!(git(&from_tag.cwd, &["rev-parse", "HEAD"]), r.feature);
        // The peeled commit is not the object checked: a tag cannot be swapped for its target.
        refused(r.f.provider.provision(tagged(&r.feature)).await, "moved");
    });
}
