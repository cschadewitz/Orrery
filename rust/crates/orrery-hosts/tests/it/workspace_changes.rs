//! What git calls changed in a run's workspace (#2544), with real repositories: committed, staged,
//! edited, renamed, deleted, ignored and untracked files, names that are not text, submodules, and a
//! repository whose own configuration names programs. Each such program only makes a marker file.
//!
//! On Linux, which is where a listing is given at all.
//!
//! From packages/agents/test/workspace-changes-2544.test.ts.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::symlink;
use std::pin::Pin;
use std::process::Command;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::SystemTime;

use orrery_base::child_process::{ChildParts, ProcessExit, SpawnError};
use orrery_base::{ChildProcess, Promise, SpawnOptions, json, process_env};
use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_contracts::agents::{AgentHost as _, ChangesGap, WorkspaceChanges, WorkspaceChangesRequest};
use orrery_hosts::workspace_changes::workspace_changes;
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_js::buffer;
use orrery_testkit::{TempWorkspace, local, until};
use orrery_vectors::{Answer, Oracle, load};
use pretty_assertions::assert_eq;
use serde_json::Value;
use tokio::io::{AsyncRead, ReadBuf};

const WHOLE: WorkspaceChanges = WorkspaceChanges::Listed { gaps: Vec::new() };

fn listed(gaps: &[ChangesGap]) -> WorkspaceChanges {
    WorkspaceChanges::Listed { gaps: gaps.to_vec() }
}

/// A repository `repo` with one commit, and the worktree `ws` of it that is the run's workspace.
struct Checkout {
    dir: TempWorkspace,
    base: String,
    /// What the listing is started with, over this process's own.
    env: RefCell<Vec<(String, String)>>,
}

impl Checkout {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        for name in ["tmp", "home"] {
            fs::create_dir(dir.join(name)).unwrap();
        }
        let mut made = Checkout {
            dir,
            base: String::new(),
            env: RefCell::default(),
        };
        made.set("TMPDIR", &made.p("tmp"));
        made.set("HOME", &made.p("home"));
        made.repository("repo", &[]);
        for name in ["kept.txt", "edited.txt", "deleted.txt", "old-name.txt"] {
            let text = format!("{name} as it was, long enough to be found again when it is renamed\n");
            made.write(&format!("repo/{name}"), &text);
        }
        made.write("repo/.gitignore", "*.log\n");
        made.base = made.commit("repo", "one");
        let ws = made.p("ws");
        made.git("repo", &["worktree", "add", "-q", "-b", "run", &ws, &made.base]);
        made
    }

    fn p(&self, path: &str) -> String {
        self.dir.join(path).to_str().unwrap().to_owned()
    }

    fn write(&self, path: &str, text: &str) {
        self.dir.write(path, text);
    }

    fn set(&self, name: &str, value: &str) {
        self.env.borrow_mut().push((name.to_owned(), value.to_owned()));
    }

    /// Puts a program before every other one of its name.
    fn stand_in(&self, name: &str, script: &str) {
        self.dir.script(&format!("bin/{name}"), script);
        let path = std::env::var("PATH").unwrap();
        self.set("PATH", &format!("{}:{path}", self.p("bin")));
    }

    fn environment(&self) -> Vec<(String, String)> {
        let ours = process_env().into_iter().filter(|(name, _)| name != "XDG_CONFIG_HOME");
        ours.chain(self.env.borrow().iter().cloned()).collect()
    }

    fn try_git(&self, cwd: &str, args: &[&str]) -> std::process::Output {
        let mut git = Command::new("git");
        git.args(["-c", "protocol.file.allow=always"]).args(args);
        git.current_dir(self.p(cwd)).env("HOME", self.p("home"));
        git.env_remove("XDG_CONFIG_HOME").output().unwrap()
    }

    fn git(&self, cwd: &str, args: &[&str]) -> String {
        let output = self.try_git(cwd, args);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {said}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn repository(&self, path: &str, init: &[&str]) {
        fs::create_dir_all(self.p(path)).unwrap();
        self.git(path, &[&["init", "-q"], init].concat());
        self.git(path, &["config", "user.email", "test@example.com"]);
        self.git(path, &["config", "user.name", "Test"]);
    }

    fn commit(&self, path: &str, message: &str) -> String {
        self.git(path, &["add", "-A"]);
        self.git(path, &["commit", "-qm", message]);
        self.git(path, &["rev-parse", "HEAD"])
    }

    fn request(&self) -> WorkspaceChangesRequest {
        WorkspaceChangesRequest {
            root: self.p("ws"),
            base: self.base.clone(),
            ..WorkspaceChangesRequest::default()
        }
    }

    fn start(&self, script: &str, args: &[&str]) -> Result<ChildProcess, SpawnError> {
        let options = SpawnOptions {
            env: Some(self.environment()),
            ..SpawnOptions::default()
        };
        ChildProcess::spawn("sh", &[&["-c", script, "orrery"], args].concat(), &options)
    }

    /// The answer, and the names in order, those that are no text last.
    async fn changes(&self, request: &WorkspaceChangesRequest) -> (WorkspaceChanges, Vec<Option<String>>) {
        let names = RefCell::new(Vec::new());
        let name = |name: Option<&str>| names.borrow_mut().push(name.map(str::to_owned));
        let start = |script: &str, args: &[&str]| self.start(script, args);
        let answer = workspace_changes(request, &name, &start).await.unwrap();
        let mut names = names.into_inner();
        names.sort_by_key(|name| (name.is_none(), name.clone()));
        (answer, names)
    }
}

/// `test` in a checkout, after which nothing of any call may be left behind.
fn in_a_checkout(test: impl AsyncFnOnce(&Checkout)) {
    let checkout = Checkout::new();
    local(test(&checkout));
    assert_eq!(checkout.dir.list("tmp"), [""; 0]);
}

fn names(names: &[&str]) -> Vec<Option<String>> {
    names.iter().map(|name| Some((*name).to_owned())).collect()
}

#[test]
fn names_what_was_committed_staged_edited_and_untracked_and_not_what_was_ignored_or_deleted() {
    in_a_checkout(async |at| {
        assert_eq!(at.changes(&at.request()).await, (WHOLE, Vec::new()));
        at.write("ws/committed.txt", "c");
        at.git("ws", &["mv", "old-name.txt", "new-name.txt"]);
        at.commit("ws", "two");
        at.write("ws/edited.txt", "edited");
        at.write("ws/staged.txt", "s");
        at.git("ws", &["add", "staged.txt"]);
        at.write("ws/deep/er/untracked.txt", "u");
        at.write("ws/ignored.log", "i");
        fs::remove_file(at.p("ws/deleted.txt")).unwrap();
        let expected = names(&[
            "committed.txt",
            "deep/er/untracked.txt",
            "edited.txt",
            "new-name.txt",
            "staged.txt",
        ]);
        assert_eq!(at.changes(&at.request()).await, (WHOLE, expected));
    });
}

#[test]
fn honors_the_ignore_files_of_the_checkout_and_of_the_person_and_nothing_else_of_their_configuration() {
    in_a_checkout(async |at| {
        for name in ["ws/one.mine", "ws/two.checkout", "ws/three.default"] {
            at.write(name, "");
        }
        at.write("mine", "*.mine\n");
        at.write("repo/.git/info/exclude", "*.checkout\n");
        at.write(
            "home/.gitconfig",
            &format!("[core]\n\texcludesFile = {}\n", at.p("mine")),
        );
        assert_eq!(at.changes(&at.request()).await.1, names(&["three.default"]));
        fs::remove_file(at.p("home/.gitconfig")).unwrap();
        at.write("home/.config/git/ignore", "*.default\n");
        assert_eq!(at.changes(&at.request()).await.1, names(&["one.mine"]));
    });
}

#[test]
fn gives_names_exactly_and_says_when_one_is_not_text() {
    in_a_checkout(async |at| {
        let odd = [
            " lead",
            "-n",
            "new\nline.txt",
            "quo\"te \\ and $(touch x) `y`.txt",
            "tab\there",
            "é 日本.txt",
        ];
        for name in odd {
            at.write(&format!("ws/{name}"), "");
        }
        let bad = std::ffi::OsStr::from_bytes(b"bad-\xff\xfe");
        fs::write(at.dir.join("ws").join(bad), "").unwrap();
        let mut expected = names(&odd);
        expected.push(None);
        assert_eq!(at.changes(&at.request()).await, (WHOLE, expected));
    });
}

#[test]
fn names_a_link_by_its_own_name_and_does_not_follow_one_out_of_the_folder() {
    in_a_checkout(async |at| {
        at.write("outside/secret.txt", "");
        symlink(at.p("outside"), at.p("ws/out")).unwrap();
        assert_eq!(at.changes(&at.request()).await.1, names(&["out"]));
    });
}

/// A program that says it ran, by making `marker`, and otherwise passes its input on.
fn program(at: &Checkout, path: &str, marker: &str) -> String {
    at.dir.script(path, &format!("echo ran >>'{marker}'\ncat"));
    at.p(path)
}

#[test]
fn does_not_look_into_a_submodule_or_a_repository_in_the_folder_and_says_that_there_are_some() {
    in_a_checkout(async |at| {
        at.repository("library", &[]);
        at.write("library/lib.txt", "l");
        at.commit("library", "library");
        at.repository("ws/own-repository", &[]);
        at.write("ws/own-repository/inside.txt", "");
        let nested = listed(&[ChangesGap::Nested]);
        assert_eq!(at.changes(&at.request()).await, (nested.clone(), Vec::new()));
        fs::remove_dir_all(at.p("ws/own-repository")).unwrap();

        at.git("ws", &["submodule", "add", "-q", &at.p("library"), "vendor"]);
        at.commit("ws", "vendor");
        let marker = at.p("submodule-ran");
        let monitor = program(at, "monitor.sh", &marker);
        at.git("ws/vendor", &["config", "core.fsmonitor", &monitor]);
        at.write("ws/vendor/lib.txt", "edited");
        assert_eq!(at.changes(&at.request()).await, (nested, names(&[".gitmodules"])));
        assert!(!fs::exists(marker).unwrap());
    });
}

#[test]
fn works_in_a_repositorys_own_folder_and_with_sha_256_object_names() {
    in_a_checkout(async |at| {
        at.write("repo/here.txt", "");
        let own = WorkspaceChangesRequest {
            root: at.p("repo"),
            ..at.request()
        };
        assert_eq!(at.changes(&own).await, (WHOLE, names(&["here.txt"])));
        at.repository("sha256", &["--object-format=sha256"]);
        at.write("sha256/a.txt", "a");
        let long = at.commit("sha256", "one");
        assert_eq!(long.len(), 64);
        at.write("sha256/a.txt", "changed");
        at.write("sha256/b.txt", "b");
        let sha256 = WorkspaceChangesRequest {
            root: at.p("sha256"),
            base: long,
            ..at.request()
        };
        assert_eq!(at.changes(&sha256).await, (WHOLE, names(&["a.txt", "b.txt"])));
    });
}

#[test]
fn takes_a_link_for_the_folder_only_where_one_may_be_and_never_follows_one_that_took_its_place() {
    in_a_checkout(async |at| {
        at.write("ws/made.txt", "m");
        symlink(at.p("ws"), at.p("link")).unwrap();
        // A link further up is the host's own, as /tmp is on macOS.
        symlink(at.p(""), at.p("up")).unwrap();
        let root = |root: &str, root_may_be_link| WorkspaceChangesRequest {
            root: at.p(root),
            root_may_be_link,
            ..at.request()
        };
        let made = (WHOLE, names(&["made.txt"]));
        assert_eq!(
            at.changes(&root("link", false)).await,
            (WorkspaceChanges::Gone, Vec::new())
        );
        assert_eq!(at.changes(&root("link", true)).await, made);
        assert_eq!(at.changes(&root("up/ws", false)).await, made);
    });
}

#[test]
fn says_that_there_is_no_checkout_no_folder_or_no_such_commit() {
    in_a_checkout(async |at| {
        let root = |root: &str| WorkspaceChangesRequest {
            root: at.p(root),
            ..at.request()
        };
        fs::create_dir(at.p("plain")).unwrap();
        assert_eq!(at.changes(&root("plain")).await.0, WorkspaceChanges::NoGit);
        assert_eq!(at.changes(&root("nowhere")).await.0, WorkspaceChanges::Gone);
        let no_commit = WorkspaceChangesRequest {
            base: "HEAD; touch x".to_owned(),
            ..at.request()
        };
        let detail = "not a commit id".to_owned();
        assert_eq!(at.changes(&no_commit).await.0, WorkspaceChanges::Failed { detail });
        // A repository without commits: what is there is untracked, and there is nothing to compare with.
        at.repository("empty", &[]);
        at.write("empty/first.txt", "");
        let nothing_to_compare = (listed(&[ChangesGap::Changed]), names(&["first.txt"]));
        assert_eq!(at.changes(&root("empty")).await, nothing_to_compare);
        // The index is not a file git can read.
        at.write("repo/.git/worktrees/ws/index", "not an index");
        let neither = listed(&[ChangesGap::Changed, ChangesGap::Untracked]);
        assert_eq!(at.changes(&at.request()).await.0, neither);
    });
}

/// Everything of a repository that names a program git may run, each leaving a marker of its own.
fn hostile(at: &Checkout) {
    fs::create_dir(at.p("markers")).unwrap();
    let command = |name: &str| program(at, &format!("{name}.sh"), &at.p(&format!("markers/{name}")));
    at.write(
        "repo/.git/included",
        &format!("[core]\n\tpager = {}\n", command("pager")),
    );
    for (key, value) in [
        ("include.path", "included".to_owned()),
        ("core.fsmonitor", command("fsmonitor")),
        ("core.sshCommand", command("ssh")),
        ("core.askPass", command("askpass")),
        ("credential.helper", format!("!{}", command("credential"))),
        ("filter.evil.clean", command("clean")),
        ("filter.evil.smudge", command("smudge")),
        ("filter.evil.process", command("process")),
        ("filter.evil.required", "true".to_owned()),
        ("diff.external", command("diff-external")),
        ("diff.evil.command", command("diff-command")),
        ("diff.evil.textconv", command("textconv")),
        ("core.hooksPath", at.p("hooks")),
        ("remote.origin.promisor", "true".to_owned()),
        ("remote.origin.url", format!("ext::{}", command("transport"))),
        ("protocol.ext.allow", "always".to_owned()),
        ("alias.diff-index", format!("!{}", command("alias"))),
    ] {
        at.git("repo", &["config", key, &value]);
    }
    for hook in ["post-index-change", "reference-transaction", "pre-commit"] {
        program(at, &format!("hooks/{hook}"), &at.p(&format!("markers/hook-{hook}")));
    }
    at.write("ws/.gitattributes", "* filter=evil diff=evil\n");
}

#[test]
fn runs_none_of_the_programs_that_the_repositorys_own_configuration_names() {
    in_a_checkout(async |at| {
        hostile(at);
        at.write("ws/edited.txt", "edited");
        at.write("ws/new.txt", "new");
        // As new as the index, so git reads them to tell whether they changed: through no filter.
        for name in ["kept.txt", "edited.txt"] {
            let path = at.p(&format!("ws/{name}"));
            let file = fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now()).unwrap();
        }
        let (answer, found) = at.changes(&at.request()).await;
        assert_eq!(answer, WHOLE);
        for name in names(&[".gitattributes", "edited.txt", "new.txt"]) {
            assert!(found.contains(&name), "{found:?}");
        }
        assert_eq!(at.dir.list("markers"), [""; 0]);
        // The same configuration does run them when git is simply used in the folder. (The filter does not
        // answer as one, so the command fails; it was started all the same.)
        assert!(!at.try_git("ws", &["add", "new.txt"]).status.success());
        let ran = at.dir.list("markers");
        for name in ["fsmonitor", "process"] {
            assert!(ran.contains(&name.to_owned()), "{ran:?}");
        }
    });
}

#[test]
fn never_gives_git_the_repositorys_configuration_folder_or_environment_only_its_index_and_objects() {
    in_a_checkout(async |at| {
        hostile(at);
        at.set("GIT_CONFIG_COUNT", "1");
        at.set("GIT_CONFIG_KEY_0", "core.fsmonitor");
        at.set("GIT_CONFIG_VALUE_0", &at.p("fsmonitor.sh"));
        at.set("GIT_EXTERNAL_DIFF", &at.p("diff-external.sh"));
        // Stands in for git: writes down what it was started with, and the configuration it would load.
        let log = at.p("calls");
        at.stand_in(
            "git",
            &format!(r#"{{ echo "== $*"; env; echo "-- config"; cat "$GIT_DIR/config"; }} >>'{log}'"#),
        );
        assert_eq!(at.changes(&at.request()).await.0, WHOLE);
        let log = at.dir.read("calls");
        let calls: Vec<&str> = log.split("== ").skip(1).collect();
        let (configs, listing): (Vec<&str>, Vec<&str>) = calls.iter().partition(|call| call.starts_with("config "));
        let first_words: Vec<&str> = listing.iter().filter_map(|call| call.split(' ').next()).collect();
        assert_eq!(first_words, ["diff-index", "ls-files"]);
        for call in listing {
            let (environment, config) = call.split_once("-- config\n").unwrap();
            assert_eq!(config, "[core]\nrepositoryformatversion = 0\nbare = false\n");
            let variables: Vec<(&str, &str)> = environment
                .lines()
                .skip(1)
                .filter_map(|line| line.split_once('='))
                .collect();
            let value = |of: &str| variables.iter().find(|(name, _)| *name == of).map(|(_, value)| *value);
            assert_eq!(value("GIT_CONFIG_NOSYSTEM"), Some("1"));
            assert_eq!(value("GIT_CONFIG_GLOBAL"), Some("/dev/null"));
            assert_eq!(value("GIT_OPTIONAL_LOCKS"), Some("0"));
            assert_eq!(value("GIT_WORK_TREE"), Some(at.p("ws").as_str()));
            for of in ["GIT_DIR", "HOME"] {
                assert!(value(of).unwrap().starts_with(&at.p("tmp")), "{of}");
            }
            for (name, _) in &variables {
                let foreign = [
                    "GIT_CONFIG_COUNT",
                    "GIT_CONFIG_KEY",
                    "GIT_CONFIG_VALUE",
                    "GIT_EXTERNAL",
                    "GIT_ASKPASS",
                    "GIT_SSH",
                ];
                assert!(!foreign.iter().any(|foreign| name.starts_with(foreign)), "{name}");
            }
        }
        // The repository's file is asked for two switches, as true or false, without its includes.
        let asked: Vec<&str> = configs
            .iter()
            .filter_map(|call| call.lines().next())
            .filter(|asked| asked.contains(&at.p("repo")))
            .collect();
        let of_repo = |key: &str| {
            let file = at.p("repo/.git/worktrees/ws/../../config");
            format!("config --file {file} --type=bool --get core.{key}")
        };
        assert_eq!(asked, [of_repo("fileMode"), of_repo("symlinks")]);
    });
}

/// A git that never ends, once it is asked for more than its configuration.
fn endless_git(at: &Checkout) {
    let pid = at.p("pid");
    at.stand_in(
        "git",
        &format!("case $1 in config) exit 1 ;; esac\necho $$ >'{pid}'\nexec sleep 60"),
    );
}

async fn git_has_ended(at: &Checkout) {
    let process = format!("/proc/{}", at.dir.read("pid").trim());
    until(|| !fs::exists(&process).unwrap()).await;
}

#[test]
fn stops_git_at_the_time_limit_and_leaves_nothing_behind() {
    in_a_checkout(async |at| {
        endless_git(at);
        let short = WorkspaceChangesRequest {
            timeout_ms: Some(1000),
            ..at.request()
        };
        assert_eq!(at.changes(&short).await.0, listed(&[ChangesGap::Time]));
        git_has_ended(at).await;
    });
}

#[test]
fn stops_at_the_output_limit() {
    in_a_checkout(async |at| {
        for n in 0..200 {
            at.write(&format!("ws/{}-{n}", "long".repeat(20)), "");
        }
        let little = WorkspaceChangesRequest {
            max_bytes: Some(4096),
            ..at.request()
        };
        let (answer, found) = at.changes(&little).await;
        assert_eq!(answer, listed(&[ChangesGap::Size]));
        assert!(found.len() < 200);
    });
}

#[test]
fn stops_git_and_removes_its_folder_when_the_connection_is_lost() {
    in_a_checkout(async |at| {
        endless_git(at);
        // As sshd does it: what is left of a lost connection is that the script's input ends.
        let start = |script: &str, args: &[&str]| {
            let child = at.start(script, args)?;
            let stdin = child.take_stdin();
            let pid = at.p("pid");
            orrery_base::spawn(async move {
                until(|| fs::exists(&pid).unwrap()).await;
                drop(stdin);
            });
            Ok(child)
        };
        let answer = workspace_changes(&at.request(), &|_| {}, &start).await.unwrap();
        assert!(matches!(answer, WorkspaceChanges::Failed { .. }), "{answer:?}");
        git_has_ended(at).await;
    });
}

/// The caller that asked has gone, as when its request is dropped.
#[test]
fn stops_git_and_removes_its_folder_when_nobody_waits_for_the_answer() {
    in_a_checkout(async |at| {
        endless_git(at);
        let request = at.request();
        tokio::select! {
            _ = at.changes(&request) => panic!("it has no end"),
            () = until(|| fs::exists(at.p("pid")).unwrap()) => {}
        }
        git_has_ended(at).await;
        // Not `list`, which goes into the folders: this one is being removed meanwhile.
        until(|| fs::read_dir(at.p("tmp")).unwrap().next().is_none()).await;
    });
}

#[test]
fn says_why_nothing_answered() {
    local(async {
        let request = WorkspaceChangesRequest {
            root: "/".to_owned(),
            base: "0".repeat(40),
            ..WorkspaceChangesRequest::default()
        };
        let failed = async |start: &dyn Fn(&str, &[&str]) -> Result<ChildProcess, SpawnError>| {
            workspace_changes(&request, &|_| {}, start).await.unwrap()
        };
        let options = SpawnOptions::default();
        let detail = "spawn orrery-no-such-ssh ENOENT".to_owned();
        let missing = failed(&|_, args| ChildProcess::spawn("orrery-no-such-ssh", args, &options)).await;
        assert_eq!(missing, WorkspaceChanges::Failed { detail });
        let detail = "the script ended with 255".to_owned();
        let refused = failed(&|_, _| ChildProcess::spawn("sh", &["-c", "exit 255"], &options)).await;
        assert_eq!(refused, WorkspaceChanges::Failed { detail });
    });
}

#[test]
fn runs_the_same_script_on_an_ssh_host_past_what_its_login_shell_prints() {
    in_a_checkout(async |at| {
        at.write("ws/it's new.txt", "");
        // Stands in for ssh: the last argument is what the remote shell is given.
        let (tmp, home) = (at.p("tmp"), at.p("home"));
        let ssh = at.dir.script(
            "ssh",
            &format!(
                "for last; do :; done\necho \"Welcome to this machine\"\nunset XDG_CONFIG_HOME\n\
                 TMPDIR='{tmp}' HOME='{home}' exec sh -c \"sh -c $last\""
            ),
        );
        let mut spec = SshSpec::new("remote".to_owned(), "invalid".to_owned());
        spec.ssh_binary = ssh.to_str().unwrap().to_owned();
        spec.remote_shell = "sh -c".to_owned();
        let host = SshHost::new(spec, SshHostOptions::default());
        let found = Rc::new(RefCell::new(Vec::new()));
        let name = |name: Option<&str>| found.borrow_mut().push(name.map(str::to_owned));
        let files = host.fs();
        let answer = files.workspace().unwrap().changes(&at.request(), &name).await;
        assert_eq!(answer.unwrap(), WHOLE);
        assert_eq!(*found.borrow(), names(&["it's new.txt"]));
        host.close();
    });
}

/// A child's output, a chunk at each read.
struct Chunks(VecDeque<Vec<u8>>);

impl AsyncRead for Chunks {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, into: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if let Some(chunk) = self.0.pop_front() {
            into.put_slice(&chunk);
        }
        Poll::Ready(Ok(()))
    }
}

/// A child that writes `chunks` and has exited with `code`.
fn saying(chunks: &[Vec<u8>], code: i32) -> ChildProcess {
    ChildProcess::from_parts(ChildParts {
        pid: None,
        stdin: None,
        stdout: Some(Box::new(Chunks(chunks.iter().cloned().collect()))),
        stderr: None,
        exited: Promise::resolved(ProcessExit::code(code)),
        kill: Box::new(|_| {}),
    })
}

fn as_json(answer: &WorkspaceChanges) -> Value {
    match answer {
        WorkspaceChanges::Listed { gaps } => {
            let gaps: Vec<&str> = gaps
                .iter()
                .map(|gap| match gap {
                    ChangesGap::Changed => "changed",
                    ChangesGap::Untracked => "untracked",
                    ChangesGap::Nested => "nested",
                    ChangesGap::Time => "time",
                    ChangesGap::Size => "size",
                })
                .collect();
            json!({ "outcome": "listed", "gaps": gaps })
        }
        WorkspaceChanges::Gone => json!({ "outcome": "gone" }),
        WorkspaceChanges::NoGit => json!({ "outcome": "no-git" }),
        WorkspaceChanges::Failed { detail } => json!({ "outcome": "failed", "detail": detail }),
    }
}

#[test]
fn starts_the_same_script() {
    load("hosts/workspace-list.script").check(|_| {
        let started = RefCell::new(Value::Null);
        let start = |script: &str, args: &[&str]| {
            *started.borrow_mut() = json!({ "script": script, "args": args });
            Ok(saying(&[], 0))
        };
        let request = WorkspaceChangesRequest {
            root_may_be_link: true,
            root: "/ws".to_owned(),
            base: "0".repeat(40),
            ..WorkspaceChangesRequest::default()
        };
        local(async { workspace_changes(&request, &|_| {}, &start).await }).unwrap();
        Answer::json(&*started.borrow())
    });
}

/// Names, words and what is neither, cut into chunks anywhere.
#[test]
fn reads_made_up_output_as_the_typescript_daemon_does() {
    let Some(mut oracle) = Oracle::start("hosts/workspace-list") else {
        return;
    };
    let mut seed = 2544_u32;
    let mut below = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize % n
    };
    let mark: &[u8] = b"\norrery-changes\n";
    let parts: [&[u8]; 18] = [
        b"a.txt\0",
        "\u{e9} \u{65e5}.txt\0".as_bytes(),
        b"new\nline\0",
        b"bad-\xff\xfe\0",
        b"bad-\xff/\0",
        b"own-repository/\0",
        b"\0changed\0",
        b"\0untracked\0",
        b"\0nested\0",
        b"\0gone\0",
        b"\0no-git\0",
        b"\0failed\0",
        b"\0end\0",
        b"\0\0",
        b"\0",
        b"unfinished",
        mark,
        b"\norrery-\norrery-changes",
    ];
    for _ in 0..3000 {
        let mut output = Vec::new();
        for _ in 0..below(3) {
            output.extend_from_slice([&b"Welcome\n"[..], b"\norrery", b"\0", mark][below(4)]);
        }
        if below(8) > 0 {
            output.extend_from_slice(mark);
        }
        for _ in 0..below(9) {
            output.extend_from_slice(parts[below(parts.len())]);
        }
        if below(3) > 0 {
            output.extend_from_slice(b"\0end\0");
        }
        let mut chunks = Vec::new();
        while !output.is_empty() {
            let rest = output.split_off(1 + below(output.len()));
            chunks.push(std::mem::replace(&mut output, rest));
        }
        let code = [0, 1, 255][below(3)];
        let max_bytes = if below(4) == 0 { 10 + below(60) } else { 100_000 };
        let input = json!({
            "chunks": chunks.iter().map(|chunk| buffer::to_base64(chunk)).collect::<Vec<_>>(),
            "code": code,
            "maxBytes": max_bytes,
        });
        let request = WorkspaceChangesRequest {
            root: "/ws".to_owned(),
            base: "0".repeat(40),
            timeout_ms: None,
            max_bytes: Some(max_bytes as u64),
            root_may_be_link: true,
        };
        let found = RefCell::new(Vec::new());
        let name = |name: Option<&str>| found.borrow_mut().push(name.map(str::to_owned));
        let start = |_: &str, _: &[&str]| Ok(saying(&chunks, code));
        let answer = local(async { workspace_changes(&request, &name, &start).await }).unwrap();
        let actual = json!({ "answer": as_json(&answer), "names": *found.borrow() });
        oracle.check("said", &input.to_string(), &Answer::json(&actual));
    }
}
