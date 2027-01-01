//! From packages/agents/test: hosts.test.ts (the SSH part), ssh-sftp.test.ts, ssh-failures.test.ts
//! and ssh-owned-fs-1032.test.ts, against the SFTP server in `fake_sftp_server`.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use orrery_js::json::{from_value, to_value};
use orrery_testkit::{TempWorkspace, local, until};
use pretty_assertions::assert_eq;
use serde_json::Value;
use tokio::time::sleep;

use super::*;
use crate::fake_sftp_server::{Knobs, start};

type Calls = Rc<RefCell<Vec<(String, Option<String>)>>>;

/// A directory that stands for the remote machine, and a host whose SFTP channel serves it.
struct Bed {
    dir: TempWorkspace,
    /// How many sessions were started, on every host of this bed.
    sessions: Rc<Cell<usize>>,
    /// The commands run in place of ssh, and what the next ones answer.
    calls: Calls,
    answer: Rc<RefCell<ExecResult>>,
}

/// A spec with the schema's defaults for what `fields` leaves out.
fn spec(fields: Value) -> SshSpec {
    let mut spec = SshSpec::new("remote".to_owned(), "invalid".to_owned());
    spec.ssh_binary = "orrery-no-such-ssh-binary".to_owned();
    let mut spec = to_value(&spec);
    for (name, value) in fields.as_object().into_iter().flatten() {
        spec[name] = value.clone();
    }
    from_value(spec).unwrap()
}

fn result(code: i32, stdout: &str, stderr: &str) -> ExecResult {
    ExecResult {
        code: Some(code),
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

impl Bed {
    fn new() -> Self {
        Bed {
            dir: TempWorkspace::new(),
            sessions: Rc::default(),
            calls: Rc::default(),
            answer: Rc::default(),
        }
    }

    /// A path on the "remote" machine, with forward slashes.
    fn p(&self, path: &str) -> String {
        self.dir.join(path).to_str().unwrap().replace('\\', "/")
    }

    /// `knobs(n)` sets the server's knobs for this host's n-th session.
    fn host_of(&self, knobs: impl Fn(usize) -> Knobs + 'static, options: SshHostOptions, extra: Value) -> SshHost {
        let (sessions, session) = (self.sessions.clone(), Cell::new(0));
        let (calls, answer) = (self.calls.clone(), self.answer.clone());
        let options = SshHostOptions {
            open_sftp_channel: Some(Rc::new(move || {
                sessions.set(sessions.get() + 1);
                session.set(session.get() + 1);
                Ok(start(knobs(session.get())))
            })),
            // Most of these tests are of the SFTP path; the helper has its own.
            owned_helper: options.open_owned_helper.is_some(),
            exec: Some(Rc::new(move |command, options| {
                calls.borrow_mut().push((command, options.stdin));
                let answer = answer.borrow().clone();
                Box::pin(async move { Ok(answer) })
            })),
            ..options
        };
        SshHost::new(spec(extra), options)
    }

    fn host(&self, knobs: Knobs, options: SshHostOptions) -> SshHost {
        self.host_of(move |_| knobs.clone(), options, json!({}))
    }

    fn healthy(&self) -> SshHost {
        self.host(Knobs::default(), SshHostOptions::default())
    }

    fn commands(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|(command, _)| command.clone()).collect()
    }

    fn write(&self, path: &str, text: &str) {
        self.dir.write(path, text);
    }

    fn read(&self, path: &str) -> String {
        self.dir.read(path)
    }
}

#[track_caller]
fn failed<T>(result: Result<T>, contains: &str) -> OrreryError {
    let error = result.err().expect("a failure");
    assert!(error.is(ErrorCode::AgentTransport), "{error:?}");
    assert!(error.message().contains(contains), "{}", error.message());
    assert_eq!(error.detail("hostId"), Some(&json!("remote")));
    error
}

#[test]
fn builds_ssh_arguments_that_tunnel_the_acp_stdio_transport() {
    let host = SshHost::new(
        spec(json!({
            "id": "box", "host": "build.example", "user": "ci", "port": 2222, "identityFile": "~/.ssh/ci",
            "sshArgs": ["-o", "ProxyJump=bastion"],
        })),
        SshHostOptions::default(),
    );
    let base = "-T -o BatchMode=yes -o ConnectTimeout=20 -o ProxyJump=bastion -p 2222 -i ~/.ssh/ci";
    assert_eq!(host.base_args().join(" "), format!("{base} ci@build.example"));
    assert_eq!(
        host.sftp_args().join(" "),
        format!("{base} -s ci@build.example -- sftp")
    );
    assert_eq!(
        host.remote_command("cd /w && exec claude-code-acp"),
        ["bash", "-lc", "'cd /w && exec claude-code-acp'"]
    );
    assert_eq!(host.join_path(&["/work", "a", "..", "b"]), "/work/b");
}

#[test]
fn reads_writes_stats_and_creates_directories_over_one_session() {
    local(async {
        let bed = Bed::new();
        let fs = bed.healthy().fs();
        let target = bed.p("deep/er/report.md");
        let text = "# report\nwith ünïcode ✓\n";
        fs.write_file(&target, text).await.unwrap();
        assert_eq!(bed.read("deep/er/report.md"), text);
        assert_eq!(fs.read_file(&target).await.unwrap(), text);
        fs.write_file(&target, "short").await.unwrap(); // truncates
        assert_eq!(fs.read_file(&target).await.unwrap(), "short");
        fs.write_file(&bed.p("empty"), "").await.unwrap();
        assert_eq!(fs.read_file(&bed.p("empty")).await.unwrap(), "");

        assert!(fs.exists(&target).await.unwrap());
        assert!(!fs.exists(&bed.p("nope")).await.unwrap());
        let paths = [target, bed.p("nope"), bed.p("deep")];
        assert_eq!(fs.exists_many(&paths).await.unwrap(), [true, false, true]);
        assert_eq!(fs.exists_many(&[]).await.unwrap(), [false; 0]);

        fs.mkdirp(&bed.p("a/b/c")).await.unwrap();
        fs.mkdirp(&bed.p("a/b/c")).await.unwrap(); // idempotent
        assert!(fs.exists(&bed.p("a/b/c")).await.unwrap());

        assert_eq!(bed.commands(), [""; 0]);
        assert_eq!(bed.sessions.get(), 1);
    });
}

#[test]
fn keeps_the_per_command_error_shape() {
    local(async {
        let bed = Bed::new();
        let fs = bed.healthy().fs();
        let missing = bed.p("missing");
        let error = failed(fs.read_file(&missing).await, "No such file");
        assert_eq!(error.message(), format!("ssh read failed for {missing}: No such file"));
        assert_eq!(error.detail("path"), Some(&json!(missing)));
        bed.write("file", "x");
        let error = failed(fs.mkdirp(&bed.p("file")).await, "ssh mkdir failed for");
        assert_eq!(error.detail("path"), Some(&json!(bed.p("file"))));
        failed(fs.write_file(&bed.p("file/child"), "x").await, "ssh write failed for");
    });
}

#[test]
fn a_missing_file_is_marked_only_on_the_servers_own_no_such_file_status() {
    local(async {
        let bed = Bed::new();
        let h = bed.healthy();
        let error = failed(h.fs().read_file(&bed.p("missing")).await, "");
        assert!(is_host_file_missing(&error));

        // Not when the transport failed, even though ssh's own spawn said ENOENT.
        let unreachable = SshHost::new(spec(json!({})), SshHostOptions::default());
        let error = failed(unreachable.fs().read_file(&bed.p("missing")).await, "ENOENT");
        assert!(!is_host_file_missing(&error));

        // Nor for another status, or by the per-command fallback that cannot tell.
        let directory = failed(h.fs().read_file(&bed.p("")).await, "");
        assert!(!is_host_file_missing(&directory));
        let refuse = Knobs {
            refuse: true,
            ..Knobs::default()
        };
        let via_exec = bed.host(refuse, SshHostOptions::default());
        *bed.answer.borrow_mut() = result(1, "", "cat: /w/a: No such file or directory");
        let fallback = failed(via_exec.fs().read_file("/w/a").await, "No such file");
        assert!(!is_host_file_missing(&fallback));
    });
}

#[test]
fn streams_files_larger_than_the_read_window_intact() {
    local(async {
        let bed = Bed::new();
        let fs = bed.healthy().fs();
        // Multi-byte characters straddle every 32 KiB chunk boundary somewhere in 3 MiB.
        let content = "αβγ-0123456789-✓\n".repeat(150_000);
        fs.write_file(&bed.p("big.txt"), &content).await.unwrap();
        assert!(bed.read("big.txt") == content);
        assert!(fs.read_file(&bed.p("big.txt")).await.unwrap() == content);
    });
}

#[test]
fn falls_back_to_per_command_ssh_when_sftp_is_unavailable_and_retries_later() {
    local(async {
        let bed = Bed::new();
        let refuse = Knobs {
            refuse: true,
            ..Knobs::default()
        };
        let fs = bed.host(refuse.clone(), SshHostOptions::default()).fs();
        *bed.answer.borrow_mut() = result(0, "via exec", "");
        assert_eq!(fs.read_file("/w/a").await.unwrap(), "via exec");
        fs.write_file("/w/b", "x").await.unwrap();
        *bed.answer.borrow_mut() = result(0, "1\n0\n", "");
        let paths = ["/w/a".to_owned(), "/w/c".to_owned()];
        assert_eq!(fs.exists_many(&paths).await.unwrap(), [true, false]);
        let calls = bed.calls.take();
        assert_eq!(calls[0], ("cat /w/a".to_owned(), None));
        assert_eq!(calls[1], ("mkdir -p /w && cat > /w/b".to_owned(), Some("x".to_owned())));
        // Inside the retry window no new session is attempted.
        assert_eq!(bed.sessions.get(), 1);

        let at_once = SshHostOptions {
            retry_ms: 0,
            ..SshHostOptions::default()
        };
        let eager = bed.host(refuse, at_once).fs();
        eager.mkdirp("/w").await.unwrap();
        eager.mkdirp("/w").await.unwrap();
        assert_eq!(bed.sessions.get(), 3);
    });
}

fn without_sftp() -> SshHostOptions {
    SshHostOptions {
        sftp: false,
        ..SshHostOptions::default()
    }
}

#[test]
fn can_be_switched_off() {
    local(async {
        let bed = Bed::new();
        let h = bed.host(Knobs::default(), without_sftp());
        *bed.answer.borrow_mut() = result(0, "text", "");
        assert_eq!(h.fs().read_file("/w/a").await.unwrap(), "text");
        assert_eq!(bed.commands(), ["cat /w/a"]);
        assert_eq!(bed.sessions.get(), 0);
    });
}

fn drop_after(n: usize) -> Knobs {
    Knobs {
        drop_after: Some(n),
        ..Knobs::default()
    }
}

/// `knobs` for the first session, and a healthy server after it.
fn at_first(knobs: Knobs) -> impl Fn(usize) -> Knobs {
    move |session| {
        if session == 1 { knobs.clone() } else { Knobs::default() }
    }
}

#[test]
fn re_establishes_a_dropped_session_once() {
    local(async {
        let bed = Bed::new();
        bed.write("f", "content");
        // Session 1 serves one request then dies; session 2 is healthy.
        let h = bed.host_of(at_first(drop_after(1)), SshHostOptions::default(), json!({}));
        assert!(h.fs().exists(&bed.p("f")).await.unwrap());
        assert_eq!(h.fs().read_file(&bed.p("f")).await.unwrap(), "content");
        assert_eq!(bed.sessions.get(), 2);
        assert_eq!(bed.commands(), [""; 0]);
    });
}

#[test]
fn fails_with_the_typed_error_when_the_re_established_session_drops_too() {
    local(async {
        let bed = Bed::new();
        bed.write("f", "content");
        let fs = bed.host(drop_after(0), SshHostOptions::default()).fs();
        let error = failed(fs.read_file(&bed.p("f")).await, "sftp session ended (exit 1)");
        assert!(error.message().starts_with("ssh read failed for "));
        assert_eq!(bed.sessions.get(), 2);
        failed(fs.write_file(&bed.p("g"), "x").await, "");
        failed(fs.mkdirp(&bed.p("d")).await, "");
        assert_eq!(fs.exists_many(&[bed.p("f"), bed.p("g")]).await.unwrap(), [false, false]);
        // A lost session is not "sftp unavailable": no silent switch to the per-command path.
        assert_eq!(bed.commands(), [""; 0]);
    });
}

#[test]
fn closes_an_idle_session_and_opens_a_new_one_on_demand() {
    local(async {
        let bed = Bed::new();
        let options = SshHostOptions {
            idle_ms: 10,
            ..SshHostOptions::default()
        };
        let h = bed.host(Knobs::default(), options);
        h.fs().mkdirp(&bed.p("x")).await.unwrap();
        sleep(Duration::from_millis(100)).await;
        h.fs().mkdirp(&bed.p("y")).await.unwrap();
        assert_eq!(bed.sessions.get(), 2);
    });
}

fn deadline(ms: u64) -> SshHostOptions {
    SshHostOptions {
        request_timeout_ms: Some(ms),
        ..SshHostOptions::default()
    }
}

fn hang_after(n: usize) -> Knobs {
    Knobs {
        hang_after: Some(n),
        ..Knobs::default()
    }
}

#[test]
fn settles_every_waiter_when_a_request_misses_its_deadline_retries_once_then_fails_typed() {
    local(async {
        let bed = Bed::new();
        bed.write("f", "content");
        // Session 1 answers the handshake and then nothing; session 2 is healthy.
        let healed = bed.host_of(at_first(hang_after(0)), deadline(200), json!({}));
        let started = Instant::now();
        assert_eq!(healed.fs().read_file(&bed.p("f")).await.unwrap(), "content");
        assert!(started.elapsed() < Duration::from_secs(5));

        let hung = bed.host(hang_after(0), deadline(200)).fs();
        failed(hung.read_file(&bed.p("f")).await, "timed out after 200 ms");
        // Nothing is left in flight: the idle timer can close the session again.
        let found = hung.exists_many(&[bed.p("f"), bed.p("g")]).await.unwrap();
        assert_eq!(found, [false, false]);
        assert_eq!(bed.sessions.get(), 2 + 4);
    });
}

#[test]
fn fails_the_session_on_an_undecodable_reply_instead_of_stranding_the_request() {
    local(async {
        let bed = Bed::new();
        bed.write("f", "content");
        let malformed = Knobs {
            malformed_after: Some(0),
            ..Knobs::default()
        };
        let h = bed.host_of(at_first(malformed.clone()), deadline(30_000), json!({}));
        let started = Instant::now();
        assert!(h.fs().exists(&bed.p("f")).await.unwrap());
        // Settled by the session failure, not the deadline.
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(bed.sessions.get(), 2);

        let bad = bed.host(malformed, deadline(30_000));
        failed(bad.fs().mkdirp(&bed.p("d")).await, "malformed sftp packet");
    });
}

#[test]
fn bounds_reads_by_a_byte_budget_instead_of_trusting_the_stat_size() {
    local(async {
        let bed = Bed::new();
        bed.write("big", &"x".repeat(4_000));
        let capped = || SshHostOptions {
            max_read_bytes: Some(1_000),
            ..SshHostOptions::default()
        };
        let sized = |size: u64| Knobs {
            stat_size: Some(size),
            ..Knobs::default()
        };
        let read = async |h: SshHost, path: &str| h.fs().read_file(&bed.p(path)).await;
        let over = bed.host(Knobs::default(), capped());
        failed(read(over, "big").await, "4000 bytes, over the 1000-byte read limit");
        // A size of 2^50 is refused before a single read, and nothing is allocated for it.
        let huge = bed.host(sized(1 << 50), SshHostOptions::default());
        failed(read(huge, "big").await, "read limit");
        // A stat that under-reports still cannot get past the budget: received bytes count too.
        let lying = bed.host(sized(0), capped());
        failed(read(lying, "big").await, "over the 1000-byte read limit");
        // An under-reported size is otherwise only a hint: the file grows past it and is read whole.
        let stale = bed.host(sized(10), SshHostOptions::default());
        let content = "y".repeat(200_000);
        bed.write("grown", &content);
        assert!(read(stale, "grown").await.unwrap() == content);
    });
}

#[test]
fn stops_writing_on_the_first_failed_chunk_and_closes_only_after_every_write_has_settled() {
    local(async {
        let bed = Bed::new();
        let chunks = 200;
        let knobs = Knobs {
            write_fail_at: Some(10 * 32 * 1024),
            ..Knobs::default()
        };
        let log = knobs.log.clone();
        let h = bed.host(knobs, SshHostOptions::default());
        let content = "z".repeat(chunks * 32 * 1024);
        failed(h.fs().write_file(&bed.p("out"), &content).await, "ssh write failed for");
        // The failed write closes the handle without awaiting it, so the server may log the close
        // after the call has failed: wait for it before reading the order.
        until(|| log.borrow().iter().any(|line| line == "close")).await;
        let lines = log.take();
        let writes = lines.iter().filter(|line| line.starts_with("write ")).count();
        assert!(writes < chunks / 2, "{writes} writes"); // no new chunks after the failure
        assert!(!lines.contains(&"write-after-close".to_owned()));
        assert_eq!(lines.last().unwrap(), "close"); // the close came after the last write
        assert_eq!(bed.sessions.get(), 1); // a disk-full status is final, not retried
    });
}

#[test]
fn opening_a_session_fails_typed_without_falling_back() {
    let cases = [
        (
            Knobs {
                exit_early: Some("Permission denied (publickey)."),
                ..Knobs::default()
            },
            "Permission denied",
        ),
        (
            Knobs {
                version: Some(2),
                ..Knobs::default()
            },
            "version 2; 3 is required",
        ),
        (
            Knobs {
                short_version: true,
                ..Knobs::default()
            },
            "malformed sftp packet",
        ),
        (
            Knobs {
                silent_init: true,
                ..Knobs::default()
            },
            "handshake timed out after 300 ms",
        ),
    ];
    for (knobs, reason) in cases {
        local(async {
            let bed = Bed::new();
            bed.write("f", "content");
            let h = bed.host_of(
                move |_| knobs.clone(),
                deadline(200),
                json!({ "connectTimeoutMs": 100 }),
            );
            let started = Instant::now();
            let error = failed(h.fs().read_file(&bed.p("f")).await, reason);
            assert_eq!(error.detail("path"), Some(&json!(bed.p("f"))));
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(!h.fs().exists(&bed.p("f")).await.unwrap());
            assert_eq!(bed.commands(), [""; 0]);
        });
    }
}

#[test]
fn fails_typed_when_ssh_itself_cannot_be_started() {
    local(async {
        let h = SshHost::new(spec(json!({})), SshHostOptions::default());
        let error = failed(h.fs().read_file("/w/a").await, "");
        assert_eq!(
            error.message(),
            "ssh read failed for /w/a: cannot start ssh for host 'remote': spawn orrery-no-such-ssh-binary ENOENT"
        );
    });
}

#[test]
fn cancels_calls_in_flight_on_an_explicit_close_instead_of_reconnecting_them() {
    local(async {
        let bed = Bed::new();
        bed.write("f", "content");
        let h = bed.host(hang_after(0), deadline(30_000));
        let (fs, path) = (h.fs(), bed.p("f"));
        let pending = orrery_base::spawn(async move { fs.read_file(&path).await });
        until(|| bed.sessions.get() == 1).await;
        sleep(Duration::from_millis(50)).await; // let the handshake finish and the reads go out
        let started = Instant::now();
        h.close();
        failed(pending.await.unwrap(), "sftp session closed");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(bed.sessions.get(), 1);
    });
}

// ssh-failures.test.ts: the per-command path.

#[test]
fn maps_an_ssh_spawn_failure_to_a_transport_error_with_host_context() {
    local(async {
        let h = SshHost::new(spec(json!({})), without_sftp());
        let agent = AgentSpec {
            command: "unused".to_owned(),
            ..AgentSpec::new("agent".to_owned(), Default::default())
        };
        let options = SpawnAgentOptions {
            cwd: "/work".to_owned(),
            ..SpawnAgentOptions::default()
        };
        failed(
            h.spawn_agent(&agent, options).await,
            "cannot start ssh for host 'remote'",
        );
    });
}

#[test]
fn reports_each_transport_failure_of_the_per_command_path() {
    local(async {
        let bed = Bed::new();
        let fs = bed.host(Knobs::default(), without_sftp()).fs();
        *bed.answer.borrow_mut() = result(255, "", "connection lost");
        let path = "/work/a'b";
        for error in [
            failed(
                fs.read_file(path).await,
                "ssh read failed for /work/a'b: connection lost",
            ),
            failed(fs.write_file(path, "payload").await, "ssh write failed for /work/a'b: "),
            failed(fs.mkdirp(path).await, "ssh mkdir failed for /work/a'b: "),
        ] {
            assert_eq!(error.detail("path"), Some(&json!(path)));
        }
        assert_eq!(bed.calls.borrow().len(), 3);
        assert!(bed.commands().iter().all(|command| command.contains(r"'\''")));
    });
}

#[test]
fn passes_file_contents_only_on_stdin_and_preserves_quoted_paths() {
    local(async {
        let bed = Bed::new();
        let fs = bed.host(Knobs::default(), without_sftp()).fs();
        *bed.answer.borrow_mut() = result(0, "text", "");
        let content = "$(dangerous) ' quoted\n";
        fs.write_file("/work/a b/report", content).await.unwrap();
        let command = "mkdir -p '/work/a b' && cat > '/work/a b/report'".to_owned();
        assert_eq!(bed.calls.take(), [(command, Some(content.to_owned()))]);
        assert_eq!(fs.read_file("/work/a b/report").await.unwrap(), "text");
        fs.mkdirp("/work/a b").await.unwrap();
    });
}

#[test]
fn does_not_credit_malformed_or_truncated_existence_responses() {
    local(async {
        let bed = Bed::new();
        let fs = bed.host(Knobs::default(), without_sftp()).fs();
        let paths = ["/a".to_owned(), "/b".to_owned()];
        *bed.answer.borrow_mut() = result(0, "1\n", "");
        assert_eq!(fs.exists_many(&paths).await.unwrap(), [false, false]);
        *bed.answer.borrow_mut() = result(0, "1\n0\n", "");
        assert_eq!(fs.exists_many(&paths).await.unwrap(), [true, false]);
        *bed.answer.borrow_mut() = result(255, "", "unreachable");
        assert!(!fs.exists("/a").await.unwrap());
        bed.calls.take();
        assert_eq!(fs.exists_many(&[]).await.unwrap(), [false; 0]);
        assert_eq!(bed.commands(), [""; 0]);
    });
}

#[test]
fn reads_what_the_preamble_reported() {
    let delivery = |id: &str| SecretDelivery {
        id: id.to_owned(),
        source: SecretSource::Env(SecretSourceEnv { name: "X".to_owned() }),
        env: Vec::new(),
    };
    let both = [delivery("a"), delivery("b")];
    let value = |i: usize, text: &str| format!("{VALUE_MARKER} {i} {}", buffer::to_base64(text.as_bytes()));
    let good = format!("banner 0\n{}\r\n\n{}\n", value(0, "one"), value(1, "zwei ü"));
    let report = Report::parse(&good, &both);
    let values: Vec<(&str, &str)> = report.values.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(values, [("a", "one"), ("b", "zwei ü")]);
    assert!(!report.malformed && !report.failed && report.missing.is_none());

    for bad in [
        format!("{VALUE_MARKER} 0"),
        format!("{VALUE_MARKER} 0 b25l extra"),
        format!("{VALUE_MARKER} 0 b25"),       // no padding, so not canonical
        format!("{VALUE_MARKER} 0 b25m="),     // padding where none belongs
        format!("{VALUE_MARKER} 0 //79"),      // not UTF-8
        format!("{VALUE_MARKER} 0 b2\u{e9}l"), // not base64
        format!("{}\n{}", value(0, "one"), value(0, "two")),
    ] {
        assert!(Report::parse(&bad, &both).malformed, "{bad}");
    }
    let missing = Report::parse(&format!("{MISSING_MARKER} 1\n"), &both);
    assert_eq!(missing.missing.unwrap().id, "b");
    assert!(Report::parse(&format!("{MISSING_MARKER} 2\n"), &both).missing.is_none());
    assert!(Report::parse(&format!("x\n{FAILED_MARKER}\n"), &both).failed);
}

/// ssh-owned-fs-1032.test.ts. The remote paths of these tests are POSIX paths, links included.
#[cfg(unix)]
mod owned {
    use std::os::unix::fs::symlink;

    use super::*;
    use pretty_assertions::assert_eq;

    fn is_not_dispatched(error: &OrreryError) -> bool {
        error.downcast_ref::<OwnedFsNotDispatched>().is_some()
    }

    fn is_without_effect(error: &OrreryError) -> bool {
        error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some()
    }

    fn link(bed: &Bed, target: &str, at: &str) {
        symlink(bed.p(target), bed.p(at)).unwrap();
    }

    async fn resolve(bed: &Bed, h: &SshHost, path: &str) -> Option<RemoteOwnedTarget> {
        let fs = h.fs();
        let owned = fs.remote_owned().unwrap();
        owned.resolve(&bed.p(path), &[bed.p("ws")]).await.unwrap()
    }

    fn inside(bed: &Bed, path: &str) -> Option<RemoteOwnedTarget> {
        target(OwnedFsTarget::Inside {
            io: bed.p(path),
            as_written: bed.p(path),
        })
    }

    fn target(target: OwnedFsTarget) -> Option<RemoteOwnedTarget> {
        Some(RemoteOwnedTarget { target, bound: None })
    }

    async fn write(bed: &Bed, h: &SshHost, path: &str, text: &str) -> Result<()> {
        h.fs().remote_owned().unwrap().write(&bed.p(path), text).await
    }

    async fn read(bed: &Bed, h: &SshHost, path: &str) -> Result<String> {
        h.fs().remote_owned().unwrap().read(&bed.p(path)).await
    }

    #[test]
    fn resolves_a_file_inside_the_roots_and_a_path_still_to_be_created() {
        local(async {
            let bed = Bed::new();
            bed.write("ws/src/a.ts", "a");
            let h = bed.healthy();
            assert_eq!(resolve(&bed, &h, "ws/src/a.ts").await, inside(&bed, "ws/src/a.ts"));
            assert_eq!(resolve(&bed, &h, "ws/x/y/new.ts").await, inside(&bed, "ws/x/y/new.ts"));
        });
    }

    #[test]
    fn refuses_a_link_inside_the_roots_that_leads_outside_them_existing_target_or_dangling() {
        local(async {
            let bed = Bed::new();
            bed.write("ws/keep", "");
            bed.write("outside/victim", "safe");
            link(&bed, "outside/victim", "ws/link");
            link(&bed, "outside/created", "ws/dangling");
            link(&bed, "outside", "ws/out");
            let h = bed.healthy();
            for path in ["ws/link", "ws/dangling", "ws/out/new"] {
                assert_eq!(resolve(&bed, &h, path).await, target(OwnedFsTarget::Outside), "{path}");
            }
        });
    }

    #[test]
    fn follows_a_link_that_stays_inside_the_roots_to_the_file_it_reaches() {
        local(async {
            let bed = Bed::new();
            bed.write("ws/real/f", "x");
            link(&bed, "ws/real", "ws/alias");
            assert_eq!(
                resolve(&bed, &bed.healthy(), "ws/alias/f").await,
                inside(&bed, "ws/real/f")
            );
        });
    }

    #[test]
    fn refuses_a_link_loop_as_unresolvable() {
        local(async {
            let bed = Bed::new();
            bed.write("ws/keep", "");
            link(&bed, "ws/b", "ws/a");
            link(&bed, "ws/a", "ws/b");
            let looped = resolve(&bed, &bed.healthy(), "ws/a").await;
            assert_eq!(looped, target(OwnedFsTarget::Unresolvable));
        });
    }

    #[test]
    fn uses_the_path_as_written_on_a_host_with_no_sftp_subsystem() {
        local(async {
            let bed = Bed::new();
            let refuse = Knobs {
                refuse: true,
                ..Knobs::default()
            };
            let h = bed.host(refuse, SshHostOptions::default());
            assert_eq!(resolve(&bed, &h, "ws/a").await, None);
        });
    }

    #[test]
    fn answers_when_the_helper_there_cannot_run_over_sftp_or_says_something_else_first() {
        local(async {
            let bed = Bed::new();
            bed.write("ws/a", "a");
            let saying = |hello: &str| {
                let script = format!("echo '{hello}'; cat >/dev/null");
                let options = SshHostOptions {
                    open_owned_helper: Some(Rc::new(move || {
                        ChildProcess::spawn("sh", &["-c", &script], &SpawnOptions::default())
                    })),
                    ..SshHostOptions::default()
                };
                bed.host(Knobs::default(), options)
            };
            let unusable = saying(r#"{"hello": 1, "usable": false}"#);
            assert_eq!(resolve(&bed, &unusable, "ws/a").await, inside(&bed, "ws/a"));
            let fs = saying(r#"{"hello": 2}"#).fs();
            let owned = fs.remote_owned().unwrap();
            let error = owned.resolve(&bed.p("ws/a"), &[bed.p("ws")]).await.unwrap_err();
            assert!(error.is(ErrorCode::AgentTransport), "{error}");
        });
    }

    #[test]
    fn reads_an_ordinary_file_and_marks_a_missing_one_as_missing() {
        local(async {
            let bed = Bed::new();
            bed.write("a", "hello");
            let h = bed.healthy();
            assert_eq!(read(&bed, &h, "a").await.unwrap(), "hello");
            let error = read(&bed, &h, "gone").await.unwrap_err();
            assert!(is_host_file_missing(&error));
        });
    }

    #[test]
    fn never_opens_what_is_not_an_ordinary_file_a_directory_a_link_a_fifo() {
        local(async {
            let bed = Bed::new();
            bed.write("d/keep", "");
            bed.write("target", "x");
            link(&bed, "target", "link");
            let made = std::process::Command::new("mkfifo").arg(bed.p("fifo")).status();
            assert!(made.unwrap().success());
            let h = bed.healthy();
            for path in ["d", "link", "fifo"] {
                assert!(is_not_dispatched(&read(&bed, &h, path).await.unwrap_err()), "{path}");
                assert!(
                    is_not_dispatched(&write(&bed, &h, path, "x").await.unwrap_err()),
                    "{path}"
                );
            }
            assert_eq!(bed.read("target"), "x");
        });
    }

    #[test]
    fn rewrites_an_existing_file_whole_shorter_content_included() {
        local(async {
            let bed = Bed::new();
            bed.write("a", "a much longer original");
            write(&bed, &bed.healthy(), "a", "short").await.unwrap();
            assert_eq!(bed.read("a"), "short");
        });
    }

    #[test]
    fn creates_a_new_file_and_the_directories_it_needs() {
        local(async {
            let bed = Bed::new();
            bed.write("ws/keep", "");
            write(&bed, &bed.healthy(), "ws/x/y/new.ts", "new").await.unwrap();
            assert_eq!(bed.read("ws/x/y/new.ts"), "new");
        });
    }

    #[test]
    fn makes_nothing_when_the_nearest_existing_directory_became_something_else() {
        local(async {
            let bed = Bed::new();
            bed.write("file", "x");
            let error = write(&bed, &bed.healthy(), "file/x/new", "new").await.unwrap_err();
            assert!(is_not_dispatched(&error));
            assert!(!bed.dir.join("x").exists());
        });
    }

    /// Neither "nothing changed" class: the effect is unknown.
    async fn effect_unknown(bed: &Bed, knobs: Knobs, path: &str) {
        let h = bed.host(knobs, SshHostOptions::default());
        let error = write(bed, &h, path, "new").await.unwrap_err();
        assert!(!is_not_dispatched(&error) && !is_without_effect(&error), "{error:?}");
        assert_eq!(bed.sessions.get(), 1);
    }

    #[test]
    fn does_not_run_a_write_again_on_a_new_session_when_the_one_it_was_on_dropped() {
        local(async {
            let bed = Bed::new();
            bed.write("a", "original");
            // lstat, open, fstat answered; the session drops on the first WRITE.
            effect_unknown(&bed, drop_after(3), "a").await;
        });
    }

    fn withhold_reply_to(kind: u8) -> Knobs {
        Knobs {
            withhold_reply_to: Some(kind),
            ..Knobs::default()
        }
    }

    #[test]
    fn reports_an_unknown_effect_when_the_reply_to_a_directory_it_made_is_lost() {
        local(async {
            let bed = Bed::new();
            // The server makes the directory, then the session drops before its reply.
            effect_unknown(&bed, withhold_reply_to(14), "made/new").await;
            assert!(bed.dir.join("made").exists());
        });
    }

    #[test]
    fn reports_an_unknown_effect_when_the_reply_to_its_exclusive_create_is_lost() {
        local(async {
            let bed = Bed::new();
            // The server creates the file, then the session drops before its reply.
            effect_unknown(&bed, withhold_reply_to(3), "created").await;
            assert!(bed.dir.join("created").exists());
        });
    }
}
