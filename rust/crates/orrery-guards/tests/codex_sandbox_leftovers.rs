//! Which directories `clear_codex_sandbox_leftovers` removes from a workspace (#1068), against a
//! registry written here the way Codex 0.180.0's sandbox helper writes its own.
//!
//! From packages/agents/test/codex-sandbox-leftovers-1068.test.ts.
#![cfg(target_os = "linux")]

use std::fs::{create_dir, metadata, read_dir, remove_dir_all, remove_file, write};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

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

/// This machine, with a shell that can also be missing.
struct Host {
    spec: HostSpec,
    shell: bool,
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
        sh.args(["-c", command]).stdin(Stdio::piped()).stdout(Stdio::piped());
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
    fn made_as(&self, name: &str, pid: u32, recorded: &str) {
        let leaf = metadata(self.dir(name)).expect("the directory");
        let dir = metadata(&self.workspace).expect("the workspace");
        let entry = format!("object-{}-{}-{}-{}", dir.dev(), dir.ino(), leaf.dev(), leaf.ino());
        let entry = self.registry.join(entry);
        create_dir(&entry).expect("its entry");
        write(entry.join("name"), recorded).expect("its name");
        write(entry.join(pid.to_string()), "synthetic\n").expect("its marker");
    }

    fn made(&self, name: &str) {
        self.made_as(name, GONE, name);
    }

    fn clear_on(&self, shell: bool) -> Vec<String> {
        let host = Host {
            spec: LocalHost::new("local".to_owned()).into(),
            shell,
        };
        let (workspace, parent) = (self.workspace.to_str().unwrap(), self.parent.to_str().unwrap());
        local(async { clear_codex_sandbox_leftovers(&host, workspace, &*self.lines, parent).await })
    }

    fn clear(&self) -> Vec<String> {
        self.clear_on(true)
    }

    fn left(&self) -> Vec<String> {
        let names = read_dir(&self.workspace).expect("the workspace");
        let mut names: Vec<String> = names
            .map(|entry| entry.expect("an entry").file_name().into_string().expect("text"))
            .collect();
        names.sort();
        names
    }
}

const NONE: [&str; 0] = [];

#[test]
fn removes_the_ones_codex_made_and_no_process_uses() {
    let left = Left::new();
    let names = [".agents", ".aws", ".codex", ".git"];
    names.iter().for_each(|name| left.made(name));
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
    let borrowed = left.registry.join(fnv(&left.workspace.join(".codex")));
    create_dir(&borrowed).unwrap();
    write(borrowed.join(here.to_string()), "existing\n").unwrap();
    left.made(".aws");
    assert_eq!(left.clear(), [".aws"]);
    assert_eq!(left.left(), [".codex", ".git"]);
}

#[test]
fn leaves_everything_while_another_holds_codexs_registry_lock_and_says_so() {
    let left = Left::new();
    left.made(".git");
    // It holds the lock until its input ends.
    let mut holder = Command::new("flock")
        .arg(left.registry.join("lock"))
        .args(["sh", "-c", "echo held; read -r _"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("flock");
    let mut held = String::new();
    BufReader::new(holder.stdout.take().unwrap())
        .read_line(&mut held)
        .unwrap();
    let removed = left.clear();
    drop(holder.stdin.take());
    holder.wait().unwrap();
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
