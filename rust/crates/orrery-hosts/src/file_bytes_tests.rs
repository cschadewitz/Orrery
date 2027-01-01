//! `HostFileSystem::read_file_bytes` (#2535): a file's exact bytes from every kind of host. The SSH
//! host runs both of its ways: SFTP against the local SFTP server, and the one-command fallback
//! through an `ssh` stand-in that runs the remote command in a local shell, as sshd does. The same over
//! a real sshd is in orrery-daemon/tests/capabilities/file_bytes_ssh.rs.
//!
//! From packages/agents/test/host-file-bytes-2535.test.ts.

#[cfg(unix)]
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Promise, Result, json};
use orrery_contracts::agents::model::{LocalHost as LocalSpec, SshHost as SshSpec};
use orrery_contracts::agents::{AgentHost, HostFileTooLarge, ReadBytesOptions, is_host_file_missing};
use orrery_testkit::{TempWorkspace, local, repository, until};
use pretty_assertions::assert_eq;

use crate::fake_sftp_server::{Knobs, start};
use crate::{LocalHost, SshHost, SshHostOptions};

const LIMIT: u64 = 64 * 1024 * 1024;

fn every_byte() -> Vec<u8> {
    (0..=255).collect()
}

fn up_to(max_bytes: u64) -> ReadBytesOptions {
    ReadBytesOptions {
        max_bytes,
        signal: None,
    }
}

fn until_told(signal: AbortSignal) -> ReadBytesOptions {
    ReadBytesOptions {
        max_bytes: LIMIT,
        signal: Some(signal),
    }
}

async fn read(host: &dyn AgentHost, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
    host.fs().read_file_bytes(path, up_to(max_bytes)).await
}

pub(crate) fn p(dir: &TempWorkspace, path: &str) -> String {
    dir.join(path).to_str().unwrap().replace('\\', "/")
}

fn put(dir: &TempWorkspace, path: &str, bytes: &[u8]) -> String {
    std::fs::write(dir.join(path), bytes).unwrap();
    p(dir, path)
}

pub(crate) fn local_host() -> LocalHost {
    LocalHost::new(LocalSpec::new("local".to_owned()))
}

fn spec(ssh_binary: &str) -> SshSpec {
    let mut spec = SshSpec::new("remote".to_owned(), "build.example".to_owned());
    spec.ssh_binary = ssh_binary.to_owned();
    spec.remote_shell = "sh -c".to_owned();
    spec
}

/// An SSH host whose SFTP channel is the local server with these knobs. Its `ssh` is none, or a stand-in.
fn over_sftp(knobs: Knobs, max_read_bytes: Option<u64>, ssh_binary: &str) -> SshHost {
    let options = SshHostOptions {
        open_sftp_channel: Some(Rc::new(move || Ok(start(knobs.clone())))),
        max_read_bytes,
        ..SshHostOptions::default()
    };
    SshHost::new(spec(ssh_binary), options)
}

fn sftp_host(knobs: Knobs) -> SshHost {
    over_sftp(knobs, None, "orrery-no-such-ssh")
}

/// The server with a size to report that is not the file's.
fn reporting(size: u64) -> SshHost {
    sftp_host(Knobs {
        stat_size: Some(size),
        ..Knobs::default()
    })
}

/// A stand-in for `ssh`: `body`, in bash, with the remote command in `$*`.
#[cfg(unix)]
pub(crate) fn ssh(dir: &TempWorkspace, body: &str) -> String {
    let skip = r#"while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done; shift"#;
    let script = format!(
        "exec /bin/bash -c '{}' ssh \"$@\"",
        format!("{skip}\n{body}").replace('\'', r"'\''")
    );
    dir.script("ssh", &script).to_str().unwrap().to_owned()
}

/// What the stand-in of [`shell_host`] does: a login banner, the remote command in a local shell, and a
/// goodbye.
#[cfg(unix)]
const LOGIN: &str = r#"printf 'Welcome to the build box (no newline)'
/bin/sh -c "$*"; code=$?; printf 'Goodbye\n'; exit $code"#;

/// An SSH host with no SFTP subsystem, whose `ssh` is `body`.
#[cfg(unix)]
pub(crate) fn ssh_host(dir: &TempWorkspace, body: &str, request_timeout_ms: Option<u64>) -> SshHost {
    let options = SshHostOptions {
        sftp: false,
        request_timeout_ms,
        ..SshHostOptions::default()
    };
    SshHost::new(spec(&ssh(dir, body)), options)
}

/// One whose `ssh` runs the remote command in a local shell, between a banner and a goodbye.
#[cfg(unix)]
fn shell_host(dir: &TempWorkspace) -> SshHost {
    ssh_host(dir, LOGIN, None)
}

/// One where what the remote command prints goes through `filter`, a shell command, with no goodbye: a
/// channel that cuts or changes it.
#[cfg(unix)]
fn filtered(dir: &TempWorkspace, filter: &str) -> SshHost {
    let body = format!(
        "printf 'Welcome to the build box (no newline)'\n/bin/sh -c \"$*\" | {filter}; exit ${{PIPESTATUS[0]}}"
    );
    ssh_host(dir, &body, None)
}

/// Run `test` on a local host, an SSH host over SFTP, and an SSH host without SFTP.
fn on_each_kind(test: impl AsyncFn(&TempWorkspace, &dyn AgentHost)) {
    type Make = fn(&TempWorkspace) -> Box<dyn AgentHost>;
    let kinds: &[Make] = &[
        |_| Box::new(local_host()),
        |_| Box::new(sftp_host(Knobs::default())),
        // The stand-in is a shell script.
        #[cfg(unix)]
        |dir| Box::new(shell_host(dir)),
    ];
    for make in kinds {
        local(async {
            let dir = TempWorkspace::new();
            test(&dir, &*make(&dir)).await;
        });
    }
}

#[track_caller]
fn too_large(result: Result<Vec<u8>>) -> HostFileTooLarge {
    let error = result.expect_err("a refusal");
    *error
        .downcast_ref::<HostFileTooLarge>()
        .unwrap_or_else(|| panic!("{error:?}"))
}

/// A failure of the connection that names the host and the file.
#[track_caller]
fn failed(result: Result<Vec<u8>>, path: &str, contains: &str) -> OrreryError {
    let error = result.expect_err("a failure");
    assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
    assert!(error.message().contains(contains), "{}", error.message());
    assert_eq!(error.detail("hostId"), Some(&json!("remote")));
    assert_eq!(error.detail("path"), Some(&json!(path)));
    error
}

#[test]
fn gives_the_exact_bytes_of_a_png_of_every_byte_value_and_of_an_empty_file() {
    on_each_kind(async |dir, host| {
        let png = repository().join("docs/agents/model-discovery/claude.png");
        let picture = std::fs::read(&png).unwrap();
        assert_eq!(&picture[1..4], b"PNG");
        let png = png.to_str().unwrap().replace('\\', "/");
        assert!(read(host, &png, LIMIT).await.unwrap() == picture);

        let path = put(dir, "every byte's file.bin", &every_byte());
        assert_eq!(read(host, &path, LIMIT).await.unwrap(), every_byte());
        // What the text read makes of the same file, which is why there is a byte read.
        assert_ne!(host.fs().read_file(&path).await.unwrap().as_bytes(), every_byte());

        let empty = put(dir, "empty.bin", b"");
        assert!(read(host, &empty, LIMIT).await.unwrap().is_empty());
    });
}

#[test]
fn reads_nothing_for_a_caller_that_has_already_aborted() {
    on_each_kind(async |dir, host| {
        let path = put(dir, "f.bin", &every_byte());
        let gone = AbortSignal::aborted_with(OrreryError::plain("no longer wanted"));
        let refused = host.fs().read_file_bytes(&path, until_told(gone)).await.unwrap_err();
        assert_eq!(refused.message(), "no longer wanted");
    });
}

#[test]
fn gives_a_file_of_many_read_windows_whole() {
    on_each_kind(async |dir, host| {
        let big: Vec<u8> = (0..5 * 1024 * 1024 + 17_usize)
            .map(|i| (i * 31 + (i >> 8)) as u8)
            .collect();
        let path = put(dir, "big.bin", &big);
        assert!(read(host, &path, LIMIT).await.unwrap() == big);
    });
}

#[test]
fn gives_a_file_at_the_limit_and_refuses_one_byte_more_by_name_returning_nothing_of_it() {
    on_each_kind(async |dir, host| {
        let path = put(dir, "f.bin", &every_byte());
        assert_eq!(read(host, &path, 256).await.unwrap().len(), 256);
        let refused = too_large(read(host, &path, 255).await);
        let expected = HostFileTooLarge {
            max_bytes: 255,
            size: Some(256),
        };
        assert_eq!(refused, expected);
        assert_eq!(
            refused.to_string(),
            "the file is 256 bytes, over the 255-byte read limit"
        );
    });
}

#[test]
fn refuses_a_huge_file_by_its_size_without_reading_it() {
    on_each_kind(async |dir, host| {
        let path = put(dir, "huge.bin", b"");
        let sparse = std::fs::File::options().write(true).open(&path).unwrap();
        sparse.set_len(3 << 30).unwrap();
        let started = Instant::now();
        assert_eq!(too_large(read(host, &path, LIMIT).await).size, Some(3 << 30));
        assert!(started.elapsed() < Duration::from_secs(10));
    });
}

#[cfg(unix)]
#[test]
fn follows_a_link_as_the_text_read_does() {
    on_each_kind(async |dir, host| {
        let target = put(dir, "target.bin", &every_byte());
        std::os::unix::fs::symlink(target, dir.join("link.bin")).unwrap();
        assert_eq!(read(host, &p(dir, "link.bin"), LIMIT).await.unwrap(), every_byte());
    });
}

#[test]
fn fails_for_a_missing_file_and_for_a_directory() {
    on_each_kind(async |dir, host| {
        let missing = read(host, &p(dir, "missing.bin"), LIMIT).await.unwrap_err();
        let message = missing.message().to_lowercase();
        assert!(message.contains("no such file"), "{message}");
        read(host, &p(dir, ""), LIMIT).await.unwrap_err();
    });
}

#[test]
fn marks_a_missing_file_where_the_host_can_tell_as_the_text_read_does() {
    local(async {
        let dir = TempWorkspace::new();
        let path = p(&dir, "no.bin");
        let hosts: [&dyn AgentHost; 2] = [&local_host(), &sftp_host(Knobs::default())];
        for host in hosts {
            assert!(is_host_file_missing(&read(host, &path, LIMIT).await.unwrap_err()));
        }
        #[cfg(unix)]
        {
            let error = failed(read(&shell_host(&dir), &path, LIMIT).await, &path, "");
            assert!(!is_host_file_missing(&error));
        }
    });
}

#[cfg(unix)]
#[test]
fn refuses_a_fifo_instead_of_waiting_for_a_writer() {
    local(async {
        let dir = TempWorkspace::new();
        let path = p(&dir, "pipe.bin");
        let made = std::process::Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        let hosts: [&dyn AgentHost; 2] = [&local_host(), &shell_host(&dir)];
        for host in hosts {
            let error = read(host, &path, LIMIT).await.unwrap_err();
            assert!(error.message().contains("not an ordinary file"), "{}", error.message());
        }
    });
}

// Over SFTP.

#[test]
fn over_sftp_other_than_the_reported_bytes_is_an_error_never_a_short_or_long_file() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &[7; 100_000]);
        // The server says more than it sends (a file cut meanwhile) or less (one that grew).
        let cut = read(&reporting(100_001), &path, LIMIT).await;
        failed(cut, &path, "got 100000 of the 100001 bytes the host reported");
        let grown = read(&reporting(10), &path, LIMIT).await;
        failed(grown, &path, "of the 10 bytes the host reported");
        // One that lies its way under the limit still cannot send more than it.
        let lied = HostFileTooLarge {
            max_bytes: 50_000,
            size: None,
        };
        assert_eq!(too_large(read(&reporting(10), &path, 50_000).await), lied);
        assert_eq!(lied.to_string(), "the file is over the 50000-byte read limit");
    });
}

#[test]
fn over_sftp_it_holds_to_the_hosts_own_read_cap_when_that_is_the_smaller_one() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &[0; 2_000]);
        let host = over_sftp(Knobs::default(), Some(1_000), "orrery-no-such-ssh");
        let refused = HostFileTooLarge {
            max_bytes: 1_000,
            size: Some(2_000),
        };
        assert_eq!(too_large(read(&host, &path, LIMIT).await), refused);
    });
}

#[cfg(unix)]
#[test]
fn takes_the_one_command_way_when_the_subsystem_is_refused() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &every_byte());
        let refusing = Knobs {
            refuse: true,
            ..Knobs::default()
        };
        // The host's own cap is of reads over SFTP: this way gets the caller's limit.
        let host = over_sftp(refusing, Some(10), &ssh(&dir, LOGIN));
        assert_eq!(read(&host, &path, LIMIT).await.unwrap(), every_byte());
    });
}

/// In TypeScript the read goes on after its caller stopped waiting, up to its next piece. So here: its
/// handle is closed, and the session is still good.
#[test]
fn over_sftp_a_stopped_read_closes_its_file() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &vec![1; 8 * 1024 * 1024]);
        let knobs = Knobs::default();
        let log = knobs.log.clone();
        let host = sftp_host(knobs);
        let abort = AbortController::new();
        let fs = host.fs();
        let reading = Promise::spawn({
            let (fs, path, signal) = (fs.clone(), path.clone(), abort.signal());
            async move { fs.read_file_bytes(&path, until_told(signal)).await.map(drop) }
        });
        tokio::task::yield_now().await;
        abort.abort(OrreryError::plain("no longer wanted"));
        assert_eq!(reading.await.unwrap_err().message(), "no longer wanted");
        let small = put(&dir, "g.bin", &every_byte());
        assert_eq!(read(&host, &small, LIMIT).await.unwrap(), every_byte());
        until(|| log.borrow().iter().filter(|line| *line == "close").count() == 2).await;
    });
}

// Without SFTP: by one command.

/// Bytes the remote command prints before the file: a newline, the token, the size line.
#[cfg(unix)]
const PREFIX: usize = 1 + 32 + 1 + "100000".len() + 1;

/// Newlines all through it, so a channel that rewrites them shows.
#[cfg(unix)]
fn lines() -> Vec<u8> {
    b"0123456\n".repeat(12_500)
}

#[cfg(unix)]
#[test]
fn by_a_command_a_connection_that_cuts_or_changes_the_file_is_an_error_never_a_damaged_file() {
    let cases = [
        // The connection ends inside the file.
        (
            format!("head -c {}", PREFIX + 60_000),
            "got 60000 of the 100000 bytes the host reported",
        ),
        // It ends after the file, before the closing line.
        (
            format!("head -c {}", PREFIX + 100_000),
            "before the host said that was all of it",
        ),
        // It ends before the size.
        ("head -c 10".to_owned(), "ssh read failed for"),
        // The channel rewrites line ends.
        (r"sed 's/$/\r/'".to_owned(), "ssh read failed for"),
    ];
    for (filter, message) in cases {
        local(async {
            let dir = TempWorkspace::new();
            let path = put(&dir, "f.bin", &lines());
            let host = filtered(&dir, &filter);
            let error = failed(read(&host, &path, LIMIT).await, &path, message);
            if filter == "head -c 10" {
                let exit = format!("ssh read failed for {path}: exit");
                assert!(error.message().starts_with(&exit), "{}", error.message());
            }
        });
    }
}

#[cfg(unix)]
#[test]
fn by_a_command_it_stops_with_an_error_when_more_comes_than_the_host_reported() {
    local(async {
        // The stand-in changes the reported size, as if the file grew after it was measured.
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &[1; 100_000]);
        let host = filtered(&dir, "sed -u '2s/100000/99999/'");
        let more = "more than the 99999 bytes the host reported came; the file changed";
        failed(read(&host, &path, LIMIT).await, &path, more);
    });
}

/// Sends the size line and some of the file, says its process id, and then nothing more.
#[cfg(unix)]
fn stalls(dir: &TempWorkspace) -> String {
    let (sent, pid) = (PREFIX + 60_000, p(dir, "pid"));
    format!("/bin/sh -c \"$*\" | head -c {sent}; echo $$ > '{pid}.part'; mv '{pid}.part' '{pid}'; exec sleep 600")
}

/// The `ssh` that wrote its id is gone.
#[cfg(unix)]
async fn ssh_ended(dir: &TempWorkspace) {
    let pid = dir.read("pid").trim().to_owned();
    let stat = format!("/proc/{pid}");
    if Path::new("/proc/self").exists() {
        until(|| !Path::new(&stat).exists()).await;
        return;
    }
    let alive = || {
        let mut kill = std::process::Command::new("kill");
        kill.args(["-0", &pid]).stderr(std::process::Stdio::null());
        kill.status().unwrap().success()
    };
    until(|| !alive()).await;
}

#[cfg(unix)]
#[test]
fn by_a_command_it_gives_up_on_a_host_that_stops_sending_and_ends_its_ssh() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &[1; 100_000]);
        let host = ssh_host(&dir, &stalls(&dir), Some(1_000));
        let silent = "the host sent nothing for 1000 ms";
        failed(read(&host, &path, LIMIT).await, &path, silent);
        ssh_ended(&dir).await;
    });
}

#[cfg(unix)]
#[test]
fn by_a_command_it_stops_at_once_when_the_caller_aborts_and_ends_its_ssh() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &[1; 100_000]);
        let host = ssh_host(&dir, &stalls(&dir), None);
        let abort = AbortController::new();
        let reading = Promise::spawn({
            let (fs, path, signal) = (host.fs(), path.clone(), abort.signal());
            async move { fs.read_file_bytes(&path, until_told(signal)).await.map(drop) }
        });
        until(|| dir.join("pid").exists()).await;
        assert!(!reading.is_settled());
        abort.abort(OrreryError::plain("no longer wanted"));
        assert_eq!(reading.await.unwrap_err().message(), "no longer wanted");
        ssh_ended(&dir).await;
    });
}

#[cfg(unix)]
#[test]
fn by_a_command_it_waits_for_a_slow_host_that_keeps_sending_for_longer_than_without_a_byte() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &lines());
        let out = p(&dir, "out");
        let slow = format!(
            "/bin/sh -c \"$*\" > '{out}'
for i in 0 1 2 3 4 5; do tail -c +$((i * 20000 + 1)) '{out}' | head -c 20000; sleep 0.4; done"
        );
        let host = ssh_host(&dir, &slow, Some(1_500));
        let started = Instant::now();
        assert!(read(&host, &path, LIMIT).await.unwrap() == lines());
        assert!(started.elapsed() > Duration::from_millis(1_500));
    });
}

#[test]
fn by_a_command_it_fails_typed_when_ssh_cannot_be_started() {
    local(async {
        let options = SshHostOptions {
            sftp: false,
            ..SshHostOptions::default()
        };
        let host = SshHost::new(spec("orrery-no-such-ssh"), options);
        let path = "/w/a.bin";
        failed(
            read(&host, path, LIMIT).await,
            path,
            "ssh read failed for /w/a.bin: spawn",
        );
    });
}

/// What a profile prints is not taken for the file, but there is an end to it.
#[cfg(unix)]
#[test]
fn by_a_command_a_host_that_only_talks_is_given_up_on() {
    local(async {
        let dir = TempWorkspace::new();
        let path = put(&dir, "f.bin", &every_byte());
        let host = ssh_host(&dir, "exec cat /dev/zero", None);
        let unknown = "the host did not report the file's size";
        failed(read(&host, &path, LIMIT).await, &path, unknown);
    });
}
