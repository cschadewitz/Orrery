//! A session on an SSH host (#1166): only `codex app-server` runs there, started over the host's SSH
//! configuration, checked and bound by the host before Orrery speaks to it, owned by a supervisor
//! there and stopped with a confirmation.
//!
//! From packages/agents/test/codex-app-server-ssh-1166.test.ts, whose cases without a session are in
//! `codex_app_server_remote/tests.rs`.

use std::rc::Rc;

use orrery_base::Result;
use orrery_contracts::acp::StopReason;
use orrery_contracts::agents::{AgentSession, SecretsConfig, SshHost as SshSpec};
use orrery_guards::native_tool_hook_session::CodexAppServerHook;
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_app_server_config::{CodexApprovalPolicy, CodexSandboxMode, CodexThreadPolicy};
use crate::codex_app_server_remote::{CodexSshHeartbeat, CodexSshView, codex_local_view};
use crate::codex_app_server_session::open_codex_app_server_session;
use crate::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use crate::codex_config_fixture::*;
use crate::codex_session_fixture::*;
use crate::codex_ssh_fixture::{RemoteMachine, SECRET_VALUE, executable, images};

/// What Codex answers there, with a thread in `ws`.
fn answers(machine: &RemoteMachine) -> Value {
    json!({
        "initialize": merged(init(), json!({ "codexHome": machine.path(".codex") })),
        "config/read": config_read(ConfigRead::default()),
        "configRequirements/read": no_requirements(),
        "hooks/list": no_hooks(),
        "mcpServerStatus/list": no_mcp_servers(),
        "account/read": { "account": { "type": "apiKey" }, "userId": null, "requiresOpenaiAuth": true },
        "thread/start": thread(json!({ "cwd": machine.ws })),
        "model/list": { "data": [], "nextCursor": null },
        "thread/unsubscribe": { "status": "unsubscribed" },
    })
}

fn machine() -> RemoteMachine {
    let machine = RemoteMachine::new(&Value::Null);
    machine.answer(&answers(&machine));
    machine
}

/// The agent there, with `more` in its environment.
fn environment(machine: &RemoteMachine, more: Value) -> Value {
    merged(json!(machine.env()), more)
}

fn there(machine: &RemoteMachine, over: Value) -> orrery_contracts::agents::AgentSpec {
    let spec = json!({
        "command": machine.codex_bin,
        "args": [machine.stand_in],
        "hostId": "build-box",
        "env": machine.env(),
    });
    agent(merged(spec, over))
}

/// Open a session on `machine`, with what `change` sets of its options.
async fn open(
    machine: &RemoteMachine,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> Result<Rc<dyn AgentSession>> {
    let mut spec = SshSpec::new("build-box".to_owned(), "build-box.invalid".to_owned());
    spec.ssh_binary = machine.path("ssh");
    spec.remote_shell = "bash -c".to_owned();
    let policy = CodexThreadPolicy {
        approval_policy: CodexApprovalPolicy::OnRequest,
        sandbox: CodexSandboxMode::WorkspaceWrite,
    };
    let mut options = OpenCodexAppServerSessionOptions::new(
        Rc::new(SshHost::new(spec, SshHostOptions::default())),
        there(machine, json!({})),
        machine.ws.clone(),
        policy,
    );
    options.overrides.remote_pins = Some(machine.pins.clone());
    change(&mut options);
    open_codex_app_server_session(options).await
}

/// Whether ssh was started with this command line to stop a launch.
fn stops(line: &str) -> bool {
    !line.contains("orrery_relay") && line.contains("orrery_stop")
}

/// This machine's view of its files, seen as `boot_id` and `mnt_ns`.
fn view(boot_id: &str, mnt_ns: &str) -> Option<Rc<dyn Fn() -> Option<CodexSshView>>> {
    let view = CodexSshView {
        boot_id: boot_id.to_owned(),
        mnt_ns: mnt_ns.to_owned(),
    };
    Some(Rc::new(move || Some(view.clone())))
}

/// Paths of Orrery's that no root of the thread is near.
fn far_away() -> Vec<String> {
    vec!["/orrery-1166-nowhere/config".to_owned()]
}

#[test]
fn runs_a_turn_there_with_the_environment_over_stdin_and_nothing_of_it_in_any_argument_list() {
    local(async {
        let machine = machine();
        let session = open(&machine, |_| {}).await.unwrap();
        assert_eq!(session.acp_session_id(), "thr_1");
        let updates = Updates::of(&session);
        assert_eq!(prompt(&session, "hi").await.unwrap().stop_reason, StopReason::EndTurn);
        let said = updates.kind("agent_message_chunk");
        assert_eq!(said.len(), 1);
        assert_eq!(said[0]["content"]["text"], "hello from the host");
        let started = machine.stand_in_entries().swap_remove(0);
        // The host started the checked file with Orrery's policy as session flags, then app-server,
        // in the working directory there, with the agent's variable from stdin.
        let argv = started["argv"].as_array().unwrap();
        for given in ["-c", "approval_policy=\"on-request\"", "app-server"] {
            assert!(argv.contains(&json!(given)), "{given} in {argv:?}");
        }
        assert_eq!(started["env"], json!({ "ORRERY_1166_KEY": SECRET_VALUE }));
        assert_eq!(started["cwd"], json!(machine.ws));
        assert!(!machine.ssh_log().unwrap().contains("sk-orrery-1166"));
        assert!(!machine.marked().is_empty());
        session.close().await.unwrap();
        session.terminated().expect("a process to end").await.unwrap();
        // Closed means stopped there: nothing of the launch runs, confirmed over its own connection.
        assert_eq!(machine.marked(), [0; 0]);
        let log = machine.ssh_log().unwrap();
        assert!(log.lines().any(|line| line.contains("orrery_relay")));
        assert!(log.lines().any(stops));
    });
}

#[test]
fn does_not_count_the_app_server_stopped_when_the_host_cannot_confirm_it() {
    local(async {
        let machine = machine();
        machine.stops_reach_it(false);
        let session = open(&machine, |_| {}).await.unwrap();
        assert_fails(
            session.close().await,
            json!({ "code": "AGENT_TRANSPORT", "details": { "reason": "remote-cleanup-unconfirmed" } }),
        );
    });
}

#[test]
fn stops_an_app_server_that_ends_before_the_handshake_once() {
    local(async {
        let machine = machine();
        let stand_in = machine.dir.write("remote-codex/gone.sh", "read -r _\nexit 3\n");
        let gone = there(&machine, json!({ "args": [stand_in] }));
        let error = failure(open(&machine, |o| o.agent = gone).await);
        assert_has(&error_json(&error), json!({ "code": "AGENT_TRANSPORT" }));
        assert_eq!(machine.marked(), [0; 0]);
        let log = machine.ssh_log().unwrap();
        assert_eq!(log.lines().filter(|line| stops(line)).count(), 1, "{log}");
    });
}

#[test]
fn checks_the_roots_against_orrerys_protected_paths_where_the_host_shares_this_machines_view_of_its_files() {
    local(async {
        let machine = machine();
        let ours = format!("{}/.orrery", machine.ws);
        let error = failure(open(&machine, |o| o.protected_paths = vec![ours.clone()]).await);
        let overlap = format!(
            "the thread could write {}, which overlaps Orrery's protected {ours}",
            machine.ws
        );
        assert_contains(error.message(), &overlap);
        // Apart from the roots (this test's directory is under /tmp, itself a root): the session opens.
        let session = open(&machine, |o| o.protected_paths = far_away()).await.unwrap();
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_when_it_cannot_tell_the_roots_apart_from_orrerys_protected_paths() {
    local(async {
        let machine = machine();
        let here = codex_local_view().expect("this machine's view");
        let refused = open(&machine, |o| {
            o.protected_paths = far_away();
            o.overrides.remote_local_view = view(&here.boot_id, "mnt:[0]");
        });
        assert_contains(
            failure(refused.await).message(),
            "Orrery cannot establish that the thread's writable roots on host build-box are apart from its protected \
             files (host build-box runs on Orrery's own kernel in another mount namespace",
        );
        assert_eq!(machine.marked(), [0; 0]);
    });
}

#[test]
fn refuses_a_session_that_can_write_on_another_kernel_and_opens_a_read_only_one_there() {
    local(async {
        // A synthetic host on another kernel: its storage could be anything, so nothing tells its
        // roots apart from Orrery's protected files.
        let machine = machine();
        let elsewhere = |o: &mut OpenCodexAppServerSessionOptions| {
            o.protected_paths = far_away();
            o.overrides.remote_local_view = view("another-kernel", "mnt:[1]");
        };
        assert_contains(
            failure(open(&machine, elsewhere).await).message(),
            "Orrery cannot establish that the thread's writable roots on host build-box are apart from its protected \
             files (host build-box runs another kernel",
        );
        assert_eq!(machine.marked(), [0; 0]);

        let mut read_only = answers(&machine);
        read_only["thread/start"]["sandbox"] = json!({ "type": "readOnly" });
        read_only["config/read"] = config_read(ConfigRead {
            policy: json!({ "sandbox_mode": "read-only" }),
            ..ConfigRead::default()
        });
        machine.answer(&read_only);
        let session = open(&machine, |o| {
            elsewhere(o);
            o.thread.sandbox = CodexSandboxMode::ReadOnly;
        });
        session.await.unwrap().close().await.unwrap();
    });
}

#[test]
fn starts_no_replacement_while_the_lost_app_servers_stop_is_unconfirmed_and_ends_the_session() {
    local(async {
        let machine = machine();
        let lingering = environment(&machine, json!({ "ORRERY_STAND_IN_LINGER": "1" }));
        let session = open(&machine, |o| {
            o.agent = there(&machine, json!({ "env": lingering }));
            o.overrides.remote_heartbeat = Some(CodexSshHeartbeat {
                interval_ms: 500,
                timeout_s: 2,
                grace_s: 1,
            });
        });
        let session = session.await.unwrap();
        machine.stops_reach_it(false);
        // The connection is lost as a dropped network would lose it: ssh here dies, Codex there runs
        // on.
        machine.drop_connection();
        // A prompt in flight as the connection drops fails with it; the next one would restart Codex.
        failure(prompt(&session, "again").await);
        let error = failure(prompt(&session, "and again").await);
        assert_contains(
            error.message(),
            "could not be confirmed gone, so Orrery does not start another on its thread",
        );
        let entries = machine.stand_in_entries();
        assert_eq!(entries.iter().filter(|e| e.get("argv").is_some()).count(), 1);
        assert!(!machine.marked().is_empty());
        machine.stops_reach_it(true);
        // What Orrery could not stop, the host's own watchdog does once the input ended.
        for _ in 0..150 {
            if machine.marked().is_empty() {
                return;
            }
            pause(100).await;
        }
        panic!("still running after 15 s: {:?}", machine.marked());
    });
}

/// The session is refused as `expected` says before Codex ran there.
async fn assert_never_started(
    machine: &RemoteMachine,
    expected: Value,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> String {
    let error = failure(open(machine, change).await);
    assert_has(&error_json(&error), expected);
    assert_eq!(machine.stand_in_entries(), [Value::Null; 0]);
    assert_eq!(machine.marked(), [0; 0]);
    error.message().to_owned()
}

#[test]
fn refuses_a_codex_there_that_is_not_a_pinned_build() {
    local(async {
        let machine = machine();
        let unverified = json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-image-unverified" } });
        let mut pins = machine.pins.clone();
        pins.images = images(&"0".repeat(64));
        let why = assert_never_started(&machine, unverified, |o| o.overrides.remote_pins = Some(pins)).await;
        assert_contains(&why, "on host build-box is not a build Orrery verified");
    });
}

#[test]
fn refuses_a_package_file_there_that_is_not_the_pinned_one() {
    local(async {
        let machine = machine();
        machine.dir.write("remote-codex/codex-package.json", "{}\n");
        let why = assert_never_started(&machine, json!({}), |_| {}).await;
        assert_contains(
            &why,
            "the package's codex-package.json on host build-box is not the file Orrery verified",
        );
    });
}

#[test]
fn refuses_a_bubblewrap_on_codexs_path_there_that_is_not_roots_alone() {
    local(async {
        let machine = machine();
        executable(machine.dir.write("remote-bin/bwrap", "#!/bin/sh\n"));
        let why = assert_never_started(&machine, json!({}), |_| {}).await;
        let named = format!("Codex would run the bubblewrap at {}", machine.path("remote-bin/bwrap"));
        assert_contains(&why, &named);
    });
}

#[test]
fn refuses_a_codex_missing_there_naming_the_host() {
    local(async {
        let machine = machine();
        let missing = there(&machine, json!({ "command": "codex-not-installed" }));
        let why = assert_never_started(&machine, json!({ "code": "AGENT_NOT_FOUND" }), |o| o.agent = missing).await;
        assert_contains(&why, "host build-box has no Codex CLI");
    });
}

#[test]
fn refuses_a_working_directory_that_is_not_there() {
    local(async {
        let machine = machine();
        let nowhere = machine.path("nowhere");
        assert_never_started(&machine, json!({ "code": "CONFIG_INVALID" }), |o| o.cwd = nowhere).await;
    });
}

#[test]
fn refuses_orrerys_hook_before_ssh_runs() {
    local(async {
        let machine = machine();
        let refused = json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-remote-hook" } });
        assert_never_started(&machine, refused, |o| {
            o.native_tool_hook = Some(CodexAppServerHook {
                session_flags: Vec::new(),
                command: "x".to_owned(),
                admit: Rc::new(|_, _| Box::pin(async { Ok(()) })),
            });
        })
        .await;
        assert_eq!(machine.ssh_log(), None);
    });
}

#[test]
fn refuses_a_secret_reference_before_ssh_runs() {
    local(async {
        let machine = machine();
        let refused = json!({ "code": "NOT_SUPPORTED", "details": { "reason": "codex-remote-secret" } });
        let named = there(&machine, json!({ "env": { "TOKEN": { "secret": "tok" } } }));
        let secrets = json!({ "tok": { "host": "build-box", "provider": "env", "name": "TOKEN_SRC" } });
        assert_never_started(&machine, refused, |o| {
            o.agent = named;
            o.secrets = Some(serde_json::from_value::<SecretsConfig>(secrets).unwrap());
        })
        .await;
        assert_eq!(machine.ssh_log(), None);
    });
}
