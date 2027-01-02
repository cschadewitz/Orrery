//! Local Linux root isolation. A pending receipt is evidence, never permission to retry Git. From
//! packages/engine/src/workspace/owned-root-worktree.ts.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexSet;
use orrery_base::node_path::{basename, dirname, join, resolve};
use orrery_base::{ErrorCode, ExecFailure, ExecFile, ExecFileError, InFlight, NodeResult as _, OrreryError, Result};
use orrery_js::string::trim;
use orrery_js::{json, number, regexp};
use orrery_run::model::{GitRefAllowance, Workspace, WorkspaceRootProvisioning};
use orrery_run::workspace::{
    ProvisionInput, base_branch_missing, git_object_pattern, git_ref_moved, git_ref_pattern, git_ref_refusal,
    ref_allowed,
};
use serde::{Deserialize, Deserializer, Serialize};

use super::git_worktree::GitWorktreeProviderOptions;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    version: i64,
    run_id: String,
    repo: String,
    common_dir: String,
    base_commit: String,
    branch: String,
    path: String,
    /// The named ref the run was given (#883), fetched once; `base_commit` is what it named then.
    #[serde(
        rename = "ref",
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    git_ref: Option<String>,
    /// The object the ref named when checked and fetched (an annotated tag's tag object, else `base_commit`).
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    ref_object: Option<String>,
}

/// An optional field that may be left out but not `null`.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

impl Receipt {
    fn check(self) -> Result<Receipt> {
        let object = |id: &str| git_object_pattern().test(id);
        if self.version == 1 && object(&self.base_commit) && self.ref_object.as_deref().is_none_or(object) {
            Ok(self)
        } else {
            Err(refuse())
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ready {
    git_dir: String,
}

fn refuse() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "Owned root workspace is unavailable; inspect its original provisioning receipt",
    )
}

async fn git<'a>(cwd: &str, args: impl IntoIterator<Item = &'a str>) -> Result<String> {
    let output = ExecFile::new("git", args).cwd(cwd).run().await?;
    Ok(trim(&output.stdout).to_owned())
}

async fn succeeds<'a>(cwd: &str, args: impl IntoIterator<Item = &'a str>) -> bool {
    git(cwd, args).await.is_ok()
}

/// Preparing a caller-selected ref (#883) happens outside any agent sandbox, so no repository
/// hook (checkout, reference-transaction), fsmonitor command or submodule recursion may run.
/// Filter drivers are switched off separately, by name ([`no_filters`]). The feedback candidate
/// commit (#1852) uses the same options in a run's checkout.
pub const CONTAINED: [&str; 8] = [
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "submodule.recurse=false",
    "-c",
    "fetch.recurseSubmodules=false",
];
/// Default deadlines for the remote operations a ref needs; past them the ref is refused.
const LS_REMOTE_MS: i64 = 30_000;
const FETCH_MS: i64 = 120_000;

/// `-c` options that switch off every filter driver (clean, smudge, process) the configuration
/// at `cwd` names, so content a caller selected is written as stored, with no driver command
/// run outside the agent sandbox. A driver name `-c` cannot carry refuses provisioning.
pub async fn no_filters(cwd: &str) -> Result<Vec<String>> {
    let args = ["config", "--name-only", "--get-regexp", r"^filter\."];
    let keys = match ExecFile::new("git", args).cwd(cwd).run().await {
        Ok(output) => output.stdout,
        // `git config --get-regexp` exits 1 when nothing matches; anything else is not a clean answer.
        Err(error) if failure(&error) == Some(ExecFailure::Exited(1)) => return Ok(Vec::new()),
        Err(_) => return Err(refuse()),
    };
    let mut drivers = IndexSet::new();
    for key in keys.split('\n').filter(|key| !key.is_empty()) {
        // `filter.<variable>` names no driver.
        let Some((name, _)) = key.strip_prefix("filter.").and_then(|driver| driver.rsplit_once('.')) else {
            continue;
        };
        if name.is_empty() || name.contains(['=', '\r', '\n']) {
            return Err(refuse());
        }
        drivers.insert(name);
    }
    let options = drivers.into_iter().flat_map(|driver| {
        ["clean=", "smudge=", "process=", "required=false"].map(|setting| format!("filter.{driver}.{setting}"))
    });
    Ok(options.flat_map(|option| ["-c".to_owned(), option]).collect())
}

fn failure(error: &OrreryError) -> Option<ExecFailure> {
    error.downcast_ref::<ExecFileError>().map(|error| error.failure)
}

/// Run file system calls off the daemon's thread.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let _in_flight = InFlight::new();
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => Err(OrreryError::foreign(error)),
    }
}

fn exists_now(path: &str) -> Result<bool> {
    match std::fs::symlink_metadata(path).node("lstat", path) {
        Ok(_) => Ok(true),
        Err(error) if error.errno() == Some("ENOENT") => Ok(false),
        Err(error) => Err(error),
    }
}

async fn exists(path: &str) -> Result<bool> {
    let path = path.to_owned();
    blocking(move || exists_now(&path)).await
}

/// Check each existing component, including dangling symlinks, before mkdir or Git.
async fn no_symlinks(path: &str) -> Result<()> {
    fn check(path: &str) -> Result<()> {
        let parent = dirname(path);
        if parent != path {
            check(parent)?;
        }
        if exists_now(path)? {
            let entry = std::fs::symlink_metadata(path).node("lstat", path)?;
            if entry.file_type().is_symlink() {
                return Err(refuse());
            }
            if orrery_sys::fs::sync::realpath_native(path)? != path {
                return Err(refuse());
            }
        }
        Ok(())
    }
    let path = path.to_owned();
    blocking(move || check(&path)).await
}

async fn read_json<T: serde::de::DeserializeOwned>(path: &str) -> Result<T> {
    let path = path.to_owned();
    let bytes = blocking(move || std::fs::read(&path).node("open", &path)).await?;
    let value = json::parse(&String::from_utf8_lossy(&bytes)).map_err(OrreryError::foreign)?;
    json::from_value(value).map_err(|_| refuse())
}

/// A step that makes the reservation durable, for the tests that make one fail or watch the order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effect<'a> {
    Mkdir(&'a str),
    Open(&'a str),
    Sync(&'a str),
}

type Before = Rc<dyn Fn(Effect<'_>) -> Result<()>>;

/// Where one run's root is and what it is called.
struct Identity {
    repo: String,
    root: String,
    path: String,
    branch: String,
    common_dir: String,
    receipts: String,
    receipt_path: String,
}

struct Fetched {
    object: String,
    commit: String,
}

pub struct OwnedRootWorktree {
    options: GitWorktreeProviderOptions,
    before: Option<Before>,
}

impl OwnedRootWorktree {
    pub fn new(options: GitWorktreeProviderOptions) -> Self {
        OwnedRootWorktree { options, before: None }
    }

    /// Call `before` ahead of each effect; an error it returns is the effect's.
    #[cfg(all(test, target_os = "linux"))]
    fn watched(options: GitWorktreeProviderOptions, before: impl Fn(Effect<'_>) -> Result<()> + 'static) -> Self {
        OwnedRootWorktree {
            options,
            before: Some(Rc::new(before)),
        }
    }

    pub fn options(&self) -> &GitWorktreeProviderOptions {
        &self.options
    }

    fn effect(&self, effect: Effect<'_>) -> Result<()> {
        self.before.as_ref().map_or(Ok(()), |before| before(effect))
    }

    async fn mkdir(&self, path: &str, mode: Option<u32>) -> Result<()> {
        self.effect(Effect::Mkdir(path))?;
        let path = path.to_owned();
        blocking(move || {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            if let Some(mode) = mode {
                std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode);
            }
            #[cfg(not(unix))]
            let _ = mode;
            builder.create(&path).node("mkdir", &path)
        })
        .await
    }

    async fn open(&self, path: &str, options: OpenOptions) -> Result<File> {
        self.effect(Effect::Open(path))?;
        let path = path.to_owned();
        blocking(move || options.open(&path).node("open", &path)).await
    }

    async fn sync(&self, path: &str, file: File) -> Result<()> {
        self.effect(Effect::Sync(path))?;
        blocking(move || file.sync_all().node_call("fsync")).await
    }

    async fn sync_directory(&self, path: &str) -> Result<()> {
        let mut options = OpenOptions::new();
        options.read(true);
        let directory = self.open(path, options).await?;
        self.sync(path, directory).await
    }

    /// Exclusive, durable reservation. A torn write also blocks reuse, retaining evidence.
    async fn publish(&self, path: &str, value: &impl Serialize) -> Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = self.open(path, options).await?;
        let line = json::stringify(value) + "\n";
        let file = blocking(move || {
            file.write_all(line.as_bytes()).node_call("write")?;
            Ok(file)
        })
        .await?;
        self.sync(path, file).await?;
        self.sync_directory(dirname(path)).await
    }

    async fn identity(&self, run_id: &str) -> Result<Identity> {
        let run =
            regexp!(r"^run_(?:[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}|[0-9A-HJKMNP-TV-Z]{26})$");
        if !self.available() || !run.test(run_id) {
            return Err(refuse());
        }
        let repo = resolve(&[&self.options.repo]);
        let root = match &self.options.worktree_root {
            Some(root) => resolve(&[root]),
            None => resolve(&[&join(&[dirname(&repo), &format!("{}-worktrees", basename(&repo))])]),
        };
        let path = join(&[&root, run_id]);
        let prefix = self.options.branch_prefix.as_deref().unwrap_or("orrery/");
        let branch = format!("{prefix}roots/{run_id}");
        no_symlinks(&repo).await?;
        no_symlinks(&root).await?;
        if git(&repo, ["rev-parse", "--show-toplevel"]).await? != repo {
            return Err(refuse());
        }
        git(&repo, ["check-ref-format", &format!("refs/heads/{branch}")]).await?;
        let common_dir = git(&repo, ["rev-parse", "--path-format=absolute", "--git-common-dir"]).await?;
        no_symlinks(&common_dir).await?;
        // rename-keep: receipts of worktrees made before the rename
        let receipts = join(&[&common_dir, "orca-root-workspaces"]);
        no_symlinks(&receipts).await?;
        let receipt_path = join(&[&receipts, &format!("{run_id}.json")]);
        Ok(Identity {
            repo,
            root,
            path,
            branch,
            common_dir,
            receipts,
            receipt_path,
        })
    }

    fn available(&self) -> bool {
        self.options.isolate_roots && self.options.host.is_local_host() && cfg!(target_os = "linux")
    }

    fn remote(&self) -> &str {
        self.options.fetch_remote.as_deref().unwrap_or("origin")
    }

    /// A remote Git operation: noninteractive (no terminal, askpass or credential-manager
    /// prompt, batch-mode SSH unless the administrator configured `core.sshCommand`), with no
    /// stdin, and killed at its deadline. Every failure, a timeout included, refuses the ref.
    async fn remote_git<'a>(
        &self,
        repo: &str,
        git_ref: &str,
        deadline: i64,
        what: &str,
        args: impl IntoIterator<Item = &'a str>,
    ) -> Result<String> {
        let mut program = ExecFile::new("git", CONTAINED.into_iter().chain(args))
            .cwd(repo)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "")
            .env("SSH_ASKPASS", "")
            .env("GCM_INTERACTIVE", "never");
        let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        if !set("GIT_SSH_COMMAND") && !set("GIT_SSH") && !succeeds(repo, ["config", "--get", "core.sshCommand"]).await {
            program = program.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        let timeout = self.options.remote_timeout_ms.unwrap_or(deadline);
        if timeout > 0 {
            program = program.timeout(Duration::from_millis(timeout.unsigned_abs()));
        }
        program.run().await.map(|output| output.stdout).map_err(|error| {
            let remote = self.remote();
            let why = if failure(&error) == Some(ExecFailure::TimedOut) {
                #[expect(clippy::cast_precision_loss, reason = "a timeout is far below 2^53")]
                let seconds = number::round(timeout as f64 / 1000.0);
                format!("{what} '{remote}' did not finish within {seconds}s")
            } else {
                format!("{what} '{remote}' failed")
            };
            git_ref_refusal(git_ref, &why)
        })
    }

    /// Whether `git_ref` can give a run its own checkout (#883), without changing the repository:
    /// fully qualified, allowed by the workspace's `allowedRefs`, and advertised by the fetch
    /// remote under exactly that name. Run before admission; it fails closed when the remote
    /// cannot be checked. An allowance (#1852) lets this look its ref up; the caller compares the
    /// answer with the allowance's object, and `fetch_ref` takes the allowance only with that pin.
    pub async fn check_ref(&self, git_ref: &str, allowed: Option<&GitRefAllowance>) -> Result<String> {
        self.admissible(git_ref, allowed).await?;
        self.advertised(&resolve(&[&self.options.repo]), git_ref).await
    }

    /// The commit an owned root would start from now (#2471). Refuses where there is none to give.
    pub async fn base_commit(&self) -> Result<String> {
        if !self.available() {
            return Err(refuse());
        }
        self.base_branch_commit(&resolve(&[&self.options.repo])).await
    }

    /// The commit of the base branch. Says so when the repository has no such branch (#2673).
    async fn base_branch_commit(&self, repo: &str) -> Result<String> {
        let branch = self.options.base_branch.as_deref().unwrap_or("main");
        match self.commit(repo, branch).await {
            Err(_) if succeeds(repo, ["rev-parse", "--git-dir"]).await => Err(base_branch_missing(branch)),
            commit => commit,
        }
    }

    async fn commit(&self, repo: &str, name: &str) -> Result<String> {
        let commit = format!("{name}^{{commit}}");
        git(repo, ["rev-parse", "--verify", "--end-of-options", &commit]).await
    }

    async fn admissible(&self, git_ref: &str, allowed: Option<&GitRefAllowance>) -> Result<()> {
        let refused = |why| Err(git_ref_refusal(git_ref, why));
        if !git_ref_pattern().test(git_ref) {
            return refused("it is not a fully qualified branch or tag (refs/heads/… or refs/tags/…)");
        }
        if !self.available() {
            return refused("owned root worktrees are not available on this daemon");
        }
        if !ref_allowed(git_ref, &self.options.allowed_refs, allowed) {
            return refused("the remote's workspace does not allow it (workspace.allowedRefs)");
        }
        if !succeeds(&resolve(&[&self.options.repo]), ["check-ref-format", git_ref]).await {
            return refused("it is not a valid ref name");
        }
        Ok(())
    }

    /// The commit the remote advertises under exactly `git_ref`; never a suffix match.
    async fn advertised(&self, repo: &str, git_ref: &str) -> Result<String> {
        let args = ["ls-remote", "--refs", "--", self.remote(), git_ref];
        let out = self
            .remote_git(repo, git_ref, LS_REMOTE_MS, "listing refs of", args)
            .await?;
        let exact: Vec<&str> = out
            .split('\n')
            .filter_map(|line| {
                let mut columns = line.split('\t');
                let object = columns.next()?;
                (columns.next() == Some(git_ref)).then_some(object)
            })
            .collect();
        match exact[..] {
            [object] if git_object_pattern().test(object) => Ok(object.to_owned()),
            _ => Err(git_ref_refusal(
                git_ref,
                &format!("the '{}' remote does not have it", self.remote()),
            )),
        }
    }

    /// Fetch `git_ref` under a run-private ref and return the commit it names, refusing unless the
    /// fetched object is exactly `expected`, the object `check_ref` saw (#883). The fetch writes
    /// nothing else: no configured refspec mapping (remote-tracking refs), no pruning, no
    /// FETCH_HEAD, no tags, submodules, commit-graph or automatic maintenance.
    async fn fetch_ref(
        &self,
        repo: &str,
        run_id: &str,
        git_ref: &str,
        expected: Option<&str>,
        allowed: Option<&GitRefAllowance>,
    ) -> Result<Fetched> {
        // Rechecked at provision: the allowlist may have changed since admission.
        self.admissible(git_ref, allowed).await?;
        let Some(expected) = expected.filter(|object| git_object_pattern().test(object)) else {
            return Err(git_ref_refusal(git_ref, "it was not checked before provisioning"));
        };
        // A per-run allowance (#1852) is for its ref naming its object, never for another pin.
        if allowed.is_some_and(|allowed| allowed.git_ref != git_ref || allowed.object != expected) {
            return Err(git_ref_refusal(
                git_ref,
                "the run's ref allowance is for another object",
            ));
        }
        let local = format!("refs/orrery/fetched/{run_id}");
        let fetched = self.fetch_into(repo, git_ref, expected, &local).await;
        // The run-private ref goes whatever happened; what git says about it changes nothing.
        let _ = git(repo, CONTAINED.into_iter().chain(["update-ref", "-d", &local])).await;
        fetched.map_err(|error| {
            if error.is_orrery() {
                error
            } else {
                git_ref_refusal(git_ref, &format!("fetching it from '{}' failed", self.remote()))
            }
        })
    }

    async fn fetch_into(&self, repo: &str, git_ref: &str, expected: &str, local: &str) -> Result<Fetched> {
        let remote = self.remote();
        let follow = format!("remote.{remote}.followRemoteHEAD=never");
        let refspec = format!("+{git_ref}:{local}");
        let args = [
            "-c",
            "fetch.writeCommitGraph=false",
            "-c",
            &follow,
            "fetch",
            "--refmap=",
            "--no-prune",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            "--",
            remote,
            &refspec,
        ];
        self.remote_git(repo, git_ref, FETCH_MS, "fetching it from", args)
            .await?;
        let object = git(repo, ["rev-parse", "--verify", "--end-of-options", local]).await?;
        if object != expected {
            let why = format!("it moved on '{remote}' after it was checked; admit the run again");
            return Err(git_ref_moved(git_ref, &why));
        }
        // A branch names a commit; an annotated tag names a tag object, peeled here explicitly.
        let peeled = format!("{object}^{{commit}}");
        let commit = git(repo, ["rev-parse", "--verify", "--end-of-options", &peeled])
            .await
            .map_err(|_| git_ref_refusal(git_ref, "it does not name a commit"))?;
        Ok(Fetched { object, commit })
    }

    pub async fn provision(&self, input: ProvisionInput) -> Result<Workspace> {
        let identity = self.identity(&input.run_id).await?;
        let git_ref = input.git_ref.as_deref().filter(|git_ref| !git_ref.is_empty());
        // Freeze before any external Git mutation; the receipt is the only source on retry.
        if exists(&identity.receipt_path).await? {
            let receipt = self.read_receipt(&input.run_id).await?;
            // The receipt freezes what was provisioned; a retry must name the same ref and pin.
            if receipt.git_ref != input.git_ref || (git_ref.is_some() && receipt.ref_object != input.git_ref_object) {
                return Err(refuse());
            }
            let workspace = self.workspace(&receipt);
            self.validate(&workspace).await?;
            return Ok(workspace);
        }
        let Identity {
            repo,
            root,
            path,
            branch,
            common_dir,
            receipts,
            receipt_path,
        } = identity;
        // A named ref is fetched before the reservation: a fetch changes no worktree, and the
        // commit it named is frozen in the receipt, so a retry never fetches again.
        let fetched = match git_ref {
            Some(git_ref) => {
                let expected = input.git_ref_object.as_deref();
                let allowed = input.allowed_git_ref.as_ref();
                Some(self.fetch_ref(&repo, &input.run_id, git_ref, expected, allowed).await?)
            }
            None => None,
        };
        let pinned = input.base_commit.as_deref();
        if pinned.is_some_and(|pinned| git_ref.is_some() || !git_object_pattern().test(pinned)) {
            return Err(refuse());
        }
        let base_commit = match &fetched {
            Some(fetched) => fetched.commit.clone(),
            None => match pinned {
                Some(pinned) => self.commit(&repo, pinned).await?,
                None => self.base_branch_commit(&repo).await?,
            },
        };
        let receipt = Receipt {
            version: 1,
            run_id: input.run_id.clone(),
            repo: repo.clone(),
            common_dir: common_dir.clone(),
            base_commit: base_commit.clone(),
            branch: branch.clone(),
            path: path.clone(),
            git_ref: git_ref.map(ToOwned::to_owned),
            ref_object: fetched.map(|fetched| fetched.object),
        }
        .check()?;
        if exists(&path).await? {
            return Err(refuse());
        }
        let own_ref = format!("refs/heads/{branch}");
        if !git(&repo, ["for-each-ref", "--format=%(refname)", &own_ref])
            .await?
            .is_empty()
        {
            return Err(refuse());
        }
        self.mkdir(&receipts, Some(0o700)).await?;
        self.publish(&receipt_path, &receipt).await?;
        // The reservation is not durable until its directory entry in the Git common
        // directory is durable too. Failure retains evidence and must precede Git effects.
        self.sync_directory(&common_dir).await?;
        // From here every failure retains the reservation. Never add again without a ready marker.
        self.mkdir(&root, None).await?;
        no_symlinks(&path).await?;
        if exists(&path).await? {
            return Err(refuse());
        }
        if git_ref.is_some() {
            // Caller-selected content: register the worktree without writing files, then write them
            // with no hook, fsmonitor command or filter driver, as configured for that worktree
            // (conditional includes there may name drivers the main checkout does not).
            let add = [
                "worktree",
                "add",
                "--no-checkout",
                "-b",
                &branch,
                "--",
                &path,
                &base_commit,
            ];
            git(&repo, CONTAINED.into_iter().chain(add)).await?;
            let filters = no_filters(&path).await?;
            let reset = ["reset", "-q", "--hard", &base_commit];
            let args = CONTAINED
                .into_iter()
                .chain(filters.iter().map(String::as_str))
                .chain(reset);
            git(&path, args).await?;
        } else {
            git(&repo, ["worktree", "add", "-b", &branch, "--", &path, &base_commit]).await?;
        }
        let git_dir = self.registration(&receipt, true).await?;
        self.publish(&format!("{receipt_path}.ready"), &Ready { git_dir })
            .await?;
        Ok(self.workspace(&receipt))
    }

    fn workspace(&self, receipt: &Receipt) -> Workspace {
        Workspace {
            host_id: self.options.host.id().to_owned(),
            cwd: receipt.path.clone(),
            repo: Some(receipt.repo.clone()),
            branch: Some(receipt.branch.clone()),
            previous_branch: None,
            provider: Some("git-worktree".to_owned()),
            root_provisioning: Some(WorkspaceRootProvisioning {
                run_id: receipt.run_id.clone(),
                base_commit: receipt.base_commit.clone(),
                r#ref: receipt.git_ref.clone().filter(|git_ref| !git_ref.is_empty()),
                ref_object: receipt.ref_object.clone(),
            }),
        }
    }

    async fn read_receipt(&self, run_id: &str) -> Result<Receipt> {
        let identity = self.identity(run_id).await?;
        no_symlinks(&identity.receipt_path).await?;
        let receipt = read_json::<Receipt>(&identity.receipt_path).await?.check()?;
        if receipt.run_id != run_id
            || receipt.repo != identity.repo
            || receipt.common_dir != identity.common_dir
            || receipt.branch != identity.branch
            || receipt.path != identity.path
        {
            return Err(refuse());
        }
        Ok(receipt)
    }

    pub async fn validate(&self, workspace: &Workspace) -> Result<()> {
        let provisioning = workspace.root_provisioning.as_ref().ok_or_else(refuse)?;
        let receipt = self.read_receipt(&provisioning.run_id).await?;
        if workspace.cwd != receipt.path
            || workspace.repo.as_ref() != Some(&receipt.repo)
            || workspace.branch.as_ref() != Some(&receipt.branch)
            || workspace.host_id != self.options.host.id()
            || workspace.provider.as_deref() != Some("git-worktree")
            || provisioning.base_commit != receipt.base_commit
            || provisioning.r#ref != receipt.git_ref
            || provisioning.ref_object != receipt.ref_object
        {
            return Err(refuse());
        }
        let identity = self.identity(&receipt.run_id).await?;
        let ready_path = format!("{}.ready", identity.receipt_path);
        no_symlinks(&ready_path).await?;
        let ready: Ready = read_json(&ready_path).await?;
        if self.registration(&receipt, false).await? != ready.git_dir {
            return Err(refuse());
        }
        Ok(())
    }

    async fn registration(&self, receipt: &Receipt, pristine: bool) -> Result<String> {
        let path = &receipt.path;
        no_symlinks(path).await?;
        let dot_git = join(&[path, ".git"]);
        no_symlinks(&dot_git).await?;
        let is_file = blocking(move || {
            let entry = std::fs::symlink_metadata(&dot_git).node("lstat", &dot_git)?;
            Ok(entry.is_file())
        });
        if !is_file.await? {
            return Err(refuse());
        }
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        if git(path, ["rev-parse", "--show-toplevel"]).await? != *path
            || git(path, common).await? != receipt.common_dir
            || git(path, ["symbolic-ref", "HEAD"]).await? != format!("refs/heads/{}", receipt.branch)
        {
            return Err(refuse());
        }
        let head = git(path, ["rev-parse", "HEAD"]).await?;
        let listed = git(&receipt.repo, ["worktree", "list", "--porcelain", "-z"]).await?;
        let has = |entry: &str, line: &str| entry.split('\0').any(|own| own == line);
        let own = format!("worktree {path}");
        let registered: Vec<&str> = listed.split("\0\0").filter(|entry| has(entry, &own)).collect();
        match registered[..] {
            [entry]
                if has(entry, &format!("branch refs/heads/{}", receipt.branch))
                    && has(entry, &format!("HEAD {head}")) => {}
            _ => return Err(refuse()),
        }
        if pristine && head != receipt.base_commit {
            return Err(refuse());
        }
        // Owned edits and descendant commits survive cancellation/resume. Rewritten ancestry does not.
        git(path, ["merge-base", "--is-ancestor", &receipt.base_commit, &head]).await?;
        let git_dir = git(path, ["rev-parse", "--absolute-git-dir"]).await?;
        no_symlinks(&git_dir).await?;
        Ok(git_dir)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
