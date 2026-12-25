//! packages/testing/src/bare-remote.ts: a local bare git repository that stands in for a pull
//! request's remote (part of #1852). It has one commit on its default branch, and a test adds a branch
//! for each pull request or moves one, as another pusher would, without a working tree. A publisher
//! under test pushes to `url` and the test reads the result back with `head`.
//! `open_pull_request_on_remote` and `sync_head` tie a branch to a pull request on the fake GitHub.
//!
//! Commits are built with plumbing and fixed identities and dates, so the same calls give the same
//! commit ids on every run and platform. Every git command gets a small environment, `env`, which is
//! for the test's own git commands too: no system or user config (an empty file stands in for the
//! global one, which works on Windows too), no background maintenance and no prompts.
//!
//! The git commands here block the thread, so a program that answers them must not run on it. What a
//! test has wrong, and what git refuses, is a panic. The repository and its clones go with the value.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use orrery_js::regexp;
use orrery_js::regexp::RegExp;
use tempfile::TempDir;
use url::Url;

use crate::fake_github::{FakeGitHub, FakePullRequest, Pull};
use crate::real_path;

/// 2026-01-01.
const EPOCH: i64 = 1_767_225_600;

/// Branch names and commit ids reach git as arguments, so anything that could read as an option is
/// refused.
fn branch_name() -> &'static RegExp {
    regexp!(r"^(?![-./])(?!.*(?:\.\.|\/\/|@\{|\.lock$|[./]$))[\w./-]+$")
}

fn file_name() -> &'static RegExp {
    regexp!(r"^(?!.*(?:\.\.|\/\/))[\w@+-][\w ./@+-]*(?<!\/)$")
}

fn commit_id() -> &'static RegExp {
    regexp!("^[0-9a-f]{40}([0-9a-f]{24})?$")
}

fn checked<'a>(pattern: &RegExp, value: &'a str, what: &str) -> &'a str {
    assert!(pattern.test(value), "not a {what}: {value:?}");
    value
}

pub struct BareRemote {
    root: TempDir,
    /// The bare repository's directory.
    pub dir: PathBuf,
    /// A `file:` URL for `git push` and `git clone`.
    pub url: String,
    pub default_branch: String,
    /// The first commit on the default branch.
    pub seed: String,
    pub env: BTreeMap<String, String>,
    ticks: Cell<i64>,
    clones: Cell<u32>,
}

impl BareRemote {
    pub fn new() -> Self {
        Self::with_files(&[("README.md", "# fixture\n")])
    }

    pub fn with_files(files: &[(&str, &str)]) -> Self {
        Self::on("main", files)
    }

    /// A remote whose default branch has another name.
    pub fn on(default_branch: &str, files: &[(&str, &str)]) -> Self {
        checked(branch_name(), default_branch, "branch name");
        let root = tempfile::Builder::new()
            .prefix("orrery-bare-remote-")
            .tempdir_in(real_path(std::env::temp_dir()))
            .unwrap();
        let empty_config = root.path().join("empty.gitconfig");
        std::fs::write(&empty_config, "").unwrap();
        let inherited = |name: &str| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned());
        let env = [
            ("PATH", inherited("PATH").unwrap_or_default().as_str()),
            ("HOME", root.path().to_str().unwrap()),
            ("LANG", "C"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", empty_config.to_str().unwrap()),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_AUTHOR_NAME", "Orrery Fixture"),
            ("GIT_AUTHOR_EMAIL", "fixture@example.invalid"),
            ("GIT_COMMITTER_NAME", "Orrery Fixture"),
            ("GIT_COMMITTER_EMAIL", "fixture@example.invalid"),
            ("GIT_CONFIG_COUNT", "3"),
            ("GIT_CONFIG_KEY_0", "maintenance.auto"),
            ("GIT_CONFIG_VALUE_0", "false"),
            ("GIT_CONFIG_KEY_1", "gc.auto"),
            ("GIT_CONFIG_VALUE_1", "0"),
            ("GIT_CONFIG_KEY_2", "core.autocrlf"),
            ("GIT_CONFIG_VALUE_2", "false"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
        let dir = root.path().join("remote.git");
        let mut remote = BareRemote {
            url: Url::from_file_path(&dir).unwrap().into(),
            dir,
            root,
            default_branch: default_branch.to_owned(),
            seed: String::new(),
            env: env.into(),
            ticks: Cell::new(0),
            clones: Cell::new(0),
        };
        let system_root = inherited("SYSTEMROOT").map(|value| ("SYSTEMROOT".to_owned(), value));
        remote.env.extend(system_root);
        let init = format!("--initial-branch={default_branch}");
        let dir = remote.dir.to_str().unwrap();
        remote.run(&["init", "--bare", "-q", &init, dir], remote.root.path(), &[], None);
        let files: Vec<_> = files.iter().map(|(path, text)| (*path, Some(*text))).collect();
        remote.seed = remote.build(None, &files, "seed");
        remote.git(&["update-ref", &format!("refs/heads/{default_branch}"), &remote.seed, ""]);
        remote
    }

    /// What a git command in the bare repository printed.
    pub fn git(&self, args: &[&str]) -> String {
        self.run(args, &self.dir, &[], None)
    }

    /// What a git command in `cwd` printed.
    pub fn git_in(&self, cwd: &Path, args: &[&str]) -> String {
        self.run(args, cwd, &[], None)
    }

    fn run(&self, args: &[&str], cwd: &Path, extra: &[(&str, &str)], input: Option<&str>) -> String {
        let mut child = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(&self.env)
            .envs(extra.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A git that ends before reading its input is answered by its exit code.
        let _ = child
            .stdin
            .take()
            .unwrap()
            .write_all(input.unwrap_or_default().as_bytes());
        let output = child.wait_with_output().unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "git {} exited {}: {errors}",
            args.join(" "),
            output.status
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// The commit `refs/heads/<branch>` names, or `None` when there is no such branch.
    pub fn head(&self, branch: &str) -> Option<String> {
        let name = format!("refs/heads/{}", checked(branch_name(), branch, "branch name"));
        // `for-each-ref` matches a pattern up to a slash, so `refs/heads/a` also lists `refs/heads/a/b`.
        let listed = self.git(&["for-each-ref", "--format=%(objectname) %(refname)", &name]);
        let mut named = listed.lines().filter_map(|line| line.split_once(' '));
        named.find(|(_, found)| *found == name).map(|(id, _)| id.to_owned())
    }

    /// Commit `files` (`None` removes one) on top of `branch` and move the branch to it.
    pub fn commit(&self, branch: &str, files: &[(&str, Option<&str>)]) -> String {
        let current = self
            .head(branch)
            .unwrap_or_else(|| panic!("no branch {branch}, and no commit to start it from"));
        self.advance(branch, &current, &current, files)
    }

    /// Start `branch` with a commit of `files` on top of `from`.
    pub fn branch(&self, branch: &str, from: &str, files: &[(&str, &str)]) -> String {
        assert_eq!(
            self.head(branch),
            None,
            "branch {branch} exists; `branch` only starts a new one"
        );
        checked(commit_id(), from, "commit id");
        let files: Vec<_> = files.iter().map(|(path, text)| (*path, Some(*text))).collect();
        self.advance(branch, from, "", &files)
    }

    fn advance(&self, branch: &str, parent: &str, current: &str, files: &[(&str, Option<&str>)]) -> String {
        let created = self.build(Some(parent), files, &format!("change {branch}"));
        // The expected old value makes this a compare-and-swap, like a real concurrent push.
        self.git(&["update-ref", &format!("refs/heads/{branch}"), &created, current]);
        created
    }

    /// A commit of `parent`'s tree with `files` applied, built in a scratch index.
    fn build(&self, parent: Option<&str>, files: &[(&str, Option<&str>)], message: &str) -> String {
        self.ticks.set(self.ticks.get() + 1);
        let index = self.root.path().join(format!("index-{}", self.ticks.get()));
        let index_file = [("GIT_INDEX_FILE", index.to_str().unwrap())];
        let staged = |args: &[&str], input: Option<&str>| self.run(args, &self.dir, &index_file, input);
        staged(&["read-tree", parent.unwrap_or("--empty")], None);
        for (path, content) in files {
            // The path goes into `--cacheinfo` and a line of `--index-info`.
            assert!(file_name().test(path), "bad path {path:?}");
            match content {
                // `--force-remove` wants a work tree; a mode-0 entry removes the path without one.
                None => {
                    let entry = format!("0 {}\t{path}\n", "0".repeat(40));
                    staged(&["update-index", "--index-info"], Some(&entry))
                }
                Some(content) => {
                    let blob = self.run(&["hash-object", "-w", "--stdin"], &self.dir, &[], Some(content));
                    let entry = format!("100644,{blob},{path}");
                    staged(&["update-index", "--add", "--cacheinfo", &entry], None)
                }
            };
        }
        let tree = staged(&["write-tree"], None);
        std::fs::remove_file(&index).unwrap();
        let date = format!("@{} +0000", EPOCH + self.ticks.get());
        let dates = [
            ("GIT_AUTHOR_DATE", date.as_str()),
            ("GIT_COMMITTER_DATE", date.as_str()),
        ];
        let mut args = vec!["commit-tree", &tree];
        args.extend(parent.iter().flat_map(|parent| ["-p", parent]));
        args.extend(["-m", message]);
        self.run(&args, &self.dir, &dates, None)
    }

    /// Clone into a new directory, which goes with this value.
    pub fn clone_to_disk(&self) -> PathBuf {
        self.clones.set(self.clones.get() + 1);
        let target = self.root.path().join(format!("clone-{}", self.clones.get()));
        let args = ["clone", "-q", &self.url, target.to_str().unwrap()];
        self.git_in(self.root.path(), &args);
        target
    }
}

impl Default for BareRemote {
    fn default() -> Self {
        Self::new()
    }
}

/// Create `branch` on the remote with one commit of `files` over the seed, or of a file of its own
/// when there are none, and open `pull` for it, whose `head` and `sha` this fills in.
pub fn open_pull_request_on_remote<'a>(
    github: &FakeGitHub,
    remote: &BareRemote,
    repository_id: i64,
    branch: &'a str,
    files: &[(&str, &str)],
    pull: Pull<'a>,
) -> FakePullRequest {
    assert_eq!(remote.head(branch), None, "branch {branch} already exists");
    let name = format!("{}.txt", regexp!(r"[^\w.-]", "g").replace(branch, "_"));
    let content = format!("{branch}\n");
    let own = [(name.as_str(), content.as_str())];
    let sha = remote.branch(branch, &remote.seed, if files.is_empty() { &own } else { files });
    github.open_pull_request(
        repository_id,
        Pull {
            head: branch,
            sha,
            ..pull
        },
    )
}

/// Point the pull request's head at what its branch names on the remote now, as GitHub does after a
/// push.
pub fn sync_head(github: &FakeGitHub, remote: &BareRemote, repository_id: i64, number: i64) -> FakePullRequest {
    let branch = github.pull_request(repository_id, number).head_ref;
    let sha = remote.head(&branch);
    let sha = sha.unwrap_or_else(|| panic!("branch {branch} is gone from the remote"));
    github.move_head(repository_id, number, &sha)
}
