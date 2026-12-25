//! `packages/daemon/test/windows-sync-ownership.test.ts`.
//!
//! How ownership is flushed to the disk once it is published. The TypeScript simulates each platform's
//! branch by changing `process.platform`. Here the branch is chosen when the program is built, so each
//! test holds for the platform it runs on, and the rows for the others are its runs there.
//!
//! The file calls are seen, and made to fail, through `orrery_sys::fs::faults`. Of the ownership file
//! itself only the flush goes through that module, as only `openSync` is replaced in the TypeScript and
//! not `readFileSync`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use orrery_auth::ownership::OwnershipStore;
use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, Guard};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::support::{code, run};

/// Windows has no handle on a directory to flush.
const FLUSHES: usize = if cfg!(windows) { 1 } else { 2 };

struct Fixture {
    dir: TempDir,
    file: PathBuf,
    ownership: OwnershipStore,
}

fn fixture() -> Fixture {
    let dir = tempfile::Builder::new().prefix("orrery-owner-sync-").tempdir().unwrap();
    let file = dir.path().join("ownership.json");
    let ownership = OwnershipStore::open(&file).unwrap();
    Fixture { dir, file, ownership }
}

impl Fixture {
    async fn published() -> Self {
        let fixture = fixture();
        fixture.ownership.record("run", "alice").unwrap();
        fixture.ownership.flush("run").await.unwrap();
        fixture
    }

    fn entries(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.dir.path()).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    bytes: Vec<u8>,
    modified: std::time::SystemTime,
    /// Device, inode and mode.
    #[cfg(unix)]
    identity: (u64, u64, u32),
}

fn snapshot(file: &Path) -> Snapshot {
    let stat = std::fs::metadata(file).unwrap();
    Snapshot {
        bytes: std::fs::read(file).unwrap(),
        modified: stat.modified().unwrap(),
        #[cfg(unix)]
        identity: {
            use std::os::unix::fs::MetadataExt as _;
            (stat.dev(), stat.ino(), stat.mode())
        },
    }
}

/// The calls that flush `file` and its directory, in order.
#[derive(Default)]
struct Seen {
    /// `open`, `fsync` or `close`, and whether it was of the file and not of its directory.
    calls: Vec<(&'static str, bool)>,
    /// The file as it was before each open of it.
    before: Vec<Snapshot>,
    /// Whether the handle on the file that was flushed could also write.
    writable: Vec<bool>,
}

struct Watch {
    seen: Arc<Mutex<Seen>>,
    _guard: Guard,
}

impl Watch {
    /// Watches the calls for `file`. `fail` is asked first about each one of the file itself.
    fn on(file: &Path, fail: impl Fn(&str) -> Option<NodeError> + Send + Sync + 'static) -> Self {
        let seen: Arc<Mutex<Seen>> = Arc::default();
        let (noted, file) = (seen.clone(), file.to_owned());
        let guard = faults::on(move |call| {
            let path = Path::new(call.path);
            let own = path == file;
            if !matches!(call.syscall, "open" | "fsync" | "close") || !(own || Some(path) == file.parent()) {
                return None;
            }
            let mut seen = noted.lock().unwrap();
            seen.calls.push((call.syscall, own));
            if own && call.syscall == "open" {
                seen.before.push(snapshot(&file));
            }
            if own && call.syscall == "fsync" {
                seen.writable.extend(handles(&file));
            }
            own.then(|| fail(call.syscall)).flatten()
        });
        Watch { seen, _guard: guard }
    }

    fn calls(&self) -> Vec<(&'static str, bool)> {
        self.seen.lock().unwrap().calls.clone()
    }

    /// How often `syscall` was made, for the file and for its directory.
    fn count(&self, syscall: &str) -> usize {
        self.calls().iter().filter(|(name, _)| *name == syscall).count()
    }

    fn before(&self) -> Vec<Snapshot> {
        std::mem::take(&mut self.seen.lock().unwrap().before)
    }
}

/// Whether each handle this process has on `file` can write. Only Linux tells.
fn handles(file: &Path) -> Vec<bool> {
    let Ok(open) = std::fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    let own = open.filter_map(|entry| {
        let entry = entry.ok()?;
        if std::fs::read_link(entry.path()).ok()? != file {
            return None;
        }
        let number = entry.file_name().into_string().ok()?;
        let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{number}")).ok()?;
        let flags = info.lines().find_map(|line| line.strip_prefix("flags:"))?;
        // `O_RDONLY` is 0 in the two bits of the access mode.
        Some(u32::from_str_radix(flags.trim(), 8).ok()? & 3 != 0)
    });
    own.collect()
}

/// The file is flushed and closed, and then its directory, where there is a handle to flush.
fn flushed_once() -> Vec<(&'static str, bool)> {
    let of = |own| [("open", own), ("fsync", own), ("close", own)];
    let mut calls = of(true).to_vec();
    if !cfg!(windows) {
        calls.extend(of(false));
    }
    calls
}

#[test]
fn natively_synchronizes_ownership_without_changing_the_published_bytes_inode_or_mode() {
    run(async {
        let fixture = fixture();
        let watch = Watch::on(&fixture.file, |_| None);
        fixture.ownership.record("run", "alice").unwrap();
        fixture.ownership.flush("run").await.unwrap();
        assert!(fixture.ownership.last_error().is_none());
        let reopened = OwnershipStore::open(&fixture.file).unwrap();
        assert_eq!(reopened.owner("run").unwrap().as_deref(), Some("alice"));
        assert_eq!(watch.before(), [snapshot(&fixture.file)]);
        assert_eq!(watch.calls()[..3], flushed_once()[..3]);
        assert!(handles(&fixture.file).is_empty(), "every handle is closed");
        assert_eq!(fixture.entries(), ["ownership.json"]);
    });
}

#[test]
fn opens_the_file_as_the_platform_needs_and_flushes_the_directory_where_it_can() {
    run(async {
        let fixture = fixture();
        let watch = Watch::on(&fixture.file, |_| None);
        fixture.ownership.record("run", "alice").unwrap();
        fixture.ownership.flush("run").await.unwrap();
        assert_eq!(watch.calls(), flushed_once());
        if cfg!(target_os = "linux") {
            assert_eq!(watch.seen.lock().unwrap().writable, [false], "opened to read alone");
        }
        assert!(handles(&fixture.file).is_empty(), "every handle is closed");
        assert_eq!(fixture.entries(), ["ownership.json"]);
    });
}

#[test]
fn does_not_recreate_ownership_if_it_disappears_before_the_synchronization_open() {
    run(async {
        let fixture = fixture();
        let file = fixture.file.clone();
        let watch = Watch::on(&fixture.file, move |syscall| {
            if syscall == "open" {
                std::fs::remove_file(&file).unwrap();
            }
            None
        });
        fixture.ownership.record("run", "alice").unwrap();
        let refused = fixture.ownership.flush("run").await.unwrap_err();
        assert_eq!(code(&refused), "STORE_WRITE");
        assert_eq!(fixture.ownership.last_error().unwrap().errno(), Some("ENOENT"));
        assert_eq!(watch.calls(), [("open", true)]);
        assert_eq!(fixture.entries(), [""; 0]);
    });
}

#[test]
fn refuses_an_open_failure_without_retrying_with_a_creating_mode_or_changing_published_bytes() {
    run(async {
        let fixture = fixture();
        let watch = Watch::on(&fixture.file, |syscall| {
            (syscall == "open").then(|| NodeError::of("EACCES", "open"))
        });
        fixture.ownership.record("run", "alice").unwrap();
        let refused = fixture.ownership.flush("run").await.unwrap_err();
        assert_eq!(code(&refused), "STORE_WRITE");
        assert_eq!(fixture.ownership.last_error().unwrap().errno(), Some("EACCES"));
        assert_eq!(watch.calls(), [("open", true)]);
        assert_eq!(watch.before(), [snapshot(&fixture.file)]);
        assert_eq!(fixture.entries(), ["ownership.json"]);
    });
}

/// Fails the first flush of the file, and no later one.
fn fails_once(watched: &Path) -> Watch {
    let failed = std::sync::atomic::AtomicBool::new(false);
    Watch::on(watched, move |syscall| {
        let first = syscall == "fsync" && !failed.swap(true, std::sync::atomic::Ordering::Relaxed);
        first.then(|| NodeError::of("EIO", "fsync"))
    })
}

#[test]
fn keeps_failed_synchronization_refused_until_explicit_retry_and_closes_the_handle_and_lock() {
    run(async {
        let fixture = fixture();
        let watch = fails_once(&fixture.file);
        fixture.ownership.record("run", "alice").unwrap();
        for _ in 0..2 {
            let refused = fixture.ownership.flush("run").await.unwrap_err();
            assert_eq!(code(&refused), "STORE_WRITE");
            assert_eq!(fixture.ownership.last_error().unwrap().errno(), Some("EIO"));
        }
        assert_eq!(watch.before(), [snapshot(&fixture.file)]);
        assert_eq!(watch.calls(), [("open", true), ("fsync", true), ("close", true)]);
        assert!(handles(&fixture.file).is_empty(), "every handle is closed");
        assert_eq!(fixture.entries(), ["ownership.json"]);

        fixture.ownership.record("run", "alice").unwrap();
        fixture.ownership.flush("run").await.unwrap();
        assert!(fixture.ownership.last_error().is_none());
        assert_eq!(watch.before(), [snapshot(&fixture.file)]);
        assert_eq!(watch.calls()[3..], flushed_once());
        assert_eq!(fixture.entries(), ["ownership.json"]);
    });
}

#[test]
fn verifies_without_allocating_or_replacing_ownership() {
    run(async {
        let fixture = Fixture::published().await;
        let before = snapshot(&fixture.file);
        let watch = Watch::on(&fixture.file, |_| None);
        fixture.ownership.verify("run", "alice").await.unwrap();
        assert_eq!(watch.count("open"), FLUSHES);
        assert_eq!(watch.count("fsync"), FLUSHES);
        assert_eq!(watch.calls(), flushed_once());
        assert_eq!(snapshot(&fixture.file), before);
        assert_eq!(fixture.entries(), ["ownership.json"]);
    });
}

#[test]
fn refuses_failed_verification_sync_without_replacing_or_repairing_ownership() {
    run(async {
        let fixture = Fixture::published().await;
        let before = snapshot(&fixture.file);
        let watch = fails_once(&fixture.file);
        let refused = fixture.ownership.verify("run", "alice").await.unwrap_err();
        assert_eq!(code(&refused), "STORE_WRITE");
        assert_eq!(watch.calls(), [("open", true), ("fsync", true), ("close", true)]);
        assert_eq!(snapshot(&fixture.file), before);
        assert_eq!(fixture.entries(), ["ownership.json"]);
    });
}
