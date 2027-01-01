//! `read_file_bytes` over a real SSH connection (#2535): a throwaway loopback sshd, the real `ssh`
//! client and the default `bash -lc` remote shell, once with sshd's SFTP subsystem and once with an
//! sshd that refuses it, so the host goes the one-command way by itself. Skipped without
//! `/usr/sbin/sshd`, unless `ORRERY_REQUIRE_SSHD=1`.
//!
//! From packages/agents/test/ssh-file-bytes-native-2535.test.ts.

use std::fs;

use orrery_base::{ErrorCode, Result};
use orrery_contracts::agents::{AgentHost as _, HostFileTooLarge, ReadBytesOptions};
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_testkit::{TempWorkspace, repository};
use pretty_assertions::assert_eq;

use crate::sshd::LoopbackSshd;
use crate::support::{text, within_a_minute};

const LIMIT: u64 = 64 * 1024 * 1024;

/// The exact bytes of a PNG, of every byte value and of a large file, and none of one over the limit.
fn reads_files_as_they_are(sftp: bool) {
    let Some(sshd) = LoopbackSshd::serving(sftp) else {
        return;
    };
    within_a_minute(async {
        let dir = TempWorkspace::new();
        let started = dir.join("started");
        // Writes down how each `ssh` was started, and is it.
        let ssh = dir.script(
            "ssh",
            &format!(r#"printf '%s\n' "${{*##* }}" >> '{}'; exec ssh "$@""#, text(&started)),
        );
        let mut spec = sshd.spec();
        spec.ssh_binary = text(&ssh);
        let host = SshHost::new(spec, SshHostOptions::default());
        let read = async |path: &str, max_bytes: u64| -> Result<Vec<u8>> {
            let signal = None;
            host.fs()
                .read_file_bytes(path, ReadBytesOptions { max_bytes, signal })
                .await
        };

        let every_byte: Vec<u8> = (0..=255).collect();
        let big = every_byte.repeat(40_000); // 10 MB
        let at = |name: &str| text(&dir.join(name));
        fs::write(at("every byte.bin"), &every_byte).unwrap();
        fs::write(at("big.bin"), &big).unwrap();
        let png = repository().join("docs/agents/model-discovery/claude.png");
        assert!(read(&text(&png), LIMIT).await.unwrap() == fs::read(png).unwrap());
        assert_eq!(read(&at("every byte.bin"), LIMIT).await.unwrap(), every_byte);
        assert!(read(&at("big.bin"), LIMIT).await.unwrap() == big);
        let refused = read(&at("big.bin"), 1_000_000).await.unwrap_err();
        assert!(refused.downcast_ref::<HostFileTooLarge>().is_some(), "{refused}");
        let missing = read(&at("none.bin"), LIMIT).await.unwrap_err();
        assert_eq!(missing.code(), &ErrorCode::AgentTransport, "{missing}");
        assert!(missing.message().to_lowercase().contains("no such file"), "{missing}");

        // Which way it went: a command for each read, or none at all.
        let started = fs::read_to_string(started).unwrap();
        let commands = started.lines().filter(|last| *last != "sftp");
        assert_eq!(commands.count(), if sftp { 0 } else { 5 }, "{started}");
        host.close();
    });
}

#[test]
fn over_a_real_sshd_with_its_sftp_subsystem() {
    reads_files_as_they_are(true);
}

#[test]
fn over_a_real_sshd_that_refuses_the_sftp_subsystem() {
    reads_files_as_they_are(false);
}
