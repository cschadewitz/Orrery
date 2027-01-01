//! Reading one file of a run's workspace over a real SSH connection (#2539): the set that
//! orrery-hosts runs over this machine and over the helper, through a throwaway loopback sshd, the
//! real `ssh` client and the default `bash -lc` remote shell. Skipped without `/usr/sbin/sshd`, unless
//! `ORRERY_REQUIRE_SSHD=1`.
//!
//! And what git calls changed there (#2544), with the look at those files.
//!
//! From the last parts of packages/agents/test/workspace-read-2539.test.ts and
//! packages/daemon/test/files-ssh-native-2544.test.ts.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::process::Command;

use orrery_contracts::agents::{
    AgentHost as _, WorkspaceChanges, WorkspaceChangesRequest, WorkspaceLook, WorkspaceLookRequest, WorkspaceReads,
};
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::sshd::LoopbackSshd;
use crate::support::{text, within_a_minute};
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

fn git(cwd: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let mut git = Command::new("git");
    let output = git.args(who).args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn names_what_git_calls_changed_since_a_commit_asked_on_the_host() {
    let Some(sshd) = LoopbackSshd::serving(true) else {
        return;
    };
    within_a_minute(async {
        let dir = TempWorkspace::new();
        dir.write("ws/kept.txt", "kept\n");
        dir.write("ws/edited.txt", "as it was\n");
        dir.write("outside.txt", "SECRET");
        let ws = dir.join("ws");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", "-A"],
            &["commit", "-qm", "one"],
        ] {
            git(&ws, args);
        }
        let base = git(&ws, &["rev-parse", "HEAD"]);
        fs::write(ws.join("edited.txt"), "edited by a command\n").unwrap();
        fs::write(ws.join("new é.txt"), "made by a command\n").unwrap();

        let host = SshHost::new(sshd.spec(), SshHostOptions::default());
        let files = host.fs();
        let reads: &dyn WorkspaceReads = files.workspace().unwrap();
        let names = RefCell::new(Vec::new());
        let request = WorkspaceChangesRequest {
            root: text(&ws),
            base,
            ..WorkspaceChangesRequest::default()
        };
        let name = |name: Option<&str>| names.borrow_mut().push(name.unwrap().to_owned());
        let answer = reads.changes(&request, &name).await.unwrap();
        assert_eq!(answer, WorkspaceChanges::Listed { gaps: Vec::new() });
        let mut names = names.into_inner();
        names.sort();
        assert_eq!(names, ["edited.txt", "new é.txt"]);
        let look = WorkspaceLookRequest {
            root: text(&ws),
            root_may_be_link: true,
            paths: ["edited.txt", "new é.txt", "../outside.txt"].map(str::to_owned).into(),
            refuse: Vec::new(),
        };
        let WorkspaceLook::Looked { files } = reads.look(&look).await.unwrap() else {
            panic!("it looked at none")
        };
        let paths: Vec<Option<&str>> = files.iter().map(|file| Some(file.as_ref()?.path.as_str())).collect();
        assert_eq!(paths, [Some("edited.txt"), Some("new é.txt"), None]);
        host.close();
    });
}
