//! Which directories `clear_codex_sandbox_leftovers` removes from a workspace (#1068), against a
//! registry written here the way Codex 0.180.0's sandbox helper writes its own.
//!
//! From packages/agents/test/codex-sandbox-leftovers-1068.test.ts.
#![cfg(target_os = "linux")]

use std::fs::{
    File, Permissions, create_dir, create_dir_all, hard_link, metadata, read_dir, remove_dir, remove_dir_all,
    remove_file, rename, set_permissions, write,
};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use orrery_base::{LogLevel, OrreryError, Result};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, ExecOptions, ExecResult, HostFileSystem, HostSpec, LocalHost,
    SpawnAgentOptions,
};
use orrery_guards::codex_sandbox_leftovers::clear_codex_sandbox_leftovers;
use orrery_testkit::{Lines, TempWorkspace, local, real_path};

/// A process id no process has: above the kernel's highest `pid_max`.
const GONE: u32 = (1 << 22) + 7;

/// This machine, with a shell that can also be missing, and that finds the programs of `bin` first.
struct Host {
    spec: HostSpec,
    shell: bool,
    bin: PathBuf,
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
        unreachable!()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!()
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        if !self.shell {
            return Err(OrreryError::plain("no shell"));
        }
        let mut sh = Command::new("sh");
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").expect("a PATH"));
        sh.args(["-c", command])
            .env("PATH", path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut sh = sh.spawn().expect("a shell");
        let script = options.stdin.expect("the script");
        sh.stdin
            .take()
            .expect("its input")
            .write_all(script.as_bytes())
            .expect("written");
        let output = sh.wait_with_output().expect("its end");
        Ok(ExecResult {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).expect("text"),
            stderr: String::new(),
        })
    }
    fn join_path(&self, _: &[&str]) -> String {
        unreachable!()
    }
}

fn fnv(path: &Path) -> String {
    let text = path.to_str().expect("a UTF-8 path");
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// A workspace and Codex's registry, side by side in a directory of the test's own.
struct Left {
    parent: PathBuf,
    registry: PathBuf,
    workspace: PathBuf,
    lines: Rc<Lines>,
    _dir: TempWorkspace,
}

impl Left {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        let parent = real_path(dir.path());
        let uid = metadata(&parent).expect("the directory").uid();
        let registry = parent.join(format!("codex-bwrap-synthetic-mount-targets-{uid}"));
        // Bytes above ASCII, a space and a quote: the path is hashed as bytes and passed through a shell.
        let workspace = parent.join("wörk 'space");
        create_dir(&registry).expect("the registry");
        create_dir(&workspace).expect("the workspace");
        write(registry.join("lock"), "").expect("the lock");
        Left {
            parent,
            registry,
            workspace,
            lines: Lines::new(),
            _dir: dir,
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        let dir = self.workspace.join(name);
        create_dir(&dir).expect("a directory");
        dir
    }

    /// A directory as the helper makes it, recorded as `recorded`, with the one marker of the process
    /// `pid` in both entries.
    fn made_as(&self, name: &str, recorded: &str, pid: u32) -> PathBuf {
        self.dir(name);
        let (entry, by_path) = (self.entry_of(name), self.by_path(name));
        create_dir_all(&entry).expect("its entry");
        write(entry.join("name"), recorded).expect("its name");
        create_dir_all(&by_path).expect("its entry by path");
        let marker = by_path.join(pid.to_string());
        write(&marker, "synthetic\n").expect("its marker");
        hard_link(marker, entry.join(pid.to_string())).expect("its other link");
        entry
    }

    fn made(&self, name: &str) -> PathBuf {
        self.made_as(name, name, GONE)
    }

    fn by_path(&self, name: &str) -> PathBuf {
        self.registry.join(fnv(&self.workspace.join(name)))
    }

    fn entry_of(&self, name: &str) -> PathBuf {
        let leaf = metadata(self.workspace.join(name)).expect("the directory");
        let dir = metadata(&self.workspace).expect("the workspace");
        let entry = format!("object-{}-{}-{}-{}", dir.dev(), dir.ino(), leaf.dev(), leaf.ino());
        self.registry.join(entry)
    }

    /// Marks the directory as used by a later helper that found it there, which holds no lock.
    fn borrowed(&self, name: &str, pid: u32) {
        write(self.by_path(name).join(pid.to_string()), "existing\n").expect("its marker");
    }

    /// The script finds `body` in place of the program `name`: how a test acts between two of its
    /// steps. `"$REAL"` is the program itself, `"$COUNT"` says which call it is.
    fn shim(&self, name: &str, body: &str) {
        let bin = self.parent.join("bin");
        create_dir_all(&bin).expect("a directory");
        let text = format!(
            "#!/bin/bash\nREAL=\"$(PATH=\"${{PATH#*:}}\" command -v {name})\"; calls=\"$0.calls\"; echo >>\"$calls\"; \
             COUNT=\"$(wc -l <\"$calls\")\"\n{body}\n"
        );
        write(bin.join(name), text).expect("a program");
        set_permissions(bin.join(name), Permissions::from_mode(0o755)).expect("one that runs");
    }

    fn clear_on(&self, shell: bool) -> Vec<String> {
        let host = Host {
            spec: LocalHost::new("local".to_owned()).into(),
            shell,
            bin: self.parent.join("bin"),
        };
        let (workspace, parent) = (self.workspace.to_str().unwrap(), self.parent.to_str().unwrap());
        local(async { clear_codex_sandbox_leftovers(&host, workspace, &*self.lines, parent).await })
    }

    fn clear(&self) -> Vec<String> {
        self.clear_on(true)
    }

    fn left(&self) -> Vec<String> {
        names(&self.workspace)
    }
}

fn names(dir: &Path) -> Vec<String> {
    let names = read_dir(dir).expect("the directory");
    let mut names: Vec<String> = names
        .map(|entry| entry.expect("an entry").file_name().into_string().expect("text"))
        .collect();
    names.sort();
    names
}

/// A process that holds the lock of `file` until its input ends.
fn holding(file: &Path) -> Child {
    let mut holder = Command::new("flock")
        .arg(file)
        .args(["sh", "-c", "echo held; read -r _"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("flock");
    let mut held = String::new();
    let said = holder.stdout.take().expect("its output");
    BufReader::new(said).read_line(&mut held).expect("its word");
    holder
}

fn let_go(mut holder: Child) {
    drop(holder.stdin.take());
    holder.wait().expect("its end");
}

const NONE: [&str; 0] = [];

#[test]
fn removes_the_ones_codex_made_and_no_process_uses() {
    let left = Left::new();
    let names = [".agents", ".aws", ".codex", ".git"];
    for name in names {
        left.made(name);
    }
    assert_eq!(left.clear(), names);
    assert_eq!(left.left(), NONE);
    let said = left.lines.all();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].level, LogLevel::Info);
    assert_eq!(said[0].fields["removed"], serde_json::json!(names));
}

#[test]
fn keeps_an_empty_directory_codex_has_no_record_of_making() {
    let left = Left::new();
    left.dir(".git");
    // A record for another directory that had the name before.
    let other = left.registry.join("object-1-2-3-4");
    create_dir(&other).unwrap();
    write(other.join("name"), ".git").unwrap();
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn keeps_one_that_holds_something_one_recorded_under_another_name_and_one_behind_a_link() {
    let left = Left::new();
    left.made(".git");
    write(left.workspace.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    left.made_as(".codex", ".Codex", GONE);
    let elsewhere = left.parent.join("elsewhere");
    create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, left.workspace.join(".aws")).unwrap();
    left.made("node_modules");
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".aws", ".codex", ".git", "node_modules"]);
}

#[test]
fn removes_the_next_one_of_a_name_too_though_the_markers_of_the_last_one_are_still_there() {
    let left = Left::new();
    left.made(".git");
    assert_eq!(left.clear(), [".git"]);
    left.made_as(".git", ".git", GONE + 1);
    assert_eq!(left.clear(), [".git"]);
    assert_eq!(left.left(), NONE);
}

#[test]
fn keeps_one_whose_maker_still_runs_by_its_lock_and_not_its_process_id() {
    let left = Left::new();
    let holder = holding(&left.made(".git").join(GONE.to_string()));
    left.made(".aws");
    let removed = left.clear();
    let_go(holder);
    assert_eq!(removed, [".aws"]);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn keeps_one_that_a_later_helper_found_there_whether_that_one_seems_to_run_or_not() {
    let left = Left::new();
    left.made(".codex");
    left.borrowed(".codex", std::process::id());
    left.made(".git");
    left.borrowed(".git", GONE + 1);
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".codex", ".git"]);
}

#[test]
fn keeps_one_with_the_marker_of_an_older_helper_which_holds_no_lock_on_it() {
    let left = Left::new();
    left.made(".git");
    write(left.by_path(".git").join((GONE + 1).to_string()), "synthetic\n").unwrap();
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn keeps_a_later_directory_that_got_the_inode_number_of_one_codex_made() {
    let left = Left::new();
    let entry = left.made(".git");
    remove_dir(left.workspace.join(".git")).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    left.dir(".git");
    // Whatever number the file system gave it, the old record is now this directory's by number.
    let now = left.entry_of(".git");
    if entry != now {
        rename(&entry, &now).unwrap();
    }
    // A record written long after the directory was born is not about its making either.
    let late = File::options()
        .write(true)
        .open(left.made(".aws").join("name"))
        .unwrap();
    late.set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".aws", ".git"]);
}

#[test]
fn removes_nothing_where_the_file_system_does_not_say_when_a_directory_was_born() {
    let left = Left::new();
    left.made(".git");
    left.shim(
        "stat",
        r#"case "$*" in *%W*) echo "0 -" ;; *) exec "$REAL" "$@" ;; esac"#,
    );
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn keeps_a_directory_that_took_the_place_of_codexs_after_it_was_checked() {
    let left = Left::new();
    left.made(".git");
    // As the script looks for users of the directory it has opened.
    left.shim(
        "flock",
        r#"[ "$COUNT" != 2 ] || { rmdir .git && mkdir .git; }; exec "$REAL" "$@""#,
    );
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn never_touches_one_with_something_in_it_though_it_was_empty_until_the_last_moment() {
    let left = Left::new();
    left.made(".git");
    left.shim("rmdir", r#": >.git/HEAD; exec "$REAL" "$@""#);
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
    assert_eq!(names(&left.workspace.join(".git")), ["HEAD"]);
}

#[test]
fn keeps_one_whose_use_it_cannot_rule_out() {
    let left = Left::new();
    // An unknown marker, and an entry that is a link.
    write(left.made(".aws").join("unknown"), "").unwrap();
    left.made(".codex");
    let elsewhere = left.registry.join("elsewhere");
    rename(left.by_path(".codex"), &elsewhere).unwrap();
    symlink(&elsewhere, left.by_path(".codex")).unwrap();
    assert_eq!(left.clear(), NONE);
    // A marker that cannot be read.
    left.made(".git");
    left.shim(
        "cat",
        &format!(r#"case "$*" in */{GONE}) exit 1 ;; *) exec "$REAL" "$@" ;; esac"#),
    );
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".aws", ".codex", ".git"]);
}

#[test]
fn leaves_everything_while_another_holds_codexs_registry_lock_and_says_so() {
    let left = Left::new();
    left.made(".git");
    let holder = holding(&left.registry.join("lock"));
    let removed = left.clear();
    let_go(holder);
    assert_eq!(removed, NONE);
    let said = left.lines.all();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].level, LogLevel::Warn);
    assert_eq!(said[0].fields["code"], 3);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn does_nothing_without_a_registry_of_this_users_and_never_fails() {
    let left = Left::new();
    left.made(".git");
    remove_file(left.registry.join("lock")).unwrap();
    assert_eq!(left.clear(), NONE);
    remove_dir_all(&left.registry).unwrap();
    symlink(&left.parent, &left.registry).unwrap();
    assert_eq!(left.clear(), NONE);
    assert!(left.lines.all().is_empty());
    assert_eq!(left.clear_on(false), NONE);
    let said = left.lines.all();
    assert_eq!(said[0].fields["error"]["message"], "no shell");
    assert_eq!(left.left(), [".git"]);
}
