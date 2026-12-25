//! Confirming an existing marker: the file is opened and synced where it is, and nothing else. On
//! Windows a sync needs a writable handle, which must still create, cut and write nothing.

use std::sync::{Arc, Mutex};

use orrery_base::{ErrorCode, Json, Result, node_path};
use orrery_store::JsonlLogDir;
use orrery_sys::NodeError;
use orrery_sys::fs::faults;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, assert_code, names_in, snapshot, write};

const MARKER: &str = "{\"seq\":0,\"correlation\":\"marker\"}\n";

struct Fixture {
    dir: TempDir,
    file: String,
    log: JsonlLogDir,
}

fn fixture(contents: &str) -> Fixture {
    let dir = TempDir::new();
    let file = dir.join("run.jsonl");
    write(&file, contents);
    let log = JsonlLogDir::logged(dir.path(), None);
    Fixture { dir, file, log }
}

async fn synchronize(log: &JsonlLogDir) -> Result<()> {
    let mut matches = |raw: Json| Ok(raw["correlation"] == "marker");
    log.synchronize_existing("run", &mut matches).await
}

type Calls = Arc<Mutex<Vec<(&'static str, String)>>>;

/// The file calls on `file` and on the directories above it, in order; the first `failing` one gives
/// its error.
fn watch(file: &str, failing: Option<(&'static str, &'static str)>) -> (Calls, faults::Guard) {
    let calls = Calls::default();
    let (kept, file, failing) = (calls.clone(), file.to_owned(), Mutex::new(failing));
    let guard = faults::on(move |call| {
        if !file.starts_with(call.path) {
            return None;
        }
        kept.lock().unwrap().push((call.syscall, call.path.to_owned()));
        let mut failing = failing.lock().unwrap();
        let (syscall, code) = failing.filter(|(syscall, _)| *syscall == call.syscall && call.path == file)?;
        *failing = None;
        Some(NodeError::of(code, syscall))
    });
    (calls, guard)
}

/// How often `syscall` was made on `path`.
fn made(calls: &Calls, syscall: &str, path: &str) -> usize {
    let calls = calls.lock().unwrap();
    calls.iter().filter(|call| call.0 == syscall && call.1 == path).count()
}

/// `file` was opened `times`, no handle to it is left, and nothing was written through one.
#[track_caller]
fn only_read(calls: &Calls, file: &str, times: usize) {
    assert_eq!(made(calls, "open", file), times);
    #[cfg(target_os = "linux")]
    for handle in std::fs::read_dir("/proc/self/fd").unwrap() {
        // One of another test may be closed by now.
        let target = std::fs::read_link(handle.unwrap().path());
        assert_ne!(target.ok().as_deref(), Some(std::path::Path::new(file)));
    }
    for change in ["write", "ftruncate", "fchmod", "chmod", "rename", "unlink", "utime"] {
        assert_eq!(made(calls, change, file), 0, "{change}");
    }
}

#[tokio::test(flavor = "local")]
async fn syncs_an_existing_marker_without_changing_it_or_leaving_a_handle_or_a_lock() {
    let f = fixture(MARKER);
    let before = snapshot(&f.file);
    let (calls, _guard) = watch(&f.file, None);
    synchronize(&f.log).await.unwrap();
    assert_eq!(snapshot(&f.file), before);
    only_read(&calls, &f.file, 1);
    assert_eq!(made(&calls, "fsync", &f.file), 1);
    assert_eq!(names_in(f.dir.path()), ["run.jsonl"]);
    // The directories are synced after it, each one up to the root; Windows has no such sync.
    let synced = |path: &str| {
        let calls = calls.lock().unwrap();
        calls.iter().position(|call| call.0 == "fsync" && call.1 == path)
    };
    let mut path = f.file.as_str();
    while node_path::dirname(path) != path {
        let above = node_path::dirname(path);
        if cfg!(windows) {
            assert_eq!(synced(above), None);
        } else {
            assert!(synced(above).is_some(), "{above}");
        }
        path = above;
    }
    if cfg!(unix) {
        assert_eq!(made(&calls, "fsync", f.dir.path()), 1);
        assert!(synced(&f.file) < synced(f.dir.path()));
    }
}

#[tokio::test(flavor = "local")]
async fn does_not_create_a_missing_journal_or_initialize_a_missing_directory() {
    let f = fixture(MARKER);
    std::fs::remove_file(&f.file).unwrap();
    assert_eq!(synchronize(&f.log).await.unwrap_err().errno(), Some("ENOENT"));
    assert!(names_in(f.dir.path()).is_empty());
    let missing = f.dir.join("missing");
    let log = JsonlLogDir::logged(&missing, None);
    assert_eq!(synchronize(&log).await.unwrap_err().errno(), Some("ENOENT"));
    assert!(!std::path::Path::new(&missing).exists());
}

#[tokio::test(flavor = "local")]
async fn refuses_a_journal_that_does_not_hold_the_marker_once_without_syncing_or_repairing_it() {
    for (what, contents) in [
        ("empty", String::new()),
        (
            "missing correlation",
            "{\"seq\":0,\"correlation\":\"other\"}\n".to_owned(),
        ),
        ("incomplete final line", MARKER.trim_end().to_owned()),
        ("torn tail", format!("{MARKER}{{\"seq\":")),
        ("invalid complete record", format!("{MARKER}not-json\n")),
        ("sequence gap", MARKER.replace(":0", ":1")),
        (
            "duplicate correlation",
            format!("{MARKER}{}", MARKER.replace(":0", ":1")),
        ),
    ] {
        let f = fixture(&contents);
        let before = snapshot(&f.file);
        let (calls, _guard) = watch(&f.file, None);
        assert_code(synchronize(&f.log).await, ErrorCode::RunState);
        assert_eq!(snapshot(&f.file), before, "{what}");
        only_read(&calls, &f.file, 1);
        assert_eq!(made(&calls, "fsync", &f.file), 0, "{what}");
        assert_eq!(names_in(f.dir.path()), ["run.jsonl"], "{what}");
    }
}

#[tokio::test(flavor = "local")]
async fn a_failed_sync_closes_the_handle_and_the_lock_and_a_retry_does_not_append() {
    let f = fixture(MARKER);
    let before = snapshot(&f.file);
    let (calls, _guard) = watch(&f.file, Some(("fsync", "EIO")));
    assert_eq!(synchronize(&f.log).await.unwrap_err().errno(), Some("EIO"));
    only_read(&calls, &f.file, 1);
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(names_in(f.dir.path()), ["run.jsonl"]);
    synchronize(&f.log).await.unwrap();
    only_read(&calls, &f.file, 2);
    assert_eq!(made(&calls, "fsync", &f.file), 2);
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(names_in(f.dir.path()), ["run.jsonl"]);
}

#[tokio::test(flavor = "local")]
async fn a_failed_open_is_not_tried_another_way_and_releases_the_lock() {
    let f = fixture(MARKER);
    let before = snapshot(&f.file);
    let (calls, _guard) = watch(&f.file, Some(("open", "EACCES")));
    assert_eq!(synchronize(&f.log).await.unwrap_err().errno(), Some("EACCES"));
    assert_eq!(made(&calls, "open", &f.file), 1);
    assert_eq!(snapshot(&f.file), before);
    assert_eq!(names_in(f.dir.path()), ["run.jsonl"]);
}
