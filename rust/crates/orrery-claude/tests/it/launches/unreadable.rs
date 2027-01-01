//! A failed read is not proof that a process is gone (#1953, #1954): what a stop confirms and what the sweep
//! after a crash does while `/proc` or a record cannot be read. The processes are real; only the named reads
//! fail: with EMFILE, as when the daemon has no file descriptor left, or with EACCES, as for a process Orrery
//! is not permitted to read.
//!
//! From packages/agents/test/claude-sdk-launches-unreadable-1954.test.ts. Its last case, a `/proc` that hides
//! other users' processes, is beside the code.

use std::collections::HashMap;
use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;

use orrery_base::{Promise, json, silent_logger};
use orrery_claude::host_grants::{ConfirmClaudeSdkStopped, confirm_claude_sdk_stopped};
use orrery_claude::launches::{LeftClaudeCode, StartedClaudeLaunch, record_claude_launch, stop_left_claude_code};
use orrery_claude::process::{OwnedClaudeProcess, OwnedClaudeProcessOptions, SpawnOptions};
use orrery_claude::process_group::ProcessGroupFound::{Gone, Unknown};
use orrery_claude::remote::CLAUDE_SDK_LAUNCH_VARIABLE;
use orrery_js::json::stringify;
use orrery_sys::NodeError;
use orrery_sys::fs::faults;
use orrery_testkit::{Lines, until};
use pretty_assertions::assert_eq;

use super::records;
use crate::support::{TempDir, run};

/// The paths whose reads fail now on this test's thread, and with what.
struct Failing {
    paths: Arc<Mutex<HashMap<String, &'static str>>>,
    _hook: faults::Guard,
}

impl Failing {
    fn new() -> Self {
        let paths: Arc<Mutex<HashMap<String, &'static str>>> = Arc::default();
        let (failing, test) = (paths.clone(), thread::current().id());
        let hook = faults::on(move |call| {
            if thread::current().id() != test || !matches!(call.syscall, "open" | "scandir") {
                return None;
            }
            let code = failing.lock().unwrap().get(call.path).copied()?;
            Some(NodeError::of(code, call.syscall))
        });
        Failing { paths, _hook: hook }
    }

    fn fail(&self, path: impl Into<String>) {
        self.paths.lock().unwrap().insert(path.into(), "EMFILE");
    }

    fn deny(&self, pids: &[u32]) {
        let mut paths = self.paths.lock().unwrap();
        paths.extend(pids.iter().map(|pid| (format!("/proc/{pid}/environ"), "EACCES")));
    }

    fn clear(&self) {
        self.paths.lock().unwrap().clear();
    }
}

fn token() -> String {
    "a".repeat(32)
}

/// A child of the test, ended and reaped with it.
struct Waiting {
    child: Child,
    said: BufReader<ChildStdout>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.end();
    }
}

impl Waiting {
    fn start(code: &str, marker: Option<&str>) -> Self {
        let mut command = Command::new("node");
        command
            .args(["-e", code])
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap());
        if let Some(marker) = marker {
            command.env(CLAUDE_SDK_LAUNCH_VARIABLE, marker);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let said = BufReader::new(child.stdout.take().unwrap());
        let mut started = Waiting { child, said };
        started.line();
        started
    }

    /// A program that only waits, carrying the marker.
    fn marked(marker: &str) -> Self {
        Self::start("console.log(1); setInterval(() => {}, 1e6)", Some(marker))
    }

    /// A process with a child on demand, as a shell or a service has: see [`Waiting::a_child`].
    fn parent(marker: Option<&str>) -> Self {
        let code = r#"
            const { spawn } = require("node:child_process");
            const waits = "console.log(process.pid); setInterval(() => {}, 1e6)";
            process.stdin.on("data", () => {
              const c = spawn(process.execPath, ["-e", waits], { env: {}, stdio: ["ignore", "inherit", "ignore"] });
              process.on("SIGTERM", () => { c.kill("SIGKILL"); process.exit(); });
            });
            console.log("up");"#;
        Self::start(code, marker)
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.said.read_line(&mut line).unwrap();
        line.trim().to_owned()
    }

    /// Starts a child of its own, unmarked.
    fn a_child(&mut self) -> u32 {
        self.child.stdin.as_mut().unwrap().write_all(b"x").unwrap();
        self.line().parse().unwrap()
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn start_time(&self) -> String {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.pid())).unwrap();
        let fields = stat.rsplit_once(") ").unwrap().1;
        fields.split(' ').nth(19).unwrap().to_owned()
    }

    fn exited(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }

    /// Ends it, and with SIGTERM the child that a parent started.
    fn end(&mut self) {
        if !self.exited() {
            orrery_sys::process::kill(self.pid().cast_signed(), 15).unwrap();
            self.child.wait().unwrap();
        }
    }
}

/// A record of `claude`, started by the process with this pid and start time.
fn record(dir: &TempDir, claude: &Waiting, owner: (u32, &str)) -> String {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
    let namespace = std::fs::read_link("/proc/self/ns/pid").unwrap();
    let record = json!({
        "version": 1,
        "agentId": "claude",
        "boot": boot.trim(),
        "pidNamespace": namespace.to_str().unwrap(),
        "claude": { "pid": claude.pid(), "start": claude.start_time() },
        "owner": { "pid": owner.0, "start": owner.1 },
    });
    dir.write(&format!("{}.json", token()), &stringify(&record))
}

async fn sweep(dir: &TempDir) -> (usize, usize) {
    let LeftClaudeCode { stopped, left } = stop_left_claude_code(dir.path(), silent_logger()).await;
    (stopped, left)
}

/// One sweep that must signal nothing, keep the record and say so.
async fn sweeps_nothing(dir: &TempDir, claude: &mut Waiting, failing: &Failing) {
    let logged = Lines::new();
    let done = stop_left_claude_code(dir.path(), logged.clone()).await;
    assert_eq!(done, LeftClaudeCode { stopped: 0, left: 1 });
    failing.clear();
    let [line] = &logged.all()[..] else {
        panic!("not one line: {:?}", logged.all())
    };
    assert!(line.message.contains("could not tell"), "{}", line.message);
    assert_eq!(records(dir), [format!("{}.json", token())]);
    assert!(!claude.exited());
}

#[test]
fn signals_nothing_while_the_owner_cannot_be_read_whether_it_runs_or_not() {
    run(async {
        let (dir, failing) = (TempDir::new(), Failing::new());
        let (mut claude, mut owner) = (Waiting::marked(&token()), Waiting::marked(&token()));
        record(&dir, &claude, (owner.pid(), &owner.start_time()));
        let owners = format!("/proc/{}/stat", owner.pid());
        failing.fail(&owners);
        sweeps_nothing(&dir, &mut claude, &failing).await;
        // Readable again: the owner runs, so Claude Code was never left behind.
        assert_eq!(sweep(&dir).await, (0, 0));
        assert!(!claude.exited());

        owner.end();
        failing.fail(&owners);
        sweeps_nothing(&dir, &mut claude, &failing).await;
        // The kept record lets the next start stop it.
        assert_eq!(sweep(&dir).await, (1, 0));
        assert_eq!(records(&dir), [""; 0]);
    });
}

#[test]
fn signals_nothing_and_keeps_the_record_while_claude_code_its_marker_the_record_or_the_boot_cannot_be_read() {
    run(async {
        let (dir, failing) = (TempDir::new(), Failing::new());
        let mut claude = Waiting::marked(&token());
        let file = record(&dir, &claude, (std::process::id(), "1"));
        for path in [
            format!("/proc/{}/stat", claude.pid()),
            format!("/proc/{}/environ", claude.pid()),
            file,
            "/proc/sys/kernel/random/boot_id".to_owned(),
        ] {
            failing.fail(path);
            sweeps_nothing(&dir, &mut claude, &failing).await;
        }
    });
}

#[test]
fn does_not_count_claude_code_as_stopped_when_its_state_cannot_be_read_after_the_signal() {
    run(async {
        let dir = TempDir::new();
        let claude = Waiting::marked(&token());
        record(&dir, &claude, (std::process::id(), "1"));
        // Its marker is the last that is read before the signal: from then on its state cannot be.
        let (stat, environ) = (
            format!("/proc/{}/stat", claude.pid()),
            format!("/proc/{}/environ", claude.pid()),
        );
        let (signalled, test) = (Mutex::new(false), thread::current().id());
        let hook = faults::on(move |call| {
            if thread::current().id() != test {
                return None;
            }
            let mut signalled = signalled.lock().unwrap();
            *signalled |= call.path == environ;
            (*signalled && call.path == stat).then(|| NodeError::of("EMFILE", call.syscall))
        });
        assert_eq!(sweep(&dir).await, (0, 1));
        drop(hook);
        assert_eq!(records(&dir).len(), 1);
    });
}

#[test]
fn says_that_a_launch_it_could_not_read_is_not_recorded() {
    let (dir, failing) = (TempDir::new(), Failing::new());
    let claude = Waiting::marked(&token());
    failing.fail(format!("/proc/{}/stat", claude.pid()));
    let logged = Lines::new();
    let started = StartedClaudeLaunch {
        token: &token(),
        pid: claude.pid(),
        agent_id: "claude",
    };
    let recorded = record_claude_launch(dir.path(), &started, &*logged);
    recorded.forget();
    let [line] = &logged.all()[..] else {
        panic!("not one line: {:?}", logged.all())
    };
    assert!(line.message.contains("could not record"), "{}", line.message);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// A launch that has been stopped, with everything it started.
async fn stopped() -> Rc<OwnedClaudeProcess> {
    let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions::new("claude", "node"));
    let options = SpawnOptions {
        command: "node".to_owned(),
        args: vec!["-e".to_owned(), "setInterval(() => {}, 1e6)".to_owned()],
        cwd: None,
        env: vec![("PATH".to_owned(), std::env::var("PATH").unwrap())],
    };
    let _pipes = process.spawn(options).unwrap();
    process.kill_tree();
    process.exited().await;
    assert_eq!(process.probe_tree(), Gone);
    process
}

/// The answer a revoked host grant waits for: without it no replacement starts.
async fn confirmed(process: &Rc<OwnedClaudeProcess>) -> bool {
    let (killed, probed) = (process.clone(), process.clone());
    let exited: Promise<()> = process.exited();
    let ask = ConfirmClaudeSdkStopped {
        timeout_ms: 200,
        ..ConfirmClaudeSdkStopped::new(
            process.pid(),
            exited,
            Rc::new(move || killed.kill_tree()),
            Rc::new(move || probed.probe_tree()),
        )
    };
    confirm_claude_sdk_stopped(ask).await
}

#[test]
fn does_not_confirm_a_stop_from_a_scan_that_failed_whole_or_in_part() {
    run(async {
        let failing = Failing::new();
        let process = stopped().await;
        let other = Waiting::marked(&token());
        for path in ["/proc".to_owned(), format!("/proc/{}/environ", other.pid())] {
            failing.fail(path);
            assert_eq!(process.probe_tree(), Unknown);
            assert!(!confirmed(&process).await);
            failing.clear();
        }
        assert!(confirmed(&process).await);
    });
}

#[test]
fn ignores_a_process_it_may_not_read_only_when_something_else_shows_it_is_unrelated() {
    run(async {
        let failing = Failing::new();
        // Older than the launch, as a desktop's or a system's services are.
        let mut older = Waiting::parent(None);
        let process = stopped().await;
        // Newer than the launch, but started by one that is older and that never adopts.
        let newer = older.a_child();
        failing.deny(&[older.pid(), newer]);
        assert_eq!(process.probe_tree(), Gone);
        assert!(confirmed(&process).await);
        // Which of the two evidences it was: without the parent's, the newer one is not excluded.
        failing.fail(format!("/proc/{}/stat", older.pid()));
        assert_eq!(process.probe_tree(), Unknown);
        failing.clear();
        older.end();

        // Newer, but its parent carries another launch's marker, as a second session's Claude Code does.
        let mut session = Waiting::parent(Some(&"c".repeat(32)));
        failing.deny(&[session.a_child()]);
        assert_eq!(process.probe_tree(), Gone);
        assert!(confirmed(&process).await);
    });
}

#[test]
fn does_not_confirm_a_stop_while_a_process_it_may_not_read_could_be_the_launchs() {
    run(async {
        let failing = Failing::new();
        let process = stopped().await;
        // Newer than the launch, and its parent is one that a process of the launch can have.
        let mut orphan = Waiting::marked("");
        failing.deny(&[orphan.pid()]);
        assert_eq!(process.probe_tree(), Unknown);
        assert!(!confirmed(&process).await);
        // So could a process that such a one started.
        failing.clear();
        let mut middle = Waiting::parent(None);
        failing.deny(&[middle.a_child()]);
        assert_eq!(process.probe_tree(), Unknown);
        assert!(!confirmed(&process).await);
        middle.end();
        // Once it has exited, it can no longer be one.
        failing.clear();
        failing.deny(&[orphan.pid()]);
        orphan.end();
        until(|| process.probe_tree() == Gone).await;
        assert!(confirmed(&process).await);
    });
}
