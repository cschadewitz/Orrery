//! Reading one file of a run's workspace, contained in it (#2539), the same set over every way there
//! is: this machine and an SSH host's `python3` helper, and a real sshd in orrery-daemon's
//! `workspace_read_ssh`. A race is made to happen by acting inside the open. Where what was opened
//! cannot be shown to be in the workspace, over SFTP and on macOS and Windows, nothing is opened.
//!
//! From packages/agents/test/workspace-read-2539.test.ts.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{ChildProcess, ErrorCode, SpawnOptions, json};
use orrery_contracts::agents::model::SshHost as SshSpec;
use orrery_contracts::agents::{AgentHost, HostFileSystem, WorkspaceCopy, WorkspaceCopyRequest, WorkspaceReads};
use orrery_hosts::ssh_owned_helper_script::OWNED_FS_HELPER_BOOTSTRAP;
use orrery_hosts::workspace_read::{WorkspaceReadSeam, copy_workspace_file, posix_workspace_path};
use orrery_hosts::{SshHost, SshHostOptions};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::workspace_contained::*;

#[cfg(target_os = "linux")]
mod made_up;
#[cfg(target_os = "linux")]
pub mod on_linux;

/// A host to read from, by its file system.
pub type Files = Rc<dyn HostFileSystem>;

pub fn reads(files: &Files) -> &dyn WorkspaceReads {
    files.workspace().expect("a host that reads workspaces")
}

/// An SSH host whose helper is started by `program`, and that has no SFTP.
fn helper_by(program: &'static str, args: Vec<String>) -> SshHost {
    let options = SshHostOptions {
        sftp: false,
        open_owned_helper: Some(Rc::new(move || {
            ChildProcess::spawn(program, &args, &SpawnOptions::default())
        })),
        ..SshHostOptions::default()
    };
    ssh_host(options)
}

pub fn ssh_host(options: SshHostOptions) -> SshHost {
    let mut spec = SshSpec::new("remote".to_owned(), "invalid".to_owned());
    spec.ssh_binary = "orrery-no-such-ssh".to_owned();
    SshHost::new(spec, options)
}

/// `before` is Python run first: it may replace `os.open` to act at the moment of an open.
pub fn helper(before: &str) -> Files {
    let program = format!("{before}\n{OWNED_FS_HELPER_BOOTSTRAP}");
    let args = ["-I", "-u", "-c", &program].map(str::to_owned);
    helper_by("python3", args.into()).fs()
}

/// `Unsupported` in the same words for every path, there or not, and not a byte given.
async fn expect_unsupported(copy: impl AsyncFn(&WorkspaceCopyRequest) -> (WorkspaceCopy, String)) {
    let bed = Bed::new();
    bed.link(&bed.p("outside/secret.txt"), "ws/link");
    let mut answers = Vec::new();
    for root in ["ws", "nowhere"] {
        for path in [
            "a.txt",
            "src/b.txt",
            "nothing",
            "link",
            "../outside/secret.txt",
            "/etc/passwd",
        ] {
            let what = WorkspaceCopyRequest {
                root: bed.p(root),
                ..bed.request(path)
            };
            answers.push(copy(&what).await);
        }
    }
    assert!(
        matches!(answers[0].0, WorkspaceCopy::Unsupported { .. }),
        "{:?}",
        answers[0]
    );
    assert_eq!(answers[0].1, "");
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
}

#[test]
fn a_daemons_own_host_that_is_not_linux_serves_no_path_and_looks_at_none() {
    for platform in ["darwin", "win32", "freebsd"] {
        local(expect_unsupported(async |what| {
            let seam = WorkspaceReadSeam {
                before_lookup: Some(Arc::new(|| panic!("looked"))),
                found: Some(Arc::new(|| panic!("looked"))),
                platform: Some(platform),
                scan_limit: None,
            };
            let kept = Kept::default();
            let result = copy_workspace_file(what, &kept, &seam).await.unwrap();
            (result, String::from_utf8(kept.bytes.take()).unwrap())
        }));
    }
}

#[test]
fn an_ssh_host_without_a_usable_helper_serves_no_path() {
    let sh = |command: &str| helper_by("sh", vec!["-c".to_owned(), command.to_owned()]);
    let hosts: [fn(&dyn Fn(&str) -> SshHost) -> Files; 4] = [
        // No python3.
        |sh| sh("head -c 9 >/dev/null; exit 127").fs(),
        // A python3 that cannot run the helper.
        |sh| sh(r#"echo '{"hello": 1, "usable": false}'; cat >/dev/null"#).fs(),
        // The helper is turned off.
        |_| {
            ssh_host(SshHostOptions {
                owned_helper: false,
                ..SshHostOptions::default()
            })
            .fs()
        },
        // Not Linux.
        |_| helper("import sys\nsys.platform = \"darwin\""),
    ];
    for host in hosts {
        local(async {
            let files = host(&sh);
            expect_unsupported(async |what| copied(reads(&files), what).await).await;
        });
    }
}

/// SFTP is not asked instead, though the host's other files are read over it.
#[test]
fn an_ssh_host_without_a_helper_does_not_go_over_sftp() {
    local(async {
        let sessions = Rc::new(Cell::new(0));
        let counted = sessions.clone();
        let host = ssh_host(SshHostOptions {
            open_owned_helper: Some(Rc::new(|| {
                let args = ["-c", "head -c 9 >/dev/null; exit 127"];
                ChildProcess::spawn("sh", &args, &SpawnOptions::default())
            })),
            open_sftp_channel: Some(Rc::new(move || {
                counted.set(counted.get() + 1);
                ChildProcess::spawn("sh", &["-c", "exit 1"], &SpawnOptions::default())
            })),
            ..SshHostOptions::default()
        });
        let files = host.fs();
        expect_unsupported(async |what| copied(reads(&files), what).await).await;
        assert_eq!(sessions.get(), 0);
        files.read_file("/etc/hostname").await.unwrap_err();
        assert!(sessions.get() > 0);
    });
}

#[test]
fn an_ssh_host_that_does_not_answer_fails_without_the_path() {
    local(async {
        let args = ["-c", "head -c 9 >/dev/null; exit 255"].map(str::to_owned);
        let files = helper_by("sh", args.into()).fs();
        let bed = Bed::new();
        let kept = Kept::default();
        let error = reads(&files).copy(&bed.request("src/b.txt"), &kept).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport));
        assert_eq!(error.message(), "the SSH host did not answer a read of the workspace");
        assert_eq!(json!(error.details()), json!({ "hostId": "remote" }));
    });
}

/// It may hold anything a name may, and never climbs.
#[test]
fn a_workspace_path_is_relative_to_the_workspace() {
    let name = |roots: &[&str], path: &str| posix_workspace_path(roots, path);
    assert_eq!(name(&["/ws"], r"..a/b:c\d").as_deref(), Some(r"..a/b:c\d"));
    assert_eq!(name(&["/link", "/real/ws"], "/real/ws/a").as_deref(), Some("a"));
    assert_eq!(name(&["/ws"], "/ws").as_deref(), Some("."));
    for path in ["..", "../ws/a", "a/../../b", "/", "/wsx/a", "/ws/../a"] {
        assert_eq!(name(&["/ws"], path), None, "{path}");
    }
}
