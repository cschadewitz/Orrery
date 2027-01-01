//! An agent ends with the process that started it, also when that process exits without closing it. From
//! packages/agents/test/agent-ends-with-process.test.ts, for an agent on another machine too: there it is
//! this machine's ssh that is killed.

use std::path::Path;
use std::process::Command;

use orrery_contracts::agents::model::{AgentSpec, SshHost as SshSpec};
use orrery_contracts::agents::{AgentHost, SpawnAgentOptions};
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_testkit::{TempWorkspace, local, until};
use pretty_assertions::assert_eq;
use tokio::io::{AsyncBufReadExt as _, BufReader};

use crate::local_host::local_host;

/// Goes on when its input ends and when it is sent SIGTERM.
const DEAF: &str = "trap '' TERM; echo $$; while :; do sleep 0.1; done";

/// Set for the process that starts an agent: where it says the agent's id before it exits.
const STARTER: &str = "ORRERY_TEST_STARTS_AGENT";

/// Start the agent, and exit once it is up.
async fn start(host: impl AgentHost, said: &str) -> ! {
    let agent = AgentSpec {
        command: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), DEAF.to_owned()],
        ..AgentSpec::new("a".to_owned(), Default::default())
    };
    let options = SpawnAgentOptions {
        cwd: "/".to_owned(),
        ..SpawnAgentOptions::default()
    };
    let handle = host.spawn_agent(&agent, options).await.unwrap();
    let mut up = String::new();
    let mut stdout = BufReader::new(handle.stdio().unwrap().unwrap().stdout);
    stdout.read_line(&mut up).await.unwrap();
    assert_eq!(up.trim(), handle.pid().unwrap().to_string());
    std::fs::write(said, up).unwrap();
    orrery_sys::process::exit(1)
}

/// Run `test` again in a process of its own, as the starter, and see that its agent goes with it.
fn is_killed_with(test: &str, dir: &TempWorkspace) {
    let said = dir.join("pid");
    let starter = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(STARTER, &said)
        .output()
        .unwrap();
    assert_eq!(starter.status.code(), Some(1), "{starter:?}");
    let pid: i32 = std::fs::read_to_string(said).unwrap().trim().parse().unwrap();
    local(until(|| !orrery_sys::process::alive(pid)));
}

#[test]
fn is_killed_when_its_process_exits_though_a_closed_stdin_and_sigterm_do_not_end_it() {
    if let Ok(said) = std::env::var(STARTER) {
        local(async { start(local_host(), &said).await });
    }
    is_killed_with(
        "agent_ends_with_process::is_killed_when_its_process_exits_though_a_closed_stdin_and_sigterm_do_not_end_it",
        &TempWorkspace::new(),
    );
}

#[test]
fn so_is_the_ssh_of_an_agent_on_another_machine() {
    if let Ok(said) = std::env::var(STARTER) {
        let ssh = Path::new(&said).with_file_name("ssh");
        let spec = SshSpec {
            ssh_binary: ssh.to_str().unwrap().to_owned(),
            ..SshSpec::new("there".to_owned(), "there".to_owned())
        };
        local(async { start(SshHost::new(spec, SshHostOptions::default()), &said).await });
    }
    let dir = TempWorkspace::new();
    // What follows the host is the remote command, which runs here and in this very process.
    let script = "while [ \"$1\" != there ]; do shift; done\nshift\n[ \"$1\" = -- ] && shift\neval \"exec $*\"\n";
    dir.script("ssh", script);
    is_killed_with(
        "agent_ends_with_process::so_is_the_ssh_of_an_agent_on_another_machine",
        &dir,
    );
}
