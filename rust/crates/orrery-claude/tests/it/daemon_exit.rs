//! What the end of the daemon's process does to a Claude Code that has not exited by then (#2656). In
//! TypeScript the Agent SDK sends it a SIGTERM too, in the daemon itself: here the SIGKILL is all of it.

use std::process::Command;
use std::rc::Rc;

use orrery_base::child_process::{ChildProcess, SpawnOptions as BaseOptions};
use orrery_claude::process::{Launch, OwnedClaudeProcess, OwnedClaudeProcessOptions, SpawnOptions, SpawnRefused};
use orrery_testkit::until;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::support::{TempDir, alive, run};

/// Goes on when its input ends and when it is sent SIGTERM, and so does what it started.
const DEAF: &str = "trap '' TERM; (while :; do sleep 0.1; done) & echo $$ $!; while :; do sleep 0.1; done";

/// Set for the process that is the daemon: where it says the ids before it exits.
const DAEMON: &str = "ORRERY_TEST_CLAUDE_AT_EXIT";

/// Be a daemon that exits while its Claude Code runs.
async fn exit_beside_it(remote: Option<Launch>, said: &str) -> ! {
    let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
        agent_id: "claude".into(),
        executable: "/bin/sh".into(),
        cwd: Some("/".into()),
        remote,
        on_sdk_abort: None,
        launches_dir: None,
        logger: orrery_base::silent_logger(),
    });
    let options = SpawnOptions {
        command: "/bin/sh".into(),
        args: vec!["-c".into(), DEAF.into()],
        cwd: None,
        env: std::env::vars().collect(),
    };
    let mut pipes = process.spawn(options).unwrap();
    let mut up = String::new();
    BufReader::new(&mut pipes.stdout).read_line(&mut up).await.unwrap();
    std::fs::write(said, up).unwrap();
    orrery_sys::process::exit(0)
}

/// Run `test` again in a process of its own, as the daemon: the ids of its Claude Code, and of what that
/// one started.
fn after_the_daemon(test: &str) -> [i32; 2] {
    let dir = TempDir::new();
    let said = dir.join("pids");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(DAEMON, &said)
        .status();
    assert!(status.unwrap().success());
    let said = std::fs::read_to_string(said).unwrap();
    let pids: Vec<i32> = said.split_whitespace().map(|pid| pid.parse().unwrap()).collect();
    pids.try_into().unwrap()
}

#[test]
fn a_claude_code_that_still_runs_when_the_daemon_exits_is_killed() {
    if let Ok(said) = std::env::var(DAEMON) {
        run(async { exit_beside_it(None, &said).await });
    }
    let [claude, started] =
        after_the_daemon("daemon_exit::a_claude_code_that_still_runs_when_the_daemon_exits_is_killed");
    run(until(|| !alive(claude)));
    // As after a normal close (#1951).
    assert!(alive(started));
    orrery_sys::process::kill(started, 9).unwrap();
}

/// There it is ssh, whose group goes (#1952).
#[test]
fn the_process_group_of_one_on_another_machine_is_killed() {
    if let Ok(said) = std::env::var(DAEMON) {
        let ssh: Launch = Rc::new(|s: SpawnOptions| {
            let options = BaseOptions {
                cwd: s.cwd,
                detached: true,
                ..BaseOptions::default()
            };
            ChildProcess::spawn(&s.command, &s.args, &options).map_err(SpawnRefused::NotStarted)
        });
        run(async { exit_beside_it(Some(ssh), &said).await });
    }
    let pids = after_the_daemon("daemon_exit::the_process_group_of_one_on_another_machine_is_killed");
    run(until(|| pids.iter().all(|pid| !alive(*pid))));
}
