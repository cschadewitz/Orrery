//! The agent namespace preflight (#1862). It passes only when the namespaces were actually made,
//! always tries (a host setting only explains a failure), and otherwise names why not: not Linux,
//! no system bubblewrap or unshare, a namespace refusal (Docker's default seccomp profile, a host
//! setting, AppArmor's userns restriction), the namespace limit, a /proc mount refusal, or an
//! AppArmor profile that denies the mounts. Its line says "namespace preflight", advisory either
//! way, never that agents' sandboxes are available.
//!
//! Ported from packages/agents/test/agent-sandbox-probe-1862.test.ts. Which reason goes with what a
//! program said, and what the program is run with, is held to the TypeScript by recorded cases.

mod common;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use common::{Value, json, local};
use orrery_guards::agent_sandbox_probe::*;
use orrery_js::regexp;
use orrery_vectors::Answer;
use serde::Deserialize;

type Runs = Rc<RefCell<Vec<Value>>>;

/// A probe on a Linux host whose `/proc` says `host`, where a program would run as `ran`.
fn on(host: &[(&str, &str)], code: Option<i32>, stderr: &str) -> (AgentSandboxProbeOptions, Runs) {
    let host: HashMap<_, _> = host
        .iter()
        .map(|(path, value)| ((*path).to_owned(), (*value).to_owned()))
        .collect();
    let runs = Runs::default();
    let (seen, ran) = (
        runs.clone(),
        ProbeRun {
            code,
            stderr: stderr.into(),
        },
    );
    let options = AgentSandboxProbeOptions {
        platform: Some("linux".into()),
        bubblewrap: Some(Some("/usr/bin/bwrap".into())),
        unshare: Some(None),
        read_sysctl: Some(Rc::new(move |path| host.get(path).cloned())),
        run: Some(Rc::new(move |program, args| {
            seen.borrow_mut().push(json!([program, args]));
            let ran = ran.clone();
            Box::pin(async { ran })
        })),
        timeout: None,
    };
    (options, runs)
}

async fn line(host: &[(&str, &str)], code: Option<i32>, stderr: &str) -> String {
    namespace_preflight_line(&probe_agent_sandbox(on(host, code, stderr).0).await)
}

const RESTRICTED: (&str, &str) = ("/proc/sys/kernel/apparmor_restrict_unprivileged_userns", "1");

#[tokio::test(flavor = "current_thread")]
async fn is_available_only_when_bubblewrap_made_the_namespaces() {
    let (options, runs) = on(&[], Some(0), "");
    let status = probe_agent_sandbox(options).await;
    assert_eq!(
        status,
        AgentSandboxStatus::Available {
            via: AgentSandboxVia::Bubblewrap
        }
    );
    let run = runs.borrow()[0].clone();
    assert_eq!(run[0], "/usr/bin/bwrap");
    for arg in ["--unshare-user", "--unshare-pid"] {
        assert!(run[1].as_array().expect("arguments").contains(&json!(arg)));
    }
    assert_eq!(
        namespace_preflight_line(&status),
        "agent namespace preflight: passed via bubblewrap (advisory: a user, pid and mount namespace can be made here; each agent route still checks its own sandbox when a session starts)"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn falls_back_to_unshare_when_there_is_no_system_bubblewrap() {
    let (mut options, runs) = on(&[], Some(0), "");
    options.bubblewrap = Some(None);
    options.unshare = Some(Some("/usr/bin/unshare".into()));
    let status = probe_agent_sandbox(options).await;
    let line = namespace_preflight_line(&status);
    assert!(
        line.starts_with("agent namespace preflight: passed via unshare (advisory: "),
        "{line}"
    );
    let run = runs.borrow()[0].clone();
    assert_eq!(run[0], "/usr/bin/unshare");
    for arg in ["--user", "--pid", "--mount", "--propagation", "private"] {
        assert!(run[1].as_array().expect("arguments").contains(&json!(arg)));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn reports_dockers_default_seccomp_refusal_and_points_at_the_profile() {
    let host = [("/proc/sys/kernel/apparmor_restrict_unprivileged_userns", "0")];
    let said = "bwrap: No permissions to create new namespace: Operation not permitted";
    let line = line(&host, Some(1), said).await;
    let why = "agent namespace preflight: failed (creating a user namespace was refused; in Docker, the container's seccomp profile must allow it";
    assert!(line.starts_with(why), "{line}");
    assert!(line.contains("(advisory: agent routes that need a sandbox still refuse"));
    assert!(!line.contains("agent sandboxes"));
}

#[tokio::test(flavor = "current_thread")]
async fn names_apparmors_userns_restriction_when_it_is_on() {
    let line = line(&[RESTRICTED], Some(1), "bwrap: setting up uid map: Permission denied").await;
    assert!(
        line.contains("failed (kernel.apparmor_restrict_unprivileged_userns is 1"),
        "{line}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn names_dockers_apparmor_profile_when_it_denies_the_mounts_as_on_an_ubuntu_docker_host() {
    let host = [RESTRICTED, ("/proc/self/attr/current", "docker-default (enforce)\n")];
    let line = line(&host, Some(1), "bwrap: Failed to make / slave: Permission denied").await;
    let why = "agent namespace preflight: failed (AppArmor profile docker-default (enforce) denies the mounts ";
    assert!(line.starts_with(why), "{line}");
    assert!(line.contains("AppArmor profile that allows these mounts"));
}

#[tokio::test(flavor = "current_thread")]
async fn reports_the_seccomp_refusal_on_an_apparmor_host_too() {
    let host = [RESTRICTED, ("/proc/self/attr/current", "docker-default (enforce)")];
    let said = "bwrap: No permissions to create a new namespace, likely because the kernel does not allow non-privileged user namespaces.";
    let line = line(&host, Some(1), said).await;
    assert!(line.contains("seccomp profile must allow it"), "{line}");
}

#[tokio::test(flavor = "current_thread")]
async fn does_not_blame_seccomp_when_fresh_proc_cannot_be_mounted_or_the_namespace_limit_is_reached() {
    let said = "bwrap: Can't mount proc on /newroot/proc: Operation not permitted";
    let proc = line(&[("/proc/self/attr/current", "unconfined")], Some(1), said).await;
    assert!(proc.contains("failed (a fresh /proc could not be mounted "), "{proc}");
    assert!(
        proc.contains("masked /proc paths") && !proc.contains("seccomp"),
        "{proc}"
    );
    let said = "bwrap: Creating new namespace failed: No space left on device";
    let limit = line(&[], Some(1), said).await;
    assert!(
        limit.contains("failed (the user namespace limit was reached"),
        "{limit}"
    );
    assert!(!limit.contains("seccomp"), "{limit}");
}

#[tokio::test(flavor = "current_thread")]
async fn tries_even_when_a_host_setting_restricts_unprivileged_user_namespaces_and_uses_it_only_to_explain() {
    // A privileged daemon (root on a host) is not bound by the setting: the attempt decides.
    let (options, runs) = on(&[("/proc/sys/kernel/unprivileged_userns_clone", "0")], Some(0), "");
    let via = AgentSandboxVia::Bubblewrap;
    assert_eq!(
        probe_agent_sandbox(options).await,
        AgentSandboxStatus::Available { via }
    );
    assert_eq!(runs.borrow().len(), 1);
    let said = "bwrap: Creating new namespace failed: Operation not permitted";
    let line = line(&[("/proc/sys/user/max_user_namespaces", "0")], Some(1), said).await;
    assert!(
        line.contains("failed (user.max_user_namespaces is 0 on this host"),
        "{line}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn does_not_run_anything_when_nothing_is_installed_or_the_platform_is_not_linux() {
    let (mut nothing, runs) = on(&[], Some(0), "");
    nothing.bubblewrap = Some(None);
    let line = namespace_preflight_line(&probe_agent_sandbox(nothing).await);
    assert!(line.contains("no root-owned bwrap"), "{line}");
    assert!(runs.borrow().is_empty());
    let (mut mac, runs) = on(&[], Some(0), "");
    mac.platform = Some("darwin".into());
    let status = probe_agent_sandbox(mac).await;
    assert!(matches!(status, AgentSandboxStatus::Unavailable { .. }));
    assert!(runs.borrow().is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn never_claims_a_sandbox_for_a_run_that_did_not_exit_cleanly() {
    for (code, stderr) in [
        (None, "timed out"),
        (Some(1), ""),
        (Some(127), "bwrap: execvp /bin/true: No such file or directory"),
    ] {
        let status = probe_agent_sandbox(on(&[], code, stderr).0).await;
        assert!(matches!(status, AgentSandboxStatus::Unavailable { .. }));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn answers_on_this_machine() {
    let options = AgentSandboxProbeOptions {
        timeout: Some(Duration::from_secs(5)),
        ..AgentSandboxProbeOptions::default()
    };
    let line = namespace_preflight_line(&local(probe_agent_sandbox(options)).await);
    let shape = regexp!(r"^agent namespace preflight: (passed via \w+|failed \(.*\)) \(advisory: ");
    assert!(shape.test(&line), "{line}");
}

/// What starts the programs, on programs that are on every system.
#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn runs_a_program_with_a_deadline_and_says_how_it_ended() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = common::Dir::new();
    let program = |name: &str, script: &str| {
        let path = dir.write(name, format!("#!/bin/sh\n{script}\n"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("executable");
        path
    };
    let probe = async |program: &str, timeout: Duration| {
        let options = AgentSandboxProbeOptions {
            platform: Some("linux".into()),
            bubblewrap: Some(Some(program.to_owned())),
            unshare: Some(None),
            read_sysctl: Some(Rc::new(|_| None)),
            timeout: Some(timeout),
            ..AgentSandboxProbeOptions::default()
        };
        match local(probe_agent_sandbox(options)).await {
            AgentSandboxStatus::Available { via } => via.as_str().to_owned(),
            AgentSandboxStatus::Unavailable { reason } => reason,
        }
    };
    let long = Duration::from_secs(30);
    assert_eq!(probe(&program("passes", "exit 0"), long).await, "bubblewrap");
    let path = program("fails", r#"echo "$PATH $# ${HOME-no home}" >&2; exit 3"#);
    assert_eq!(probe(&path, long).await, format!("{path}: /usr/bin:/bin 10 no home"));
    let gone = dir.at("gone");
    assert_eq!(probe(&gone, long).await, format!("{gone}: ENOENT"));
    let stuck = program("stuck", "exec sleep 30");
    assert_eq!(
        probe(&stuck, Duration::from_millis(100)).await,
        format!("{stuck}: timed out")
    );
}

#[test]
fn says_why_as_typescript_does() {
    #[derive(Deserialize)]
    struct Given {
        platform: Option<String>,
        host: HashMap<String, String>,
        bubblewrap: Option<String>,
        unshare: Option<String>,
        ran: Value,
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    orrery_vectors::load("guards/host-probes.sandbox").check(|case| {
        let given: Given = case.input();
        let code = given.ran["code"].as_i64().map(|code| code as i32);
        let (mut options, runs) = on(&[], code, given.ran["stderr"].as_str().expect("text"));
        options.platform = given.platform.or(options.platform);
        options.bubblewrap = Some(given.bubblewrap);
        options.unshare = Some(given.unshare);
        options.read_sysctl = Some(Rc::new(move |path| given.host.get(path).cloned()));
        let line = namespace_preflight_line(&runtime.block_on(probe_agent_sandbox(options)));
        Answer::json(&json!({ "runs": *runs.borrow(), "line": line }))
    });
}
