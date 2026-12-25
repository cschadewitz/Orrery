//! The local part of packages/agents/test/hosts.test.ts, and the missing-file marks of
//! owned-fs-703.test.ts.

use orrery_contracts::agents::model::{AgentSpec, LocalHost as LocalSpec};
use orrery_contracts::agents::{
    AgentHost, BoundReadOptions, ExecOptions, OwnedFsNotDispatched, SpawnAgentOptions, is_host_file_missing,
};
use orrery_guards::owned_fs_io::bind_owned_fs;
use orrery_hosts::LocalHost;
use orrery_testkit::{TempWorkspace, local};

pub fn local_host() -> LocalHost {
    LocalHost::new(LocalSpec::new("local".to_owned()))
}

#[test]
fn runs_commands_and_serves_files_locally() {
    local(async {
        let host = local_host();
        let done = host.exec("echo hi", ExecOptions::default()).await.unwrap();
        assert_eq!(done.stdout.trim(), "hi");
        assert_eq!(done.code, Some(0));
        let dir = TempWorkspace::new();
        let here = dir.path().to_str().unwrap().to_owned();
        let nowhere = "/definitely/not/here".to_owned();
        let fs = host.fs();
        assert!(!fs.exists(&nowhere).await.unwrap());
        assert_eq!(fs.exists_many(&[here, nowhere]).await.unwrap(), [true, false]);
        assert_eq!(fs.exists_many(&[]).await.unwrap(), [false; 0]);

        let file = dir.join("deep/er/file");
        let file = file.to_str().unwrap();
        fs.write_file(file, "text ✓").await.unwrap();
        assert_eq!(fs.read_file(file).await.unwrap(), "text ✓");
        let made = dir.join("a/b");
        fs.mkdirp(made.to_str().unwrap()).await.unwrap();
        fs.mkdirp(made.to_str().unwrap()).await.unwrap();
        assert!(made.is_dir());
    });
}

#[test]
fn tells_a_file_that_is_not_there_from_other_failures() {
    local(async {
        let dir = TempWorkspace::new();
        dir.write("src/a.ts", "");
        let fs = local_host().fs();
        let read = async |path: &str| fs.read_file(dir.join(path).to_str().unwrap()).await.unwrap_err();
        assert!(is_host_file_missing(&read("src/none.ts").await));
        assert!(is_host_file_missing(&read("nope/none.ts").await));
        // A directory is there; reading it fails some other way.
        let error = read("src").await;
        assert!(!is_host_file_missing(&error));
        #[cfg(unix)]
        assert_eq!(error.message(), "EISDIR: illegal operation on a directory, read");
    });
}

#[test]
fn a_command_that_cannot_be_started_is_a_transport_error_that_names_the_agent() {
    local(async {
        let agent = AgentSpec {
            command: "orrery-no-such-agent".to_owned(),
            ..AgentSpec::new("ghost".to_owned(), Default::default())
        };
        let options = SpawnAgentOptions {
            cwd: std::env::temp_dir().to_str().unwrap().to_owned(),
            ..SpawnAgentOptions::default()
        };
        let error = local_host().spawn_agent(&agent, options).await.err().unwrap();
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        assert_eq!(
            error.message(),
            "cannot spawn agent 'ghost' (orrery-no-such-agent): spawn orrery-no-such-agent ENOENT"
        );
        assert_eq!(error.detail("agentId").and_then(|id| id.as_str()), Some("ghost"));
    });
}

#[test]
fn reads_and_writes_the_very_file_it_was_bound_to() {
    local(async {
        let dir = TempWorkspace::new();
        let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
        dir.write("a", "mine");
        let fs = local_host().fs();
        let bound = fs.bound().unwrap();
        let a = bind_owned_fs(&path("a")).unwrap();
        assert_eq!(bound.read(&a, BoundReadOptions::default()).await.unwrap(), "mine");
        bound.write(&a, "new").await.unwrap();
        assert_eq!(dir.read("a"), "new");
        let below = bind_owned_fs(&path("made/for/it")).unwrap();
        bound.write_compatibility(&below, "deep").await.unwrap();
        assert_eq!(dir.read("made/for/it"), "deep");

        dir.write("other", "not mine");
        std::fs::rename(path("other"), path("a")).unwrap();
        let error = bound.write(&a, "lost").await.unwrap_err();
        assert!(error.downcast_ref::<OwnedFsNotDispatched>().is_some(), "{error:?}");
        assert_eq!(dir.read("a"), "not mine");
    });
}

/// Tests whose commands are written for a POSIX shell.
#[cfg(unix)]
mod unix {
    use std::time::{Duration, Instant};

    use orrery_base::Signal;
    use orrery_testkit::until;

    use super::*;

    fn stdin(text: &str) -> ExecOptions {
        ExecOptions {
            stdin: Some(text.to_owned()),
            ..ExecOptions::default()
        }
    }

    #[test]
    fn feeds_stdin_survives_commands_that_never_read_it_and_kills_on_timeout() {
        local(async {
            let host = local_host();
            assert_eq!(host.exec("cat", ExecOptions::default()).await.unwrap().stdout, "");
            assert_eq!(host.exec("cat", stdin("piped\n")).await.unwrap().stdout, "piped\n");
            // `echo` exits without draining stdin: the write must fail silently.
            let unread = host.exec("echo hi", stdin(&"x".repeat(100_000))).await.unwrap();
            assert_eq!(unread.code, Some(0));
            // Must return promptly: the killed `sh` leaves `sleep` holding the stdout pipe.
            let started = Instant::now();
            let limit = ExecOptions {
                timeout_ms: Some(50),
                ..ExecOptions::default()
            };
            let slow = host.exec("echo early; sleep 7; echo late", limit).await.unwrap();
            assert_eq!(slow.code, None);
            assert_eq!(slow.stdout, "early\n");
            assert!(started.elapsed() < Duration::from_secs(5));
        });
    }

    /// A caller that goes away does not stop what it started.
    #[test]
    fn a_command_runs_to_its_end_without_its_caller() {
        local(async {
            let host = local_host();
            let dir = TempWorkspace::new();
            let options = ExecOptions {
                cwd: Some(dir.path().to_str().unwrap().to_owned()),
                stdin: Some("all of it".to_owned()),
                timeout_ms: None,
            };
            let run = host.exec("sleep 0.1; cat > written", options);
            assert!(tokio::time::timeout(Duration::from_millis(20), run).await.is_err());
            until(|| std::fs::read_to_string(dir.join("written")).is_ok_and(|text| text == "all of it")).await;
        });
    }

    #[test]
    fn escalates_sigterm_to_sigkill_on_a_process_that_ignores_sigterm() {
        local(async {
            let agent = AgentSpec {
                command: "/bin/sh".to_owned(),
                args: vec![
                    "-c".to_owned(),
                    "trap '' TERM; printf READY >&2; while :; do sleep 0.05; done".to_owned(),
                ],
                ..AgentSpec::new("stubborn".to_owned(), Default::default())
            };
            let options = SpawnAgentOptions {
                cwd: "/".to_owned(),
                ..SpawnAgentOptions::default()
            };
            let proc = local_host().spawn_agent(&agent, options).await.unwrap();
            until(|| proc.stderr_tail().contains("READY")).await;
            proc.kill(Signal::TERM).unwrap(); // ignored by the child
            let settled = tokio::time::timeout(Duration::from_millis(300), proc.exited()).await;
            assert!(settled.is_err());

            proc.kill(Signal::KILL).unwrap(); // must not be short-circuited by the first signal
            let exit = tokio::time::timeout(Duration::from_secs(5), proc.exited()).await;
            assert_eq!(exit.unwrap().unwrap().signal, Some(Signal::KILL));
            proc.kill(Signal::KILL).unwrap(); // nothing after exit
        });
    }
}
