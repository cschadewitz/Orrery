//! packages/daemon/test/pushed-workspace.test.ts: a repository pushed to a managed server, used as its
//! workspace (#1235). The push and the listing (`server-courier.ts`, `server-repository.ts`) are the
//! command line's, which the daemon never runs: `Server` makes what they leave with the git commands
//! they run, and `settings` is what the listing offers for it. What is tested is the daemon's half:
//! the real `GitWorktreeProvider` over that checkout.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use orrery_contracts::agents::LocalHost as LocalSpec;
use orrery_engine::workspace::{GitWorktreeProvider, GitWorktreeProviderOptions};
use orrery_hosts::LocalHost;
use orrery_run::model::{WorkItem, Workspace};
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider as _};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::{assert_eq, assert_ne};

#[track_caller]
fn git(cwd: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for role in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{role}_NAME"), "t");
        command.env(format!("GIT_{role}_EMAIL"), "t@example.invalid");
    }
    let output = command.args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// A repository of one commit on `main`.
fn repository() -> TempWorkspace {
    let local = TempWorkspace::new();
    git(local.path(), &["init", "-q", "-b", "main"]);
    local.write("README.md", "one\n");
    git(local.path(), &["add", "."]);
    git(local.path(), &["commit", "-q", "-m", "one"]);
    local
}

/// A home with the root of a managed server.
struct Server {
    home: TempWorkspace,
    /// The bare repository the refs are fetched into, and the checkout whose `origin` it is.
    hub: PathBuf,
    checkout: PathBuf,
}

impl Server {
    fn new() -> Self {
        let home = TempWorkspace::new();
        let root = home.join(".local/share/orrery-server");
        for parent in ["repos", "checkouts"] {
            fs::create_dir_all(root.join(parent)).unwrap();
        }
        Server {
            hub: root.join("repos/app.git"),
            checkout: root.join("checkouts/app"),
            home,
        }
    }

    /// `pushRepository` of the branch `local` is on.
    fn push(&self, local: &TempWorkspace) {
        let branch = git(local.path(), &["symbolic-ref", "-q", "HEAD"]);
        let bundle = self.home.join("repository.bundle");
        git(local.path(), &["bundle", "create", "-q", text(&bundle), &branch]);
        if !self.hub.exists() {
            git(self.home.path(), &["init", "--bare", "-q", text(&self.hub)]);
        }
        git(&self.hub, &["bundle", "verify", "-q", text(&bundle)]);
        let refs = format!("{branch}:{branch}");
        let fetch = ["fetch", "-q", "--no-tags", "--no-write-fetch-head", "--atomic"];
        git(&self.hub, &[&fetch[..], &[text(&bundle), &refs]].concat());
        git(&self.hub, &["symbolic-ref", "HEAD", &branch]);
        // A checkout on another branch is kept as it is.
        if !self.checkout.exists() {
            let clone = ["clone", "-q", "--no-hardlinks", "--"];
            let paths = [text(&self.hub), text(&self.checkout)];
            git(self.home.path(), &[&clone[..], &paths].concat());
        }
    }

    /// The `workspace:` settings `hostRepositories` offers: a base branch the checkout itself has.
    fn settings(&self) -> GitWorktreeProviderOptions {
        let host = Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())));
        let branches = git(&self.hub, &["rev-parse", "--symbolic-full-name", "--branches"]);
        GitWorktreeProviderOptions {
            base_branch: Some(git(&self.checkout, &["symbolic-ref", "-q", "HEAD"])),
            fetch_remote: Some("origin".to_owned()),
            allowed_refs: branches.lines().map(str::to_owned).collect(),
            ..GitWorktreeProviderOptions::new(host, text(&self.checkout))
        }
    }

    /// Provision a work item's worktree from the workspace the server's listing offers.
    async fn provision(&self, slug: &str) -> Workspace {
        let named = |kind: &str| format!("{kind}_{slug}");
        let at = "2026-12-25T00:00:00.000Z".to_owned();
        let (id, request, title) = (named("wi"), named("req"), slug.to_owned());
        let item = WorkItem::new(id, request, slug.to_owned(), title, at.clone(), at);
        let provider = GitWorktreeProvider::new(self.settings());
        let provisioned = provider.provision(ProvisionInput {
            run_id: named("run"),
            workflow_id: "test".to_owned(),
            work_item: Some(item),
            ..ProvisionInput::default()
        });
        provisioned.await.unwrap()
    }
}

fn head(workspace: &Workspace) -> String {
    git(Path::new(&workspace.cwd), &["rev-parse", "HEAD"])
}

#[test]
fn provisions_a_work_items_worktree_after_a_first_push_and_after_a_later_push_of_another_branch() {
    local(async {
        let local = repository();
        let main = git(local.path(), &["rev-parse", "main"]);
        let server = Server::new();
        server.push(&local);
        let first = server.provision("first").await;
        assert_eq!(head(&first), main);

        // Only a new branch this time: the bare repository's HEAD names it, the checkout stays on main.
        git(local.path(), &["checkout", "-q", "-b", "feature"]);
        local.write("README.md", "feature\n");
        git(local.path(), &["commit", "-q", "-am", "feature"]);
        server.push(&local);
        assert_eq!(git(&server.hub, &["symbolic-ref", "HEAD"]), "refs/heads/feature");
        let settings = server.settings();
        assert_eq!(settings.base_branch.as_deref(), Some("refs/heads/main"));
        assert_eq!(settings.allowed_refs, ["refs/heads/feature", "refs/heads/main"]);
        let second = server.provision("second").await;
        assert_ne!(second.cwd, first.cwd);
        assert_eq!(head(&second), main);
    });
}

#[test]
fn starts_from_the_checkouts_branch_never_a_tag_of_the_same_short_name_at_another_commit() {
    local(async {
        let local = repository();
        let server = Server::new();
        server.push(&local);
        let checkout = &server.checkout;
        let main = git(checkout, &["rev-parse", "refs/heads/main"]);
        // A tag called `main` at another commit, in the checkout itself.
        fs::write(checkout.join("OTHER.md"), "other\n").unwrap();
        git(checkout, &["add", "."]);
        git(checkout, &["commit", "-q", "-m", "other"]);
        git(checkout, &["tag", "main"]);
        git(checkout, &["reset", "-q", "--hard", &main]);
        assert_ne!(git(checkout, &["rev-parse", "refs/tags/main"]), main);
        // Which is what the short name means to git.
        assert_ne!(git(checkout, &["rev-parse", "main"]), main);

        assert_eq!(server.settings().base_branch.as_deref(), Some("refs/heads/main"));
        // A work item's worktree, and an owned root run's checkout, both start at the branch.
        let item = server.provision("item").await;
        assert_eq!(head(&item), main);
        // Only a daemon on Linux gives a root run a checkout of its own.
        if !cfg!(target_os = "linux") {
            return;
        }
        let roots = TempWorkspace::new();
        let provider = GitWorktreeProvider::new(GitWorktreeProviderOptions {
            isolate_roots: true,
            worktree_root: Some(text(&roots.join("roots")).to_owned()),
            ..server.settings()
        });
        let root = provider.provision(ProvisionInput {
            run_id: format!("run_{}", random_uuid()),
            workflow_id: "test".to_owned(),
            ..ProvisionInput::default()
        });
        let root = root.await.unwrap();
        assert!(Path::new(&root.cwd).starts_with(roots.path()), "{}", root.cwd);
        assert_eq!(head(&root), main);
    });
}
