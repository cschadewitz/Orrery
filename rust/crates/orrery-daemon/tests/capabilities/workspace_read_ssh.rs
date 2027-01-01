//! Reading one file of a run's workspace over a real SSH connection (#2539): the set that
//! orrery-hosts runs over this machine and over the helper, through a throwaway loopback sshd, the
//! real `ssh` client and the default `bash -lc` remote shell. Skipped without `/usr/sbin/sshd`, unless
//! `ORRERY_REQUIRE_SSHD=1`.
//!
//! From the last part of packages/agents/test/workspace-read-2539.test.ts.

use orrery_contracts::agents::{AgentHost as _, WorkspaceReads};
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};

use crate::sshd::LoopbackSshd;
use crate::support::within_a_minute;
use crate::workspace_contained::*;

#[test]
fn a_workspace_file_over_a_real_sshd() {
    let Some(sshd) = LoopbackSshd::start() else {
        return;
    };
    within_a_minute(async {
        let host = SshHost::new(sshd.spec(), SshHostOptions::default());
        let files = host.fs();
        let reads: &dyn WorkspaceReads = files.workspace().unwrap();
        gives_a_files_exact_bytes(reads).await;
        refuses_what_is_outside(reads).await;
        refuses_what_is_no_ordinary_file_without_waiting_on_one(reads).await;
        refuses_the_locations_it_is_told_to(reads).await;
        answers_gone(reads).await;
        says_changed(reads).await;
        does_not_copy_a_file_over_the_limit(reads).await;
        passes_on_what_its_caller_could_not_do_with_a_piece(reads).await;
        host.close();
    });
}
