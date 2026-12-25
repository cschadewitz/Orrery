//! What the route does differently on Windows (#1803): which `claude` it takes, the environment it
//! hands over, which file paths it decides, and what a stop ends. The first three run anywhere; the
//! last needs a real Windows. From packages/agents/test/claude-sdk-windows-1803.test.ts.

use std::collections::HashSet;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_claude::launch::{ClaudeSdkDeliveredSecrets, Env, claude_sdk_environment, resolve_claude_executable};
use orrery_claude::windows_paths::{windows_path_checkable, windows_session_shares};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, agent, env, run};

async fn find(dir: &TempDir, command: &str, path: &str) -> Result<String, OrreryError> {
    let agent = agent(json!({ "command": command }));
    resolve_claude_executable(&agent, &env([("Path", path)]), dir.path(), "win32").await
}

const NPM: &str = "node_modules/@anthropic-ai/claude-code/bin/claude.exe";

#[test]
fn takes_claude_exe_never_the_script_of_that_name_beside_it() {
    run(async {
        let dir = TempDir::new();
        dir.write("bin/claude", "x");
        dir.write("bin/claude.cmd", "x");
        let exe = dir.write("bin/claude.exe", "x");
        assert_eq!(find(&dir, "", &dir.join("bin")).await.unwrap(), exe);
        assert_eq!(find(&dir, &dir.join("bin/claude"), "").await.unwrap(), exe);
    });
}

#[test]
fn takes_the_claude_exe_behind_npms_scripts_in_path_order() {
    run(async {
        let dir = TempDir::new();
        dir.write("npm/claude", "x");
        dir.write("npm/claude.cmd", "x");
        let exe = dir.write(&format!("npm/{NPM}"), "x");
        dir.write("later/claude.exe", "x");
        let path = format!("{};{}", dir.join("npm"), dir.join("later"));
        assert_eq!(find(&dir, "", &path).await.unwrap(), exe);
        assert_eq!(find(&dir, &dir.join("npm/claude.cmd"), "").await.unwrap(), exe);
    });
}

#[test]
fn says_a_script_cannot_be_started_and_to_name_the_program() {
    run(async {
        let dir = TempDir::new();
        let script = dir.write("shim/claude.cmd", "x");
        let error = find(&dir, "", &dir.join("shim")).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport));
        assert!(error.message().contains("is a script") && error.message().contains("full path of your claude.exe"));
        assert_eq!(error.detail("script"), Some(&json!(script)));
        let error = find(&dir, "", &dir.join("none")).await.unwrap_err();
        assert!(error.message().contains("not an executable on PATH"));
    });
}

#[test]
fn still_refuses_the_sdks_bundled_cli() {
    run(async {
        let dir = TempDir::new();
        let exe = dir.write("node_modules/@anthropic-ai/claude-agent-sdk-win32-x64/claude.exe", "x");
        assert!(find(&dir, &exe, "").await.unwrap_err().is(ErrorCode::NotSupported));
    });
}

#[test]
fn lets_the_agents_path_replace_the_daemons_whatever_the_case_on_windows_only() {
    let agent = agent(json!({ "env": { "PATH": "C:\\agent" } }));
    let base = env([
        ("Path", "C:\\daemon"),
        ("SystemRoot", "C:\\Windows"),
        ("Anthropic_Api_Key", "no"),
    ]);
    let on = |platform| {
        claude_sdk_environment(
            &agent,
            &base,
            &Env::new(),
            &ClaudeSdkDeliveredSecrets::default(),
            platform,
        )
        .unwrap()
    };
    assert_eq!(on("win32"), env([("PATH", "C:\\agent"), ("SystemRoot", "C:\\Windows")]));
    assert_eq!(
        on("linux"),
        env([
            ("PATH", "C:\\agent"),
            ("Path", "C:\\daemon"),
            ("SystemRoot", "C:\\Windows"),
        ])
    );
}

#[test]
fn decides_plainly_spelled_paths_on_a_lettered_drive() {
    let none = HashSet::new();
    for path in [
        r"C:\repo\a.txt",
        "c:/repo/a.txt",
        r"C:\repo\..\.\a.txt",
        r"C:\repo\.env",
        r"C:\repo\a b.c.txt",
    ] {
        assert!(windows_path_checkable(path, &none), "{path}");
    }
}

#[test]
fn refuses_every_other_spelling() {
    let none = HashSet::new();
    for (what, path) in [
        ("Git Bash's form", "/c/repo/a.txt"),
        ("no drive", r"\repo\a.txt"),
        ("drive-relative", "C:a.txt"),
        ("drive-relative, joined to the workspace", r"C:\repo\C:a.txt"),
        ("a stream", r"C:\repo\a.txt::$DATA"),
        ("a trailing dot", r"C:\repo\a.txt."),
        ("a trailing space", "C:\\repo\\a.txt "),
        ("a folder with a trailing dot", r"C:\repo.\a.txt"),
        ("the home folder", r"C:\repo\~\a.txt"),
        ("a device path", r"\\?\C:\repo\a.txt"),
        ("this computer's disk as a share", r"\\localhost\C$\repo\a.txt"),
        ("a NUL", "C:\\repo\\a\0.txt"),
    ] {
        assert!(!windows_path_checkable(path, &none), "{what}");
    }
}

#[test]
fn decides_a_share_only_when_the_sessions_own_directories_are_on_it() {
    let shares = windows_session_shares([r"\\NAS\code\repo", r"C:\repo"]);
    assert_eq!(shares, HashSet::from([r"\\nas\code\".to_owned()]));
    assert!(windows_path_checkable(r"\\nas\Code\repo\a.txt", &shares));
    assert!(windows_path_checkable("//nas/code/repo/a.txt", &shares));
    assert!(!windows_path_checkable(r"\\nas\other\a.txt", &shares));
    assert!(!windows_path_checkable(r"\\nas\code\repo\a.txt::$DATA", &shares));
    // Node ends every share's root with a backslash, and a device's only when one is there.
    assert_eq!(
        windows_session_shares([r"\\NAS\code", r"\\?\Pipe", r"\\?\Pipe\a"]),
        HashSet::from([
            r"\\nas\code\".to_owned(),
            r"\\?\pipe".to_owned(),
            r"\\?\pipe\".to_owned()
        ])
    );
}

/// What a stop ends, with a real process in Claude Code's place.
#[cfg(windows)]
mod stops {
    use std::process::{Command, Stdio};
    use std::rc::Rc;

    use orrery_base::child_process::Signal;
    use orrery_claude::host_grants::{ProcessGroupFound, probe_process_group};
    use orrery_claude::process::{ClaudePipes, OwnedClaudeProcess, OwnedClaudeProcessOptions, SpawnOptions};
    use orrery_sys::process::{alive, kill};
    use orrery_testkit::until;
    use tokio::io::{AsyncBufReadExt, BufReader};

    use crate::support::{TempDir, run};

    /// Stands in for claude: starts a child of its own, prints its pid, and ignores its input's end.
    /// The child is detached, so only a stop that reaches past claude itself ends it.
    const STARTER: &str = r#"
        const c = require("node:child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], {
          stdio: "ignore", detached: true, windowsHide: true });
        console.log(c.pid); setInterval(() => {}, 1000);"#;
    /// Tells [`a_daemons_stand_in`] that it is one, and where to write its pids.
    const DAEMON: &str = "ORRERY_TEST_CLAUDE_DAEMON";

    /// A claude and what it started, ended at the end of the test.
    struct Started {
        claude: u32,
        child: u32,
    }

    impl Drop for Started {
        fn drop(&mut self) {
            for pid in [self.claude, self.child] {
                // One already gone is fine.
                let _ = kill(pid.cast_signed(), 9);
            }
        }
    }

    impl Started {
        fn alive(&self) -> (bool, bool) {
            (alive(self.claude), alive(self.child))
        }
    }

    /// Starts one owned process the way a session does.
    async fn start(cwd: &str) -> (Rc<OwnedClaudeProcess>, ClaudePipes, Started) {
        let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
            agent_id: "claude".into(),
            executable: "node".into(),
            cwd: Some(cwd.to_owned()),
            remote: None,
            on_sdk_abort: None,
        });
        let options = SpawnOptions {
            command: "node".into(),
            args: vec!["-e".into(), STARTER.into()],
            cwd: None,
            env: std::env::vars().collect(),
        };
        let mut pipes = process.spawn(options).unwrap();
        let mut said = String::new();
        BufReader::new(&mut pipes.stdout).read_line(&mut said).await.unwrap();
        let started = Started {
            claude: process.pid().unwrap(),
            child: said.trim().parse().unwrap(),
        };
        (process, pipes, started)
    }

    fn a_stop_ends_only_claudes_own_process(stop: impl FnOnce(&OwnedClaudeProcess)) {
        run(async {
            let dir = TempDir::new();
            let (process, _pipes, started) = start(dir.path()).await;
            assert_eq!(started.alive(), (true, true));
            stop(&process);
            process.exited().await;
            assert_eq!(started.alive(), (false, true));
            // Which is why nothing here may be taken for proof that all of it is gone.
            assert_eq!(probe_process_group(started.claude), ProcessGroupFound::Unknown);
        });
    }

    #[test]
    fn kill_ends_claude_codes_own_process_and_what_it_started_can_keep_running() {
        a_stop_ends_only_claudes_own_process(|process| process.kill(Signal::TERM));
    }

    #[test]
    fn kill_group_ends_claude_codes_own_process_and_what_it_started_can_keep_running() {
        a_stop_ends_only_claudes_own_process(|process| process.kill_group(Signal::KILL));
    }

    /// The daemon of the next test, in a process of its own; nothing in a normal run of the tests.
    #[test]
    fn a_daemons_stand_in() {
        let Ok(told) = std::env::var(DAEMON) else { return };
        run(async {
            let (_process, _pipes, started) = start(&std::env::var("TEMP").unwrap()).await;
            std::fs::write(told, format!("{} {}\n", started.claude, started.child)).unwrap();
            std::future::pending::<()>().await;
        });
    }

    #[test]
    fn a_daemon_that_dies_without_closing_takes_claude_code_with_it_and_what_claude_started_can_remain() {
        run(async {
            let dir = TempDir::new();
            let told = dir.join("pids");
            let this = module_path!().split_once("::").unwrap().1;
            let mut daemon = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{this}::a_daemons_stand_in")])
                .env(DAEMON, &told)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let read = || std::fs::read_to_string(&told).unwrap_or_default();
            until(|| read().ends_with('\n')).await;
            let pids: Vec<u32> = read().split_whitespace().map(|pid| pid.parse().unwrap()).collect();
            let started = Started {
                claude: pids[0],
                child: pids[1],
            };
            assert_eq!(started.alive(), (true, true));
            // No handler, exit hook or cleanup of the daemon's runs.
            daemon.kill().unwrap();
            daemon.wait().unwrap();
            until(|| !alive(started.claude)).await;
            assert!(alive(started.child));
        });
    }
}
