//! Secret delivery over a real SSH connection (#336): a throwaway loopback sshd, the real `ssh`
//! client and the default `bash -lc` remote shell. Both ends are on this machine, so a scan of
//! every process's argument list while the agent starts covers the client and the server side.
//! Skipped without `/usr/sbin/sshd`, unless `ORRERY_REQUIRE_SSHD=1`. It needs no Codex.
//!
//! From packages/agents/test/secrets-ssh-native-336.test.ts.

use std::collections::BTreeSet;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use orrery_contracts::agents::{
    AgentHost, AgentSpec, ExecStatus, SecretDelivery, SecretSource, SecretSourceFile, SpawnAgentOptions,
};
use orrery_hosts::ssh_host::SshHost;
use orrery_js::buffer::to_base64;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::sshd::{LoopbackSshd, of_every_process};
use crate::support::text;

/// Run a test on this machine over SSH, for at most a minute.
fn over_ssh(test: impl AsyncFnOnce(SshHost)) {
    let Some(sshd) = LoopbackSshd::start() else { return };
    local(async {
        let limit = Duration::from_secs(60);
        let test = tokio::time::timeout(limit, test(sshd.host()));
        test.await.expect("the test took too long");
    });
}

#[test]
fn reads_the_value_in_the_agents_own_connection_and_never_shows_it_in_any_argument_list() {
    over_ssh(async |host| {
        let dir = TempWorkspace::new();
        let value = "native-secret-value-5555";
        let token = dir.write("token", &format!("{value}\n"));
        // Sample every process's arguments until the agent has reported, the preamble included.
        let (sampling, sampled) = mpsc::channel::<()>();
        let sampler = std::thread::spawn(move || {
            let needles = [value.to_owned(), to_base64(value.as_bytes())];
            let mut leaks = BTreeSet::new();
            while sampled.recv_timeout(Duration::from_millis(2)) == Err(RecvTimeoutError::Timeout) {
                let mut arguments = of_every_process("cmdline");
                arguments.retain(|(_, arguments)| needles.iter().any(|needle| arguments.contains(needle)));
                leaks.extend(arguments);
            }
            leaks
        });
        let agent = AgentSpec {
            command: "sh".to_owned(),
            args: vec!["-c".to_owned(), r#"printf '%s' "$TOKEN" > seen"#.to_owned()],
            ..AgentSpec::new("a".to_owned(), Default::default())
        };
        let secret = SecretDelivery {
            id: "token".to_owned(),
            source: SecretSource::File(SecretSourceFile { path: text(&token) }),
            env: vec!["TOKEN".to_owned()],
        };
        let options = SpawnAgentOptions {
            cwd: text(dir.path()),
            secrets: Some(vec![secret]),
            ..SpawnAgentOptions::default()
        };
        let process = host.spawn_agent(&agent, options).await.expect("an agent");
        let values = process.secret_values().expect("the values it was given");
        assert_eq!(values.get("token").map(String::as_str), Some(value));
        process.exited().await.expect("its end");
        drop(sampling);
        let leaks = sampler.join().expect("the samples");
        assert_eq!(dir.read("seen"), value);
        assert_eq!(leaks, BTreeSet::new());
    });
}

#[test]
fn answers_an_exit_status_only_probe_over_the_real_connection_output_discarded() {
    over_ssh(async |host| {
        let dir = TempWorkspace::new();
        dir.write("present", "x\n");
        let probe = async |name: &str| {
            let path = text(&dir.join(name));
            let command = format!(
                "{{ set +xv && exec 2>/dev/null; }} || exit 4; head -c 200000 /dev/zero; test -s '{path}' || exit 3"
            );
            ExecStatus::exec_status(&host, &command, 20_000)
                .await
                .expect("an answer")
        };
        assert_eq!(probe("present").await, Some(0));
        assert_eq!(probe("absent").await, Some(3));
        let killed = ExecStatus::exec_status(&host, "sleep 5", 200).await;
        assert_eq!(killed.expect("an answer"), None);
    });
}
