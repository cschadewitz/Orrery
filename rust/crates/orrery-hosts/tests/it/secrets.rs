//! How a host is asked whether a secret is there: the hosts' part of packages/daemon/test/secrets-read-336.test.ts.
//! What `secrets.check` makes of the answer is tested in orrery-config.

use std::time::Duration;

use orrery_contracts::agents::AgentHost;
use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_testkit::{TempWorkspace, local, until};

fn ssh_host(dir: &TempWorkspace, script: &str) -> SshHost {
    let mut spec = SshSpec::new("box".to_owned(), "box.example".to_owned());
    spec.ssh_binary = dir.script("ssh", script).to_str().unwrap().to_owned();
    let options = SshHostOptions {
        sftp: false,
        ..SshHostOptions::default()
    };
    SshHost::new(spec, options)
}

/// A probe's exit status is all that is read, however much it prints: nothing waits for a reader.
#[test]
fn a_probe_that_prints_a_great_deal_still_answers() {
    local(async {
        let dir = TempWorkspace::new();
        let host = ssh_host(&dir, "printf '%0100000d' 0\nprintf '%0100000d' 0 >&2\nexit 0");
        let status = host.exec_status().expect("an ssh host answers with a status alone");
        let answer = tokio::time::timeout(Duration::from_secs(10), status.exec_status("probe", 15_000)).await;
        assert_eq!(answer.expect("it ends").unwrap(), Some(0));
    });
}

/// Each probe is one ssh process, and they run at the same time: the bound is the caller's.
#[test]
fn probes_run_side_by_side() {
    local(async {
        let dir = TempWorkspace::new();
        let (count, gate) = (dir.join("count"), dir.join("go"));
        let script = format!(
            "echo started >> '{}'\nwhile [ ! -e '{}' ]; do sleep 0.02; done\nexit 3",
            count.display(),
            gate.display()
        );
        let host = ssh_host(&dir, &script);
        let status = host.exec_status().unwrap();
        let started = || std::fs::read_to_string(&count).unwrap_or_default().lines().count();
        let let_go = async {
            until(|| started() == 2).await;
            dir.write("go", "");
        };
        let (first, second, ()) = tokio::join!(
            status.exec_status("probe", 15_000),
            status.exec_status("probe", 15_000),
            let_go
        );
        assert_eq!((first.unwrap(), second.unwrap()), (Some(3), Some(3)));
        assert_eq!(started(), 2);
    });
}

/// The status is `None` for an ssh that cannot be started, or the error of starting it, and never an answer.
#[test]
fn an_ssh_that_is_not_there_answers_nothing() {
    local(async {
        let dir = TempWorkspace::new();
        let mut spec = SshSpec::new("box".to_owned(), "box.example".to_owned());
        spec.ssh_binary = dir.join("no-ssh").to_str().unwrap().to_owned();
        let host = SshHost::new(spec, SshHostOptions::default());
        let answer = host.exec_status().unwrap().exec_status("probe", 15_000).await;
        assert!(!matches!(answer, Ok(Some(_))), "{answer:?}");
    });
}
