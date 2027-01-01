//! What a stop of a local Claude Code reaches, and what a daemon stops after another crashed (#1954, #1953),
//! with a stand-in for `claude` that starts a program in a session of its own, as Claude Code starts each
//! command. Linux only, as the code is.
//!
//! From packages/agents/test/claude-sdk-launches-1954.test.ts; the reads that fail are in `unreadable`.

mod unreadable;

use std::process::{Child, Command, Stdio};
use std::rc::Rc;

use orrery_base::child_process::Signal;
use orrery_base::{Json, LogLevel, json, silent_logger};
use orrery_claude::launches::{ClaudeLaunch, LeftClaudeCode, claude_launch_processes, stop_left_claude_code};
use orrery_claude::process::{ClaudePipes, OwnedClaudeProcess, OwnedClaudeProcessOptions, SpawnOptions};
use orrery_claude::process_group::ProcessGroupFound::{Alive, Gone};
use orrery_claude::remote::CLAUDE_SDK_LAUNCH_VARIABLE;
use orrery_js::json::{parse, stringify};
use orrery_sys::process::kill;
use orrery_testkit::{Lines, until};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::support::{TempDir, run};

/// Stands in for claude: starts a child of its own, prints its pid, and ignores its input's end. The child is
/// detached, so only a stop that reaches past claude itself ends it.
const STARTER: &str = r#"
    const c = require("node:child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
      stdio: "ignore", detached: true });
    console.log(c.pid); setInterval(() => {}, 1000);"#;
/// Tells [`a_daemons_stand_in`] that it is one, and which directory is its.
const DAEMON: &str = "ORRERY_TEST_LAUNCHES_DAEMON";

/// A process that is ended at the end of the test.
struct Pid(u32);

impl Drop for Pid {
    fn drop(&mut self) {
        // One already gone is fine.
        let _ = kill(self.0.cast_signed(), 9);
    }
}

impl Pid {
    /// Runs, and is not a zombie whose parent has not reaped it yet.
    fn runs(&self) -> bool {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.0)).unwrap_or_default();
        stat.rsplit_once(") ").is_some_and(|(_, state)| !state.starts_with('Z'))
    }
}

struct Launched {
    process: Rc<OwnedClaudeProcess>,
    claude: Pid,
    started: Pid,
    _pipes: ClaudePipes,
}

/// A launch recorded in `dir`, with `env` beside `PATH`.
async fn launch(dir: &TempDir, env: &[(&str, &str)]) -> Launched {
    let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
        cwd: Some(dir.path().to_owned()),
        launches_dir: Some(dir.path().to_owned()),
        ..OwnedClaudeProcessOptions::new("claude", "node")
    });
    let mut variables = vec![("PATH".to_owned(), std::env::var("PATH").unwrap())];
    variables.extend(
        env.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    );
    let options = SpawnOptions {
        command: "node".to_owned(),
        args: vec!["-e".to_owned(), STARTER.to_owned()],
        cwd: None,
        env: variables,
    };
    let mut pipes = process.spawn(options).unwrap();
    let claude = Pid(process.pid().unwrap());
    let mut said = String::new();
    BufReader::new(&mut pipes.stdout).read_line(&mut said).await.unwrap();
    Launched {
        process,
        claude,
        started: Pid(said.trim().parse().unwrap()),
        _pipes: pipes,
    }
}

fn records(dir: &TempDir) -> Vec<String> {
    let names = std::fs::read_dir(dir.path()).unwrap();
    let mut names: Vec<String> = names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.retain(|name| {
        std::path::Path::new(name)
            .extension()
            .is_some_and(|kind| kind == "json")
    });
    names
}

/// The pids that carry `token`, in order.
fn carrying(token: &str) -> Vec<i64> {
    let launch = ClaudeLaunch {
        token: token.to_owned(),
        start: None,
    };
    let mut pids = claude_launch_processes(&launch).pids;
    pids.sort_unstable();
    pids
}

mod a_stop {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn kill_tree_ends_a_command_that_has_a_session_of_its_own_and_kill_leaves_it() {
        run(async {
            let dir = TempDir::new();
            let gentle = launch(&dir, &[]).await;
            gentle.process.kill(Signal::TERM);
            gentle.process.exited().await;
            assert!(gentle.started.runs());
            // Its group is empty, and that is no proof: what it started still runs.
            assert_eq!(gentle.process.probe_tree(), Alive);

            let forced = launch(&dir, &[]).await;
            assert_eq!(forced.process.probe_tree(), Alive);
            forced.process.kill_tree();
            forced.process.exited().await;
            until(|| forced.process.probe_tree() == Gone).await;
            assert!(!forced.started.runs());
            // Another launch's processes are not touched.
            assert!(gentle.started.runs());

            // Asked for after Claude Code has gone, it still finds what was left.
            gentle.process.kill_tree();
            until(|| gentle.process.probe_tree() == Gone).await;
        });
    }

    #[test]
    fn marks_a_launch_as_its_own_whatever_marker_orrery_itself_was_started_with() {
        run(async {
            let dir = TempDir::new();
            let outer = "f".repeat(32);
            let launched = launch(&dir, &[(CLAUDE_SDK_LAUNCH_VARIABLE, &outer)]).await;
            assert_eq!(carrying(&outer), [0; 0]);
            let records = records(&dir);
            let token = records[0].strip_suffix(".json").unwrap();
            let mut its = [i64::from(launched.claude.0), i64::from(launched.started.0)];
            its.sort_unstable();
            assert_eq!(carrying(token), its);
        });
    }

    #[test]
    fn records_a_launch_only_while_it_runs() {
        run(async {
            let dir = TempDir::new();
            let launched = launch(&dir, &[]).await;
            assert_eq!(records(&dir).len(), 1);
            launched.process.kill(Signal::TERM);
            launched.process.exited().await;
            assert_eq!(records(&dir), [""; 0]);
        });
    }
}

/// The daemon of the next tests, in a process of its own; nothing in a normal run of the tests.
#[test]
fn a_daemons_stand_in() {
    let Ok(told) = std::env::var(DAEMON) else { return };
    run(async {
        let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
            cwd: Some(told.clone()),
            launches_dir: Some(told.clone()),
            ..OwnedClaudeProcessOptions::new("claude", "node")
        });
        let options = SpawnOptions {
            command: "node".to_owned(),
            args: vec!["-e".to_owned(), STARTER.to_owned()],
            cwd: None,
            env: std::env::vars().collect(),
        };
        let mut pipes = process.spawn(options).unwrap();
        let mut said = String::new();
        BufReader::new(&mut pipes.stdout).read_line(&mut said).await.unwrap();
        let pids = format!("{} {said}", process.pid().unwrap());
        std::fs::write(format!("{told}/pids"), pids).unwrap();
        std::future::pending::<()>().await;
    });
}

mod claude_code_left_by_a_daemon_that_crashed {
    use pretty_assertions::assert_eq;

    use super::*;

    /// A daemon's stand-in that owns one launch recorded in `dir`.
    struct Daemon {
        child: Child,
        claude: Pid,
        started: Pid,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.crash();
        }
    }

    impl Daemon {
        async fn start(dir: &TempDir) -> Daemon {
            let this = module_path!().split("::").nth(1).unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{this}::a_daemons_stand_in")])
                .env(DAEMON, dir.path())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let read = || std::fs::read_to_string(dir.join("pids")).unwrap_or_default();
            until(|| read().ends_with('\n')).await;
            let pids = read();
            let mut pids = pids.split_whitespace().map(|pid| Pid(pid.parse().unwrap()));
            Daemon {
                child,
                claude: pids.next().unwrap(),
                started: pids.next().unwrap(),
            }
        }

        fn crash(&mut self) {
            // An error: it has crashed before.
            let _ = self.child.kill();
            self.child.wait().unwrap();
        }
    }

    async fn sweep(dir: &str) -> (usize, usize) {
        let LeftClaudeCode { stopped, left } = stop_left_claude_code(dir, silent_logger()).await;
        (stopped, left)
    }

    #[test]
    fn stops_it_says_so_and_signals_nothing_it_started() {
        run(async {
            let dir = TempDir::new();
            let mut daemon = Daemon::start(&dir).await;
            // Its daemon still runs: another daemon's start leaves it alone.
            assert_eq!(sweep(dir.path()).await, (0, 0));
            assert!(daemon.claude.runs());

            daemon.crash();
            assert!(daemon.claude.runs());
            let logged = Lines::new();
            let done = stop_left_claude_code(dir.path(), logged.clone()).await;
            assert_eq!(done, LeftClaudeCode { stopped: 1, left: 0 });
            assert!(!daemon.claude.runs());
            assert!(daemon.started.runs());
            let [line] = &logged.all()[..] else {
                panic!("not one line: {:?}", logged.all())
            };
            assert_eq!(line.level, LogLevel::Warn);
            assert!(line.message.contains("left running"), "{}", line.message);
            let named = json!({ "agentId": "claude", "pid": daemon.claude.0 });
            assert_eq!(Json::Object(line.fields.clone()), named);
            assert_eq!(records(&dir), [""; 0]);
            assert_eq!(sweep(dir.path()).await, (0, 0));
        });
    }

    #[test]
    fn never_signals_a_process_the_record_does_not_prove_to_be_that_claude_code() {
        run(async {
            let dir = TempDir::new();
            let mut daemon = Daemon::start(&dir).await;
            daemon.crash();
            let claude = daemon.claude.0;
            let recorded = dir.join(&records(&dir)[0]);
            let kept = std::fs::read_to_string(&recorded).unwrap();
            let changed = |name: &str, value: Json| {
                let mut record = parse(&kept).unwrap();
                record[name] = value;
                stringify(&record)
            };

            // Another container's pids: left alone, and the record kept for that container's own daemon.
            std::fs::write(&recorded, changed("pidNamespace", json!("pid:[1]"))).unwrap();
            assert_eq!(sweep(dir.path()).await, (0, 0));
            assert_eq!(records(&dir).len(), 1);
            std::fs::remove_file(&recorded).unwrap();
            // The pid was reused by a process that started at another time; or the machine restarted.
            let reused = changed("claude", json!({ "pid": claude, "start": "1" }));
            for record in [reused, changed("boot", json!("another-boot"))] {
                dir.write(&format!("{}.json", "a".repeat(32)), &record);
                assert_eq!(sweep(dir.path()).await, (0, 0));
                assert_eq!(records(&dir), [""; 0]);
            }
            // That very process, but not carrying the token the record is named for.
            let other = dir.write(&format!("{}.json", "b".repeat(32)), &kept);
            assert_eq!(sweep(dir.path()).await, (0, 1));
            assert!(daemon.claude.runs());
            assert!(std::path::Path::new(&other).exists());
            // No record at all, one that would name a process group, and no directory.
            let none = dir.write(&format!("{}.json", "c".repeat(32)), "{");
            let group = kept.replace(&format!("\"pid\":{claude}"), "\"pid\":-1");
            assert_ne!(group, kept);
            let group = dir.write(&format!("{}.json", "d".repeat(32)), &group);
            sweep(dir.path()).await;
            assert!(!std::path::Path::new(&none).exists());
            assert!(!std::path::Path::new(&group).exists());
            assert_eq!(sweep(&dir.join("none")).await, (0, 0));
            assert!(daemon.claude.runs());
        });
    }
}
