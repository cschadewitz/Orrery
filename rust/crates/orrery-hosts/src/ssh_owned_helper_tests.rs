//! The helper as it runs on a host that has `python3`, and hosts where it cannot run. Its part of
//! packages/agents/test/owned-fs-703.test.ts, without the session round it.

use std::cell::Cell;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::time::Duration;

use orrery_base::SpawnOptions;
use orrery_contracts::agents::is_host_file_missing;
use orrery_testkit::{TempWorkspace, local, until};
use pretty_assertions::assert_eq;

use super::*;

struct Bed {
    dir: TempWorkspace,
    helper: OwnedHelper,
    started: Rc<Cell<usize>>,
}

fn options(start: impl Fn() -> std::result::Result<ChildProcess, SpawnError> + 'static) -> OwnedHelperOptions {
    OwnedHelperOptions {
        start: Rc::new(start),
        request_timeout_ms: 10_000,
        idle_ms: 10_000,
        retry_ms: 60_000,
    }
}

impl Bed {
    /// A host where `program` stands for the helper: `python3` itself, or a shell script.
    fn new(program: &'static str, args: &'static [&'static str], change: impl FnOnce(&mut OwnedHelperOptions)) -> Self {
        let started = Rc::new(Cell::new(0));
        let mut options = options({
            let started = started.clone();
            move || {
                started.set(started.get() + 1);
                ChildProcess::spawn(program, args, &SpawnOptions::default())
            }
        });
        change(&mut options);
        Bed {
            dir: TempWorkspace::new(),
            helper: OwnedHelper::new(options),
            started,
        }
    }

    fn python() -> Self {
        Bed::new("python3", &["-I", "-u", "-c", OWNED_FS_HELPER_BOOTSTRAP], |_| {})
    }

    fn p(&self, path: &str) -> String {
        self.dir.join(path).to_str().unwrap().to_owned()
    }

    async fn resolve(&self, path: &str) -> (OwnedFsTarget, Option<OwnedFsBinding>) {
        let roots = [self.p("ws")];
        helper_resolve(&self.helper, &self.p(path), &roots).await.unwrap()
    }

    async fn bind(&self, path: &str) -> OwnedFsBinding {
        self.resolve(path).await.1.unwrap()
    }

    async fn read(&self, binding: &OwnedFsBinding) -> Result<String> {
        helper_read(&self.helper, binding, BoundReadOptions::default()).await
    }

    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        helper_write(&self.helper, binding, content).await
    }
}

fn not_dispatched(error: &OrreryError) -> bool {
    error.downcast_ref::<OwnedFsNotDispatched>().is_some()
}

fn without_effect(error: &OrreryError) -> bool {
    error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some()
}

fn identity(path: &Path) -> String {
    let stat = std::fs::metadata(path).unwrap();
    format!("{}:{}", stat.dev(), stat.ino())
}

#[test]
fn resolves_and_binds_on_the_host() {
    local(async {
        let bed = Bed::python();
        bed.dir.write("ws/src/a.ts", "a");
        bed.dir.write("outside/victim", "safe");
        symlink(bed.p("outside/victim"), bed.p("ws/link")).unwrap();
        symlink(bed.p("ws/loop"), bed.p("ws/loop")).unwrap();
        let (target, binding) = bed.resolve("ws/src/a.ts").await;
        let io = bed.p("ws/src/a.ts");
        let inside = |io: &str| OwnedFsTarget::Inside {
            io: io.to_owned(),
            as_written: io.to_owned(),
        };
        assert_eq!(target, inside(&io));
        let expected = OwnedFsBinding {
            io: io.clone(),
            exists: true,
            anchor: io.clone(),
            identity: identity(Path::new(&io)),
        };
        assert_eq!(binding, Some(expected));
        let (target, binding) = bed.resolve("ws/x/new.ts").await;
        assert_eq!(target, inside(&bed.p("ws/x/new.ts")));
        let binding = binding.unwrap();
        assert!(!binding.exists);
        assert_eq!(binding.anchor, bed.p("ws"));
        assert_eq!(bed.resolve("ws/link").await, (OwnedFsTarget::Outside, None));
        assert_eq!(bed.resolve("ws/loop").await, (OwnedFsTarget::Unresolvable, None));
        // One session for all of it.
        assert_eq!(bed.started.get(), 1);
    });
}

#[test]
fn reads_and_writes_the_file_it_bound() {
    local(async {
        let bed = Bed::python();
        bed.dir.write("ws/a", "ünïcode ✓");
        let a = bed.bind("ws/a").await;
        assert_eq!(bed.read(&a).await.unwrap(), "ünïcode ✓");
        assert!(helper_still_bound(&bed.helper, &bed.p("ws/a"), &a).await.unwrap());
        bed.write(&a, "short ✓").await.unwrap();
        assert_eq!(bed.dir.read("ws/a"), "short ✓");
        let new = bed.bind("ws/deep/er/new").await;
        bed.write(&new, "new").await.unwrap();
        assert_eq!(bed.dir.read("ws/deep/er/new"), "new");

        let limited = |max: i64| BoundReadOptions {
            max_bytes: Some(max),
            single_link: true,
        };
        let error = helper_read(&bed.helper, &a, limited(3)).await.unwrap_err();
        assert!(error.downcast_ref::<OwnedFsTooLarge>().is_some());
        assert_eq!(helper_read(&bed.helper, &a, limited(9)).await.unwrap(), "short ✓");
        std::fs::hard_link(bed.p("ws/a"), bed.p("ws/second")).unwrap();
        let error = helper_read(&bed.helper, &a, limited(9)).await.unwrap_err();
        assert!(not_dispatched(&error), "{error:?}");
    });
}

#[test]
fn writes_only_the_very_file_authorized_one_put_in_its_place_is_left_alone() {
    local(async {
        let bed = Bed::python();
        bed.dir.write("ws/a", "mine");
        bed.dir.write("ws/swapped", "other");
        let a = bed.bind("ws/a").await;
        let gone = bed.bind("ws/gone").await;
        std::fs::rename(bed.p("ws/a"), bed.p("ws/moved")).unwrap();
        std::fs::rename(bed.p("ws/swapped"), bed.p("ws/a")).unwrap();
        assert!(!helper_still_bound(&bed.helper, &bed.p("ws/a"), &a).await.unwrap());
        assert!(not_dispatched(&bed.write(&a, "new").await.unwrap_err()));
        assert!(not_dispatched(&bed.read(&a).await.unwrap_err()));
        assert_eq!(bed.dir.read("ws/a"), "other");
        assert_eq!(bed.dir.read("ws/moved"), "mine");
        // A new file is made only where none has appeared meanwhile.
        bed.dir.write("ws/gone", "appeared");
        assert!(bed.write(&gone, "new").await.is_err());
        assert_eq!(bed.dir.read("ws/gone"), "appeared");
    });
}

#[test]
fn a_file_that_is_not_there_is_marked_missing() {
    local(async {
        let bed = Bed::python();
        bed.dir.write("ws/keep", "");
        let none = bed.bind("ws/none").await;
        let error = bed.read(&none).await.unwrap_err();
        assert!(is_host_file_missing(&error));
        assert_eq!(error.message(), format!("no such file: {}", bed.p("ws/none")));
    });
}

async fn refused(bed: &Bed) -> OwnedHelperError {
    bed.helper.request("resolve", json!({})).await.unwrap_err()
}

#[test]
fn a_host_that_cannot_run_the_helper_is_remembered_as_having_none() {
    // No python3, or one without what the helper needs.
    let cases: [(&[&str], &str); 2] = [
        (
            &["-c", "echo 'sh: python3: not found' >&2; exit 127"],
            "python3 is not available on this host: sh: python3: not found",
        ),
        (
            &["-c", r#"echo '{"hello":1,"usable":false}'; cat >/dev/null"#],
            "the helper cannot bind I/O on this host (no dir_fd or O_NOFOLLOW)",
        ),
    ];
    for (args, message) in cases {
        local(async {
            let bed = Bed::new("sh", args, |_| {});
            assert_eq!(refused(&bed).await, OwnedHelperError::Unavailable(message.to_owned()));
            assert!(bed.helper.unavailable());
            assert!(matches!(refused(&bed).await, OwnedHelperError::Unavailable(_)));
            assert_eq!(bed.started.get(), 1);
        });
    }
}

#[test]
fn any_other_failure_to_start_fails_the_call_and_is_not_remembered() {
    let cases: [(&[&str], &str); 6] = [
        (
            &["-c", "echo 'Permission denied' >&2; exit 255"],
            "the helper session ended (exit 255): Permission denied",
        ),
        (
            &["-c", "echo hello; cat >/dev/null"],
            "the helper sent a line that is not JSON",
        ),
        (&["-c", "echo '{}'; cat >/dev/null"], "the helper did not say hello"),
        // A hello after a line that was not one is not taken.
        (
            &[
                "-c",
                r#"printf '{"id":1}\n{"hello":1,"usable":true}\n'; cat >/dev/null"#,
            ],
            "the helper did not say hello",
        ),
        (
            &["-c", "echo null; cat >/dev/null"],
            "the helper sent a line that is not a message",
        ),
        (&["-c", "exec cat >/dev/null"], "the helper did not start within 200 ms"),
    ];
    for (args, message) in cases {
        local(async {
            let bed = Bed::new("sh", args, |options| options.request_timeout_ms = 200);
            for started in 1..=2 {
                assert_eq!(refused(&bed).await, OwnedHelperError::connection(message));
                assert_eq!(bed.started.get(), started);
            }
            assert!(!bed.helper.unavailable());
        });
    }
}

#[test]
fn a_start_that_fails_settles_every_call_that_waits_for_it() {
    // #2530
    let cases: [(&[&str], bool); 2] = [
        (&["-c", "echo '{\"id\":1}'; cat >/dev/null"], false),
        (&["-c", r#"echo '{"hello":1,"usable":false}'; cat >/dev/null"#], true),
    ];
    for (args, unavailable) in cases {
        local(async {
            let bed = Bed::new("sh", args, |_| {});
            let (a, b) = futures_util::future::join(refused(&bed), refused(&bed)).await;
            assert_eq!(a, b);
            assert_eq!(matches!(a, OwnedHelperError::Unavailable(_)), unavailable);
            assert_eq!(bed.started.get(), 1);
        });
    }
}

const NOWHERE: fn() -> OwnedFsBinding = || OwnedFsBinding {
    io: "/x".to_owned(),
    exists: true,
    anchor: "/x".to_owned(),
    identity: "1:1".to_owned(),
};

#[test]
fn a_write_that_was_never_sent_changed_nothing_and_one_whose_answer_was_lost_may_have() {
    local(async {
        let unsent = Bed::new("orrery-no-such-ssh-binary", &[], |_| {});
        let error = unsent.write(&NOWHERE(), "x").await.unwrap_err();
        assert!(without_effect(&error));
        assert_eq!(
            error.message(),
            "cannot start ssh: spawn orrery-no-such-ssh-binary ENOENT"
        );

        // Says hello, then nothing more: the write's deadline passes.
        let silent = &["-c", r#"echo '{"hello":1,"usable":true}'; exec cat >/dev/null"#];
        let lost = Bed::new("sh", silent, |options| options.request_timeout_ms = 200);
        let error = lost.write(&NOWHERE(), "x").await.unwrap_err();
        assert!(!without_effect(&error) && !not_dispatched(&error));
        assert_eq!(error.message(), "the helper did not answer write within 200 ms");
        assert_eq!(lost.started.get(), 1);
    });
}

#[test]
fn an_answer_to_nothing_ends_the_session_for_every_waiter() {
    local(async {
        let script = &[
            "-c",
            r#"echo '{"hello":1,"usable":true}'; sleep 0.1; echo '{"id":99}'; exec cat >/dev/null"#,
        ];
        let bed = Bed::new("sh", script, |_| {});
        let (a, b) = futures_util::future::join(refused(&bed), refused(&bed)).await;
        let expected = OwnedHelperError::Connection {
            message: "the helper answered unknown request 99".to_owned(),
            sent: true,
        };
        assert_eq!(a, expected);
        assert_eq!(b, expected);
        assert_eq!(bed.started.get(), 1);
    });
}

#[test]
fn an_idle_session_is_closed_and_the_next_request_starts_another() {
    local(async {
        let args = &["-I", "-u", "-c", OWNED_FS_HELPER_BOOTSTRAP];
        let bed = Bed::new("python3", args, |options| options.idle_ms = 10);
        bed.dir.write("ws/a", "a");
        bed.resolve("ws/a").await;
        until(|| bed.helper.0.session.borrow().is_none()).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        bed.resolve("ws/a").await;
        assert_eq!(bed.started.get(), 2);
        bed.helper.close();
    });
}
