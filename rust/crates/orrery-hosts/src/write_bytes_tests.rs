//! `HostFileSystem::write_file_bytes` (#2543): a file's exact bytes onto every kind of host, whole or
//! not at all. An SSH host writes through one command, here an `ssh` stand-in that runs it in a local
//! shell, as sshd does; orrery-daemon/tests/capabilities/file_bytes_ssh.rs has it over a real sshd.
//!
//! From packages/agents/test/host-write-bytes-2543.test.ts.

use std::collections::VecDeque;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{AbortController, OrreryError, Result};
use orrery_contracts::agents::{AgentHost, BytePieces, WriteBytesSource};
use orrery_testkit::{TempWorkspace, local, until};
use pretty_assertions::assert_eq;

#[cfg(unix)]
use orrery_base::{ErrorCode, json};
#[cfg(unix)]
use orrery_contracts::agents::shell_quote;

#[cfg(unix)]
use crate::SshHost;
#[cfg(unix)]
use crate::file_bytes_tests::ssh_host;
use crate::file_bytes_tests::{local_host, p};

fn every_byte() -> Vec<u8> {
    (0..=255).collect()
}

/// One thing a source does when it is asked for its next piece.
enum Next {
    Piece(Vec<u8>),
    Fail(&'static str),
    Abort(AbortController),
    /// Until something is in this folder.
    WaitIn(std::path::PathBuf),
    #[cfg(unix)]
    Wait(std::path::PathBuf),
}

struct Scripted(VecDeque<Next>);

#[async_trait(?Send)]
impl BytePieces for Scripted {
    async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            match self.0.pop_front() {
                None => return Ok(None),
                Some(Next::Piece(piece)) => return Ok(Some(piece)),
                Some(Next::Fail(message)) => return Err(OrreryError::plain(message)),
                Some(Next::Abort(stop)) => stop.abort(OrreryError::plain("no longer wanted")),
                Some(Next::WaitIn(folder)) => {
                    until(|| std::fs::read_dir(&folder).unwrap().next().is_some()).await;
                }
                #[cfg(unix)]
                Some(Next::Wait(file)) => until(|| file.exists()).await,
            }
        }
    }
}

fn source(size: usize, script: impl IntoIterator<Item = Next>) -> WriteBytesSource {
    WriteBytesSource {
        size: size as u64,
        pieces: Box::new(Scripted(script.into_iter().collect())),
        signal: None,
    }
}

fn pieces<const N: usize>(size: usize, pieces: [Vec<u8>; N]) -> WriteBytesSource {
    source(size, pieces.map(Next::Piece))
}

async fn write(host: &dyn AgentHost, path: &str, source: WriteBytesSource) -> Result<()> {
    host.fs().write_file_bytes(path, source).await
}

fn in_folder(dir: &TempWorkspace, folder: &str) -> Vec<String> {
    let entries = std::fs::read_dir(dir.join(folder)).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn make_folder(dir: &TempWorkspace, folder: &str) {
    std::fs::create_dir_all(dir.join(folder)).unwrap();
}

/// What `ssh` does with the remote command, when nothing goes wrong.
#[cfg(unix)]
const SHELL: &str = r#"/bin/sh -c "$*""#;

/// As over a real connection: the remote command does not end with `ssh`, only its input does. It says
/// when it has `started` and when it is `over`. The `exit` keeps the stand-in a process of its own, which
/// alone is killed.
#[cfg(unix)]
fn outlives_ssh(dir: &TempWorkspace) -> String {
    r#"/bin/bash -c 'touch "$2/started"; cat | /bin/sh -c "$1"; touch "$2/over"' - "$*" WORK <&0; exit $?"#
        .replace("WORK", &p(dir, ""))
}

/// Run `test` on a local host and on an SSH host.
fn on_each_kind(test: impl AsyncFn(&TempWorkspace, &dyn AgentHost)) {
    type Make = fn(&TempWorkspace) -> Box<dyn AgentHost>;
    let kinds: &[Make] = &[
        |_| Box::new(local_host()),
        // The stand-in is a shell script.
        #[cfg(unix)]
        |dir| Box::new(ssh_host(dir, SHELL, None)),
    ];
    for make in kinds {
        local(async {
            let dir = TempWorkspace::new();
            test(&dir, &*make(&dir)).await;
        });
    }
}

#[test]
fn writes_every_byte_value_in_order_makes_the_folder_and_leaves_nothing_else_there() {
    on_each_kind(async |dir, host| {
        let big = every_byte().repeat(12_000);
        let target = p(dir, "out/it's a picture.bin");
        let parts = [&big[..1], &big[1..1_048_577], &big[1_048_577..]].map(<[u8]>::to_vec);
        write(host, &target, pieces(big.len(), parts)).await.unwrap();
        assert!(std::fs::read(&target).unwrap() == big);
        assert_eq!(in_folder(dir, "out"), ["it's a picture.bin"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        }

        write(host, &p(dir, "out/empty.bin"), pieces(0, [])).await.unwrap();
        assert_eq!(std::fs::read(dir.join("out/empty.bin")).unwrap(), b"");
    });
}

#[test]
fn replaces_what_is_there_and_a_link_in_its_place_is_not_followed() {
    on_each_kind(async |dir, host| {
        make_folder(dir, "out");
        std::fs::write(dir.join("out/a.bin"), "old").unwrap();
        let target = p(dir, "out/a.bin");
        write(host, &target, pieces(256, [every_byte()])).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), every_byte());
        #[cfg(unix)]
        {
            std::fs::write(dir.join("elsewhere"), "not to be touched").unwrap();
            std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join("out/link.bin")).unwrap();
            let target = p(dir, "out/link.bin");
            write(host, &target, pieces(256, [every_byte()])).await.unwrap();
            assert_eq!(std::fs::read(dir.join("elsewhere")).unwrap(), b"not to be touched");
            assert!(std::fs::symlink_metadata(&target).unwrap().is_file());
            assert_eq!(std::fs::read(&target).unwrap(), every_byte());
            // Nor is the file put into a folder that the link leads to.
            make_folder(dir, "folder");
            std::os::unix::fs::symlink(dir.join("folder"), dir.join("out/to-folder.bin")).unwrap();
            let target = p(dir, "out/to-folder.bin");
            write(host, &target, pieces(256, [every_byte()])).await.unwrap();
            assert!(std::fs::symlink_metadata(&target).unwrap().is_file());
            assert_eq!(std::fs::read(&target).unwrap(), every_byte());
            assert!(in_folder(dir, "folder").is_empty());
            assert_eq!(in_folder(dir, "out"), ["a.bin", "link.bin", "to-folder.bin"]);
        }
    });
}

#[test]
fn leaves_the_old_file_and_another_writes_staging_file_when_the_pieces_fail_come_short_or_are_too_many() {
    on_each_kind(async |dir, host| {
        let leftover = ".orrery-000000000000000000000000.part";
        make_folder(dir, "out");
        std::fs::write(dir.join("out/a.bin"), "old").unwrap();
        std::fs::write(dir.join("out").join(leftover), "of a write that was killed").unwrap();
        let target = p(dir, "out/a.bin");
        let broken = || [Next::Piece(every_byte()), Next::Fail("the source broke")];
        for (source, message) in [
            // As many bytes as were promised had come: a source that then fails still publishes nothing.
            (source(256, broken()), "the source broke"),
            (source(512, broken()), "the source broke"),
            (pieces(257, [every_byte()]), "got 256 of the 257 bytes"),
            (pieces(255, [every_byte()]), "more than the 255 bytes"),
            (pieces(256, [every_byte(), every_byte()]), "more than the 256 bytes"),
        ] {
            let error = write(host, &target, source).await.unwrap_err();
            assert!(error.message().contains(message), "{error}");
        }
        until(|| in_folder(dir, "out") == [leftover, "a.bin"]).await;
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        write(host, &target, pieces(256, [every_byte()])).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), every_byte());
        let left = std::fs::read(dir.join("out").join(leftover)).unwrap();
        assert_eq!(left, b"of a write that was killed");
    });
}

#[test]
fn stops_when_it_is_no_longer_wanted_and_leaves_nothing() {
    let stopped = async |dir: &TempWorkspace, host: &dyn AgentHost| {
        let stop = AbortController::new();
        let signal = stop.signal().clone();
        let script = [
            Next::Piece(every_byte()),
            // Not before there is something to clear up.
            Next::WaitIn(dir.join("out")),
            Next::Abort(stop),
            Next::Piece(every_byte()),
        ];
        make_folder(dir, "out");
        let source = WriteBytesSource {
            signal: Some(signal),
            ..source(512, script)
        };
        let error = write(host, &p(dir, "out/a.bin"), source).await.unwrap_err();
        assert!(error.message().contains("no longer wanted"), "{error}");
    };
    local(async {
        let dir = TempWorkspace::new();
        stopped(&dir, &local_host()).await;
        until(|| in_folder(&dir, "out").is_empty()).await;
    });
    #[cfg(unix)]
    local(async {
        let dir = TempWorkspace::new();
        stopped(&dir, &ssh_host(&dir, &outlives_ssh(&dir), None)).await;
        until(|| dir.join("over").exists()).await;
        assert!(in_folder(&dir, "out").is_empty());
    });
}

/// It runs to its end, or stops and clears up, whether or not its caller still waits.
#[test]
fn a_write_whose_caller_has_gone_is_finished() {
    on_each_kind(async |dir, host| {
        let target = p(dir, "out/a.bin");
        let parts = [every_byte(), every_byte()];
        let waited = tokio::time::timeout(Duration::ZERO, write(host, &target, pieces(512, parts)));
        assert!(waited.await.is_err());
        until(|| std::fs::read(&target).is_ok_and(|bytes| bytes.len() == 512)).await;
        assert_eq!(in_folder(dir, "out"), ["a.bin"]);
    });
}

/// Writing over an SSH connection that fails.
#[cfg(unix)]
async fn failed(host: &SshHost, dir: &TempWorkspace, source: WriteBytesSource, message: &str) {
    let target = p(dir, "out/a.bin");
    let error = write(host, &target, source).await.unwrap_err();
    assert!(error.is(ErrorCode::AgentTransport), "{error}");
    assert!(error.message().contains(message), "{error}");
    assert_eq!(
        error.message().split(": ").next(),
        Some(&*format!("ssh write failed for {target}"))
    );
    assert_eq!(error.detail("hostId"), Some(&json!("remote")));
    assert_eq!(error.detail("path"), Some(&json!(target)));
}

#[cfg(unix)]
#[test]
fn publishes_nothing_when_the_connection_is_cut_before_the_last_byte() {
    local(async {
        let dir = TempWorkspace::new();
        // The remote command gets only the first 100 bytes, then the end of its input.
        let host = ssh_host(&dir, &format!("head -c 100 | {SHELL}"), None);
        make_folder(&dir, "out");
        std::fs::write(dir.join("out/a.bin"), "old").unwrap();
        failed(&host, &dir, pieces(256, [every_byte()]), "got 100 of 256 bytes").await;
        assert_eq!(in_folder(&dir, "out"), ["a.bin"]);
        assert_eq!(std::fs::read(dir.join("out/a.bin")).unwrap(), b"old");
    });
}

#[cfg(unix)]
#[test]
fn publishes_nothing_when_more_bytes_come_than_were_promised_though_the_host_goes_on_without_us() {
    local(async {
        let dir = TempWorkspace::new();
        let host = ssh_host(&dir, &outlives_ssh(&dir), None);
        make_folder(&dir, "out");
        std::fs::write(dir.join("out/a.bin"), "old").unwrap();
        let too_many = [
            Next::Piece(every_byte()),
            Next::Piece(Vec::new()),
            Next::Wait(dir.join("started")),
            Next::Piece(every_byte()),
        ];
        failed(&host, &dir, source(256, too_many), "more than the 256 bytes").await;
        until(|| dir.join("over").exists()).await;
        assert_eq!(std::fs::read(dir.join("out/a.bin")).unwrap(), b"old");
        assert_eq!(in_folder(&dir, "out"), ["a.bin"]);
    });
}

/// An SSH host whose commands are those named and no others. The last thing that is asked of `renamer`
/// finds `swap` done: what stands at the target changed after the script looked.
#[cfg(unix)]
fn host_with(dir: &TempWorkspace, renamer: Option<&str>, swap: &str) -> SshHost {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let path = std::env::var("PATH").unwrap();
    // The system's own first: what else is in this process's path may need more than is in that folder.
    let places = format!("/bin:/usr/bin:{path}");
    let which = |name: &str| {
        std::env::split_paths(&places)
            .map(|at| at.join(name))
            .find(|at| at.exists())
    };
    for name in ["sh", "mkdir", "cat", "wc", "rm", "sync"] {
        symlink(which(name).unwrap(), bin.join(name)).unwrap();
    }
    let command = |name: &str, body: &str| {
        std::fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    // As on macOS: a `mv` that does not know the option does nothing.
    if renamer != Some("mv") {
        command("mv", r#"echo "mv: illegal option -- T" >&2; exit 64"#);
    }
    if let Some(name) = renamer {
        let target = shell_quote(&p(dir, "out/a.bin"));
        let aside = format!("PATH={} /bin/sh -c {}", shell_quote(&path), shell_quote(swap));
        let real = which(name).unwrap();
        let body = format!(
            r#"for last; do :; done; if [ "$last" = {target} ]; then {aside}; fi; exec {} "$@""#,
            real.display()
        );
        command(name, &body);
    }
    ssh_host(dir, &format!("PATH='{}' {SHELL}", bin.display()), None)
}

/// A machine without GNU's `mv` renames with Perl, and one without that with Python.
#[cfg(unix)]
fn renamers() -> impl Iterator<Item = &'static str> {
    let works = |command: &str, arg: &str| {
        let ran = std::process::Command::new(command).arg(arg).output();
        ran.is_ok_and(|ran| ran.status.success())
    };
    [("mv", "--help"), ("perl", "--version"), ("python3", "--version")]
        .into_iter()
        .filter_map(move |(name, arg)| works(name, arg).then_some(name))
}

#[cfg(unix)]
#[test]
fn puts_the_file_at_its_very_name_whatever_stands_there_by_then() {
    local(async {
        for renamer in renamers() {
            let dir = TempWorkspace::new();
            make_folder(&dir, "out");
            make_folder(&dir, "folder");
            let (folder, target) = (p(&dir, "folder"), p(&dir, "out/a.bin"));
            let link = format!("ln -s {} {}", shell_quote(&folder), shell_quote(&target));
            let host = host_with(&dir, Some(renamer), &link);
            write(&host, &target, pieces(256, [every_byte()])).await.unwrap();
            assert!(std::fs::symlink_metadata(&target).unwrap().is_file(), "{renamer}");
            assert_eq!(std::fs::read(&target).unwrap(), every_byte(), "{renamer}");
            assert!(in_folder(&dir, "folder").is_empty(), "{renamer}");
            assert_eq!(in_folder(&dir, "out"), ["a.bin"], "{renamer}");

            // A folder fails it, and nothing is put in that.
            std::fs::remove_file(&target).unwrap();
            std::fs::remove_dir_all(dir.join("bin")).unwrap();
            let host = host_with(&dir, Some(renamer), &format!("mkdir {}", shell_quote(&target)));
            let error = write(&host, &target, pieces(256, [every_byte()])).await.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::AgentTransport, "{renamer}");
            assert!(in_folder(&dir, "out/a.bin").is_empty(), "{renamer}");
            assert_eq!(in_folder(&dir, "out"), ["a.bin"], "{renamer}");
        }
    });
}

#[cfg(unix)]
#[test]
fn writes_nothing_on_a_host_that_has_no_way_to_rename_to_an_exact_name() {
    local(async {
        let dir = TempWorkspace::new();
        make_folder(&dir, "out");
        std::fs::write(dir.join("out/a.bin"), "old").unwrap();
        let host = host_with(&dir, None, ":");
        failed(&host, &dir, pieces(256, [every_byte()]), "no mv -T, perl or python3").await;
        assert_eq!(std::fs::read(dir.join("out/a.bin")).unwrap(), b"old");
        assert_eq!(in_folder(&dir, "out"), ["a.bin"]);
    });
}

#[cfg(unix)]
#[test]
fn says_what_the_host_said_when_it_cannot_write_there() {
    local(async {
        let dir = TempWorkspace::new();
        let host = ssh_host(&dir, SHELL, None);
        make_folder(&dir, "out/a.bin");
        failed(&host, &dir, pieces(256, [every_byte()]), "a folder is in its place").await;
        assert!(in_folder(&dir, "out/a.bin").is_empty());
        assert_eq!(in_folder(&dir, "out"), ["a.bin"]);
    });
}

#[cfg(unix)]
#[test]
fn gives_up_on_a_host_that_takes_nothing_and_does_not_reach_it_for_a_source_that_fails_at_once() {
    local(async {
        let dir = TempWorkspace::new();
        let reached = dir.join("reached");
        let body = format!("touch '{}'; exec sleep 60", reached.display());
        let host = ssh_host(&dir, &body, Some(300));
        let broken = source(0, [Next::Fail("no such file there")]);
        let error = write(&host, &p(&dir, "out/a.bin"), broken).await.unwrap_err();
        assert_eq!(error.message(), "no such file there");
        assert!(!reached.exists());
        failed(
            &host,
            &dir,
            pieces(256, [every_byte()]),
            "the host took nothing for 300 ms",
        )
        .await;
        assert!(reached.exists());
    });
}
