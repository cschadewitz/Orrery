//! `codex-app-server-ssh-1166.test.ts`: the launch, the report and the scripts. What needs a session
//! is in `codex_app_server_session/ssh_tests.rs`.

use orrery_vectors::Answer;
use serde_json::Map;

use super::*;

/// The vectors' inputs, in `rust/vectors/codex/remote.rec.mjs`.
fn strings(value: &Value, key: &str) -> Vec<String> {
    value[key]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item.as_str().expect("a string").to_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn answered(result: Result<String>) -> Answer {
    match result {
        Ok(text) => Answer::json(&text),
        Err(error) => Answer::error(
            Some(error.code().as_str()),
            error.message(),
            error.details().map(orrery_js::json::stringify).as_deref(),
        ),
    }
}

#[test]
fn the_script_the_host_runs_is_the_typescript_ones() {
    orrery_vectors::load("codex/remote.script").check(|case| {
        let input: Value = case.input();
        let text = |key: &str| input[key].as_str().expect("a string").to_owned();
        let (names, withheld) = (strings(&input, "names"), strings(&input, "withheld"));
        let whole = |key: &str| u32::try_from(input["heartbeat"][key].as_u64().expect("a number")).expect("small");
        answered(codex_ssh_remote_script(&CodexSshScriptOptions {
            agent_id: &text("agentId"),
            host_id: &text("hostId"),
            command: &text("command"),
            args: &strings(&input, "args"),
            cwd: &text("cwd"),
            names: &names.iter().map(String::as_str).collect::<Vec<_>>(),
            withheld: &withheld.iter().map(String::as_str).collect::<Vec<_>>(),
            token: &text("token"),
            heartbeat: input["heartbeat"].is_object().then(|| CodexSshHeartbeat {
                interval_ms: whole("intervalMs"),
                timeout_s: whole("timeoutS"),
                grace_s: whole("graceS"),
            }),
            package_paths: &strings(&input, "packagePaths"),
        }))
    });
}

#[test]
fn the_script_that_stops_a_launch_is_the_typescript_ones() {
    orrery_vectors::load("codex/remote.stop").check(|case| {
        let input: Value = case.input();
        answered(codex_ssh_stop_script(input["token"].as_str().expect("a token")))
    });
}

#[test]
fn writes_the_environment_as_the_typescript_does() {
    orrery_vectors::load("codex/remote.env").check(|case| {
        let env: IndexMap<String, String> = case.input();
        Answer::json(&codex_ssh_env_input(&env))
    });
}

#[test]
fn makes_of_a_hosts_report_what_the_typescript_does() {
    let digest = |c: &str| c.repeat(64);
    let of = |key: &str, value: String| IndexMap::from([(key.to_owned(), value)]);
    let pins = CodexSshPins {
        images: IndexMap::from([
            ("0.171.0".to_owned(), of("linux-x64", digest("a"))),
            ("0.180.0".to_owned(), of("linux-arm64", digest("b"))),
        ]),
        package_files: IndexMap::from([(
            "0.171.0".to_owned(),
            IndexMap::from([("linux-x64".to_owned(), of("codex-package.json", digest("b")))]),
        )]),
    };
    let paths = codex_ssh_package_paths(&pins).expect("plain paths");
    orrery_vectors::load("codex/remote.report").check_values(|case| {
        let mut report = CodexSshReport::default();
        let read: Vec<Value> = strings(&case.input(), "lines")
            .iter()
            .map(
                |line| match codex_ssh_report_line(&format!("{CODEX_SSH_REPORT} {line}"), &mut report) {
                    CodexSshReportRead::Taken => json!(true),
                    CodexSshReportRead::End => json!("end"),
                    CodexSshReportRead::Unknown => json!(false),
                },
            )
            .collect();
        let mut verdict = Map::new();
        match codex_ssh_verdict("h", &report, &pins, &paths) {
            Ok(accepted) => {
                verdict.insert("version".to_owned(), json!(accepted.version));
                verdict.insert("target".to_owned(), json!(accepted.target));
                if let Some(tmpdir) = accepted.tmpdir {
                    verdict.insert("tmpdir".to_owned(), json!(tmpdir));
                }
                verdict.insert("cwd".to_owned(), json!(accepted.cwd));
                verdict.insert(
                    "view".to_owned(),
                    json!({ "bootId": accepted.view.boot_id, "mntNs": accepted.view.mnt_ns }),
                );
            }
            Err(no) => {
                verdict.insert("refusal".to_owned(), json!(no.refusal));
                verdict.insert("target".to_owned(), json!(no.target));
                if let Some(details) = no.details {
                    verdict.insert("details".to_owned(), details);
                }
            }
        }
        Answer::json(&json!({ "read": read, "verdict": verdict }))
    });
}

/// "the host's report": a line it does not know, a repeated one, and text that is not base64.
#[test]
fn refuses_a_line_that_is_not_the_hosts() {
    let mut report = CodexSshReport::default();
    let mut read = |line: &str| codex_ssh_report_line(line, &mut report);
    assert_eq!(read("hello"), CodexSshReportRead::Unknown);
    assert_eq!(read(""), CodexSshReportRead::Unknown);
    assert_eq!(read("Orrery-CODEX-SSH target Linux x86_64"), CodexSshReportRead::Taken);
    assert_eq!(
        read("Orrery-CODEX-SSH target Linux x86_64"),
        CodexSshReportRead::Unknown
    );
    assert_eq!(read("Orrery-CODEX-SSH cwd not*base64"), CodexSshReportRead::Unknown);
    assert_eq!(read("Orrery-CODEX-SSH end"), CodexSshReportRead::End);
}

#[test]
fn takes_only_plain_package_paths_from_a_pin() {
    let pins = |path: &str| CodexSshPins {
        images: IndexMap::new(),
        package_files: IndexMap::from([(
            "v".to_owned(),
            IndexMap::from([("t".to_owned(), IndexMap::from([(path.to_owned(), String::new())]))]),
        )]),
    };
    for path in ["../x", "a/../b", "./x", "/x", "a//b", ""] {
        let error = codex_ssh_package_paths(&pins(path)).expect_err(path);
        assert_eq!(
            error.message(),
            format!("a pinned Codex package path must be plain: {path}")
        );
    }
    assert_eq!(codex_ssh_package_paths(&pins("a/b")).expect("plain"), ["a/b"]);
    let own = codex_ssh_package_paths(&CodexSshPins::own()).expect("Orrery's pins");
    assert!(own.contains(&"codex-package.json".to_owned()), "{own:?}");
}

mod separation {
    //! "telling an SSH host's writable roots apart from Orrery's protected files".
    use super::*;

    fn view(boot_id: &str, mnt_ns: &str) -> CodexSshView {
        CodexSshView {
            boot_id: boot_id.to_owned(),
            mnt_ns: mnt_ns.to_owned(),
        }
    }

    #[test]
    fn is_the_same_view_on_this_kernel_in_this_mount_namespace() {
        let here = view("here", "mnt:[1]");
        assert_eq!(codex_ssh_separation("h", &here, Some(&here)), Ok(()));
    }

    #[test]
    fn is_unknown_in_another_mount_namespace_or_one_it_did_not_name() {
        let problem = codex_ssh_separation("h", &view("here", "mnt:[2]"), Some(&view("here", "mnt:[1]")));
        assert!(problem.expect_err("no").contains("another mount namespace"));
        let problem = codex_ssh_separation("h", &view("here", ""), Some(&view("here", "")));
        assert!(problem.expect_err("no").contains("another mount namespace"));
    }

    #[test]
    fn is_never_separate_on_another_kernel() {
        let problem = codex_ssh_separation("h", &view("there", "mnt:[1]"), Some(&view("here", "mnt:[1]")));
        assert!(problem.expect_err("no").contains("runs another kernel"));
    }

    #[test]
    fn is_unknown_when_orrery_cannot_read_its_own_view() {
        let problem = codex_ssh_separation("h", &view("here", "mnt:[1]"), None);
        assert!(problem.expect_err("no").contains("cannot read its own machine"));
    }
}

#[cfg(target_os = "linux")]
mod launch {
    //! "Codex app-server on an SSH host": the cases that start it without a session.
    use orrery_testkit::{local, until};

    use super::*;
    use crate::codex_ssh_fixture::{RemoteMachine, images, no_answers, sha};

    fn options(machine: &RemoteMachine) -> CodexSshLaunchOptions {
        CodexSshLaunchOptions {
            host: machine.host.clone(),
            agent_id: "codex".to_owned(),
            command: machine.codex_bin.clone(),
            args: vec![machine.stand_in.clone(), "app-server".to_owned()],
            cwd: machine.ws.clone(),
            env: machine.env(),
            withheld: Vec::new(),
            image_refusal: Rc::new(|_target, why, details| {
                let error = OrreryError::new(ErrorCode::NotSupported, why);
                match details {
                    Some(details) => error.with_details(details),
                    None => error,
                }
            }),
            heartbeat: None,
            pins: Some(machine.pins.clone()),
            start_timeout_ms: None,
        }
    }

    fn machine() -> RemoteMachine {
        RemoteMachine::new(&no_answers())
    }

    /// Start it, and require that the launch is refused and leaves nothing.
    async fn refused(machine: &RemoteMachine, options: CodexSshLaunchOptions) -> OrreryError {
        let launch = codex_ssh_launch(options).expect("a launch");
        let error = launch.ready().await.expect_err("a refusal");
        launch.cleanup().await.expect("a clean end");
        launch.handle().exited().await.expect("an exit");
        assert_eq!(machine.marked(), [0; 0]);
        error
    }

    #[test]
    fn speaks_to_the_app_server_there_with_no_value_in_an_argument_list() {
        local(async {
            let machine = RemoteMachine::new(&json!({ "initialize": { "ok": true } }));
            let launch = codex_ssh_launch(options(&machine)).expect("a launch");
            let handle = launch.handle();
            let early = handle.stdio().expect("stdio").err().expect("not yet");
            assert_eq!(
                early.message(),
                "the Codex app-server on the SSH host has not started yet"
            );
            let accepted = launch.ready().await.expect("a start");
            assert_eq!(accepted.version, "0.171.0");
            assert_eq!(accepted.cwd, machine.ws);
            assert_eq!(accepted.tmpdir, None);
            assert_eq!(Some(accepted.view), codex_local_view());
            let mut stdio = handle.stdio().expect("stdio").expect("the streams");
            stdio
                .stdin
                .write_all(b"{\"id\":1,\"method\":\"initialize\"}\n")
                .await
                .expect("a write");
            stdio.stdin.flush().await.expect("a flush");
            let mut answer = vec![0u8; 256];
            let read = stdio.stdout.read(&mut answer).await.expect("an answer");
            assert_eq!(
                std::str::from_utf8(&answer[..read]).expect("text"),
                "{\"id\":1,\"result\":{\"ok\":true}}\n"
            );
            let again = handle.stdio().expect("stdio").err().expect("taken");
            assert_eq!(again.message(), "the Codex app-server's stdio is already in use");
            let started = machine.stand_in_entries().swap_remove(0);
            assert_eq!(started["argv"], json!(["app-server"]));
            assert_eq!(started["cwd"], json!(machine.ws));
            assert_eq!(
                started["env"]["ORRERY_1166_KEY"],
                json!(crate::codex_ssh_fixture::SECRET_VALUE)
            );
            assert!(!machine.ssh_log().expect("ssh ran").contains("sk-orrery-1166"));
            launch.cleanup().await.expect("a clean end");
            handle.exited().await.expect("an exit");
            assert_eq!(machine.marked(), [0; 0]);
        });
    }

    #[test]
    fn ends_the_app_server_when_its_input_ends() {
        local(async {
            let machine = machine();
            let launch = codex_ssh_launch(options(&machine)).expect("a launch");
            launch.ready().await.expect("a start");
            let stdio = launch.handle().stdio().expect("stdio").expect("the streams");
            drop(stdio.stdin);
            assert_eq!(launch.handle().exited().await.expect("an exit").code, Some(0));
            assert_eq!(machine.marked(), [0; 0]);
        });
    }

    #[test]
    fn the_host_stops_it_when_the_heartbeat_ends() {
        local(async {
            let machine = machine();
            let mut options = options(&machine);
            options.env.insert("ORRERY_STAND_IN_LINGER".to_owned(), "1".to_owned());
            options.heartbeat = Some(CodexSshHeartbeat {
                interval_ms: 500,
                timeout_s: 2,
                grace_s: 1,
            });
            let launch = codex_ssh_launch(options).expect("a launch");
            launch.ready().await.expect("a start");
            // Beats keep it there past the timeout.
            let stdio = launch.handle().stdio().expect("stdio").expect("the streams");
            tokio::time::sleep(Duration::from_secs(3)).await;
            assert!(!machine.marked().is_empty());
            machine.stops_reach_it(false);
            launch.handle().kill(Signal::KILL).expect("a kill");
            drop(stdio);
            let deadline = Instant::now() + Duration::from_secs(15);
            while !machine.marked().is_empty() {
                assert!(Instant::now() < deadline, "the host did not stop it");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }

    #[test]
    fn reaps_what_the_app_server_left_there_when_the_connection_is_lost_and_confirms_it() {
        local(async {
            let machine = machine();
            let mut options = options(&machine);
            options.env.insert("ORRERY_STAND_IN_CHILD".to_owned(), "1".to_owned());
            let launch = codex_ssh_launch(options).expect("a launch");
            launch.ready().await.expect("a start");
            until(|| {
                machine
                    .stand_in_entries()
                    .iter()
                    .any(|entry| entry.get("child").is_some())
            })
            .await;
            assert!(machine.marked().len() >= 2);
            // ssh dies as a lost connection would end it
            launch.handle().kill(Signal::KILL).expect("a kill");
            launch.handle().exited().await.expect("an exit");
            assert_eq!(machine.marked(), [0; 0]);
        });
    }

    #[test]
    fn gives_up_on_a_host_that_starts_codex_without_reading_orrerys_input() {
        local(async {
            let machine = machine();
            let mut options = options(&machine);
            options.env.insert("BIG".to_owned(), String::new());
            machine.hears_only(&format!("{}{CODEX_SSH_GO}\n", codex_ssh_env_input(&options.env)));
            // More than the pipe to ssh holds.
            options.env.insert("BIG".to_owned(), "x".repeat(1 << 20));
            options.start_timeout_ms = Some(4_000);
            let error = refused(&machine, options).await;
            assert!(!machine.stand_in_entries().is_empty(), "Codex was started");
            assert_eq!(
                error.message(),
                "agent codex: host build-box did not start Codex in time"
            );
        });
    }

    #[test]
    fn keeps_a_launch_fenced_while_ssh_is_gone_and_the_host_cannot_confirm_the_stop() {
        local(async {
            let machine = machine();
            let launch = codex_ssh_launch(options(&machine)).expect("a launch");
            launch.ready().await.expect("a start");
            machine.stops_reach_it(false);
            launch.handle().kill(Signal::KILL).expect("a kill");
            let exited = launch.handle().exited();
            let error = launch.cleanup().await.expect_err("no confirmation");
            assert!(error.is(ErrorCode::AgentTransport));
            assert_eq!(error.detail("reason"), Some(&json!("remote-cleanup-unconfirmed")));
            tokio::time::sleep(Duration::from_millis(300)).await;
            // ssh here is gone, yet the launch is not counted ended
            assert!(!exited.is_settled());
            machine.stops_reach_it(true);
            launch.cleanup().await.expect("a clean end");
            exited.await.expect("an exit");
            assert_eq!(machine.marked(), [0; 0]);
        });
    }

    #[test]
    fn refuses_a_codex_there_that_is_not_a_pinned_build() {
        local(async {
            let machine = machine();
            let mut options = options(&machine);
            options.pins.as_mut().expect("pins").images = images(&"0".repeat(64));
            let error = refused(&machine, options).await;
            assert!(
                error
                    .message()
                    .contains("on host build-box is not a build Orrery verified"),
                "{error}"
            );
            assert_eq!(error.detail("sha256"), Some(&json!(sha(&machine.codex_bin))));
            assert_eq!(machine.stand_in_entries(), [Value::Null; 0]);
        });
    }

    #[test]
    fn refuses_a_package_file_that_is_not_the_pinned_one() {
        local(async {
            let machine = machine();
            machine.dir.write("remote-codex/codex-package.json", "{}\n");
            let error = refused(&machine, options(&machine)).await;
            assert!(
                error
                    .message()
                    .contains("the package's codex-package.json on host build-box is not the file Orrery verified"),
                "{error}"
            );
            assert_eq!(machine.stand_in_entries(), [Value::Null; 0]);
        });
    }

    #[test]
    fn refuses_a_package_file_reached_through_a_link() {
        local(async {
            let machine = machine();
            let file = machine.path("remote-codex/codex-package.json");
            let aside = machine.path("remote-codex/aside.json");
            std::fs::rename(&file, &aside).expect("a rename");
            std::os::unix::fs::symlink(&aside, &file).expect("a link");
            let error = refused(&machine, options(&machine)).await;
            assert!(
                error.message().contains("is not a plain file reached through no link"),
                "{error}"
            );
        });
    }

    #[test]
    fn refuses_a_bubblewrap_on_its_path_there_that_is_not_roots_alone() {
        local(async {
            let machine = machine();
            crate::codex_ssh_fixture::executable(machine.dir.write("remote-bin/bwrap", "#!/bin/sh\n"));
            let error = refused(&machine, options(&machine)).await;
            assert!(
                error.message().contains(&format!(
                    "Codex would run the bubblewrap at {}",
                    machine.path("remote-bin/bwrap")
                )),
                "{error}"
            );
            assert_eq!(machine.stand_in_entries(), [Value::Null; 0]);
        });
    }

    #[test]
    fn refuses_a_process_that_does_not_run_the_file_the_host_checked() {
        local(async {
            let machine = machine();
            // A script is checked as a file, but the kernel runs its interpreter.
            std::fs::remove_file(&machine.codex_bin).expect("the copy of bash");
            let script = machine.dir.write(
                "remote-codex/bin/codex",
                &format!(
                    "#!{}\n{} \"$@\"\n",
                    crate::codex_ssh_fixture::bash().display(),
                    crate::codex_ssh_fixture::stand_in_command()
                ),
            );
            crate::codex_ssh_fixture::executable(&script);
            let mut options = options(&machine);
            options.pins.as_mut().expect("pins").images = images(&sha(&script));
            let error = refused(&machine, options).await;
            assert!(
                error
                    .message()
                    .contains("does not run the Codex file the host checked before starting it"),
                "{error}"
            );
            // killed before Orrery said anything to it
            assert!(
                machine
                    .stand_in_entries()
                    .iter()
                    .all(|entry| entry.get("method").is_none())
            );
        });
    }

    #[test]
    fn refuses_a_codex_missing_there_naming_the_host() {
        local(async {
            let machine = machine();
            let mut options = options(&machine);
            options.command = "codex-not-installed".to_owned();
            let error = refused(&machine, options).await;
            assert!(error.is(ErrorCode::AgentNotFound));
            assert!(error.message().contains("host build-box has no Codex CLI"), "{error}");
        });
    }

    #[test]
    fn refuses_a_working_directory_that_is_not_there() {
        local(async {
            let machine = machine();
            let mut options = options(&machine);
            options.cwd = machine.path("nowhere");
            let error = refused(&machine, options).await;
            assert!(error.is(ErrorCode::ConfigInvalid), "{error}");
        });
    }

    #[test]
    fn says_when_ssh_cannot_be_started_or_reach_the_host() {
        local(async {
            let machine = machine();
            machine
                .dir
                .write("ssh", "#!/bin/sh\necho 'no route to host' >&2\nexit 255\n");
            let launch = codex_ssh_launch(options(&machine)).expect("a launch");
            let error = launch.ready().await.expect_err("a refusal");
            assert!(error.is(ErrorCode::AgentTransport));
            assert_eq!(error.message(), "agent codex: ssh could not reach host build-box");
            until(|| launch.handle().stderr_tail().contains("no route to host")).await;

            std::fs::remove_file(machine.path("ssh")).expect("ssh");
            let launch = codex_ssh_launch(options(&machine)).expect("a launch");
            let error = launch.ready().await.expect_err("a refusal");
            assert_eq!(error.message(), "cannot start ssh for host 'build-box'");
            // Nothing can run there.
            launch.cleanup().await.expect("nothing to clean up");
            launch.handle().exited().await.expect("an exit");
        });
    }
}

mod heartbeat {
    use orrery_base::node_error::stream_error;
    use orrery_testkit::local;
    use pretty_assertions::assert_eq;

    use super::*;

    fn relay(stdin: impl AsyncWrite + Unpin + 'static) -> impl AsyncWrite + Unpin {
        with_heartbeat(stdin, 60_000, Promise::with_resolver().0)
    }

    #[test]
    fn a_line_is_flushed_once_ssh_has_all_of_it() {
        local(async {
            let (stdin, mut ssh) = tokio::io::duplex(4);
            let mut relay = relay(stdin);
            relay.write_all(b"a line\n").await.expect("a write");
            let mut flushed = Box::pin(relay.flush());
            assert!(futures_util::poll!(&mut flushed).is_pending());
            let mut read = [0; 7];
            let (flushed, read_all) = tokio::join!(flushed, ssh.read_exact(&mut read));
            flushed.expect("a flush");
            read_all.expect("the line");
            assert_eq!(&read, b"a line\n");
        });
    }

    #[test]
    fn a_line_ssh_does_not_take_fails_for_the_one_who_sent_it() {
        local(async {
            let (stdin, ssh) = tokio::io::duplex(4);
            drop(ssh);
            let mut relay = relay(stdin);
            relay.write_all(b"a line\n").await.expect("a write");
            for sent in [relay.flush().await, relay.write_all(b"more\n").await] {
                assert_eq!(
                    stream_error("write", &sent.expect_err("it is gone")).message(),
                    "write EPIPE"
                );
            }
        });
    }
}
