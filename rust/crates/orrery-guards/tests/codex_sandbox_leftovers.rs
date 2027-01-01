//! Which directories `clear_codex_sandbox_leftovers` removes from a workspace (#1068), against a
//! registry written here the way Codex 0.180.0's sandbox helper writes its own.
//!
//! From packages/agents/test/codex-sandbox-leftovers-1068.test.ts.
#![cfg(target_os = "linux")]

use std::fs::{
    File, Permissions, create_dir, create_dir_all, metadata, read_dir, remove_dir, remove_dir_all, remove_file, rename,
    set_permissions, write,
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

    /// A directory as the helper makes it, used by the process `pid` and recorded as `recorded`.
    fn made_as(&self, name: &str, pid: u32, recorded: &str) -> PathBuf {
        self.dir(name);
        let entry = self.entry_of(name);
        create_dir(&entry).expect("its entry");
        write(entry.join("name"), recorded).expect("its name");
        write(entry.join(pid.to_string()), "synthetic\n").expect("its marker");
        entry
    }

    fn made(&self, name: &str) -> PathBuf {
        self.made_as(name, GONE, name)
    }

    fn entry_of(&self, name: &str) -> PathBuf {
        let leaf = metadata(self.workspace.join(name)).expect("the directory");
        let dir = metadata(&self.workspace).expect("the workspace");
        let entry = format!("object-{}-{}-{}-{}", dir.dev(), dir.ino(), leaf.dev(), leaf.ino());
        self.registry.join(entry)
    }

    /// Marks the directory as used by a helper that found it there, in the entry by its path.
    fn borrowed(&self, name: &str, pid: u32) {
        let entry = self.registry.join(fnv(&self.workspace.join(name)));
        create_dir(&entry).expect("its entry");
        write(entry.join(pid.to_string()), "existing\n").expect("its marker");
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

    fn entries(&self, dir: &str) -> Vec<String> {
        names(&self.workspace.join(dir))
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
    left.made_as(".codex", GONE, ".Codex");
    let elsewhere = left.parent.join("elsewhere");
    create_dir(&elsewhere).unwrap();
    symlink(&elsewhere, left.workspace.join(".aws")).unwrap();
    left.made("node_modules");
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".aws", ".codex", ".git", "node_modules"]);
}

#[test]
fn keeps_one_a_sandbox_still_running_uses_whether_it_made_the_directory_or_found_it_there() {
    let left = Left::new();
    let here = std::process::id();
    left.made_as(".git", here, ".git");
    left.made(".codex");
    left.borrowed(".codex", here);
    left.made(".aws");
    assert_eq!(left.clear(), [".aws"]);
    assert_eq!(left.left(), [".codex", ".git"]);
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
fn keeps_a_directory_that_took_the_place_of_codexs_between_the_check_and_the_removal() {
    let left = Left::new();
    left.made(".git");
    // The last moment there is: as the script moves what it has just checked.
    left.shim(
        "mv",
        r#"[ "$COUNT" != 1 ] || { rmdir .git && mkdir .git; }; exec "$REAL" "$@""#,
    );
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn keeps_both_when_yet_another_takes_the_name_before_the_replacement_is_put_back_and_says_where() {
    let left = Left::new();
    left.made(".git");
    left.shim(
        "mv",
        r#"case "$COUNT" in 1) rmdir .git && mkdir .git ;; 2) mkdir .git && : >.git/HEAD ;; esac; exec "$REAL" "$@""#,
    );
    assert_eq!(left.clear(), NONE);
    let there = left.left();
    let [git, held] = there.as_slice() else {
        panic!("{there:?}")
    };
    assert_eq!(git, ".git");
    assert_eq!(left.entries(".git"), ["HEAD"]);
    assert_eq!(left.entries(held), [".git"]);
    let said = left.lines.all();
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].level, LogLevel::Warn);
    assert_eq!(said[0].fields["held"], serde_json::json!([format!("./{held}/.git")]));
}

#[test]
fn puts_back_a_directory_that_got_something_in_it_meanwhile() {
    let left = Left::new();
    left.made(".git");
    left.shim("mv", r#"[ "$COUNT" != 1 ] || : >.git/HEAD; exec "$REAL" "$@""#);
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
    assert_eq!(left.entries(".git"), ["HEAD"]);
}

#[test]
fn keeps_one_whose_maker_holds_its_markers_lock_though_its_process_id_is_nobodys_here() {
    let left = Left::new();
    let holder = holding(&left.made(".git").join(GONE.to_string()));
    let removed = left.clear();
    let_go(holder);
    assert_eq!(removed, NONE);
    assert_eq!(left.left(), [".git"]);
}

#[test]
fn keeps_one_whose_use_it_cannot_rule_out_an_unreadable_process_an_unknown_marker_a_link() {
    let left = Left::new();
    left.made_as(".git", std::process::id(), ".git");
    write(left.made(".aws").join("unknown"), "").unwrap();
    left.made(".codex");
    let by_path = left.registry.join(fnv(&left.workspace.join(".codex")));
    symlink(&left.registry, by_path).unwrap();
    left.shim("cat", r#"case "$*" in /proc/*) exit 1 ;; *) exec "$REAL" "$@" ;; esac"#);
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".aws", ".codex", ".git"]);
}

#[test]
fn believes_that_a_marker_without_a_lock_is_a_dead_processs_only_where_every_process_is_seen() {
    let left = Left::new();
    left.made(".git");
    left.borrowed(".git", GONE);
    left.shim("readlink", "echo 'pid:[4026532000]'");
    assert_eq!(left.clear(), NONE);
    left.shim("readlink", "echo 'pid:[4026531836]'");
    // A container's process: another id out here, the marker's id in there.
    let inside = format!(r#"case "$*" in */status*) printf 'NSpid:\t10\t{GONE}\n' ;; *) exec "$REAL" "$@" ;; esac"#);
    left.shim("cat", &inside);
    assert_eq!(left.clear(), NONE);
    assert_eq!(left.left(), [".git"]);
    remove_file(left.parent.join("bin/cat")).unwrap();
    assert_eq!(left.clear(), [".git"]);
    assert_eq!(left.left(), NONE);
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
