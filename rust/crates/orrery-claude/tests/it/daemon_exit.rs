//! What the end of the daemon's process does to a Claude Code that has not exited by then.

use std::process::Command;

use orrery_claude::process::{OwnedClaudeProcess, OwnedClaudeProcessOptions, SpawnOptions};
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::support::{TempDir, run};

/// Goes on when its input ends, and writes down that it was sent SIGTERM.
const DEAF: &str = "trap 'echo SIGTERM > told; exit' TERM; echo started; while :; do sleep 0.1; done";

/// In TypeScript the Agent SDK does this, in the daemon itself.
#[test]
fn a_claude_code_that_still_runs_when_the_daemon_exits_is_sent_sigterm() {
    const DIR: &str = "ORRERY_TEST_CLAUDE_AT_EXIT";
    if let Ok(dir) = std::env::var(DIR) {
        run(async {
            let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
                agent_id: "claude".into(),
                executable: "/bin/sh".into(),
                cwd: Some(dir),
                remote: None,
                on_sdk_abort: None,
            });
            let options = SpawnOptions {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), DEAF.into()],
                cwd: None,
                env: std::env::vars().collect(),
            };
            let mut pipes = process.spawn(options).unwrap();
            let mut said = String::new();
            BufReader::new(&mut pipes.stdout).read_line(&mut said).await.unwrap();
            assert_eq!(said, "started\n");
            orrery_sys::process::exit(0);
        });
    }
    let dir = TempDir::new();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "daemon_exit::a_claude_code_that_still_runs_when_the_daemon_exits_is_sent_sigterm",
        ])
        .env(DIR, dir.path())
        .status();
    assert!(status.unwrap().success());
    run(until(|| {
        std::fs::read_to_string(dir.join("told")).is_ok_and(|told| told == "SIGTERM\n")
    }));
}
