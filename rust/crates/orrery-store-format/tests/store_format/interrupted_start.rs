//! From `packages/store/test/interrupted-start-2491.test.ts`: a process ended at any step of a first start leaves
//! nothing that keeps the next start out, and neither does a disk that fills up at any step (#2607). What it asks of one lock is in `orrery-sys`, `file_lock_tests.rs`.

use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orrery_base::{Result, node_path};
use orrery_store::workspace_identity;
use orrery_store_format::store_format::{StoreFormatStatus, enter_store_format};
use orrery_sys::NodeError;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{faults, sync as fs};
use orrery_sys::process;
use orrery_testkit::local;

use super::support::{TempStore, write_options};

const DIR: &str = "ORRERY_TEST_FIRST_START";
const END_AT: &str = "ORRERY_TEST_FIRST_START_ENDS_AT";
/// Instead of ending there, the disk is full from there on: `all` or `names`, see [`full_from`].
const FULL: &str = "ORRERY_TEST_FIRST_START_FULL";
/// The files the start makes, as [`target`] names them, one a line.
const MAKES: &str = "ORRERY_TEST_FIRST_START_MAKES";
/// The file that then says what the full disk refused, and how the start went.
const REPORT: &str = "ORRERY_TEST_FIRST_START_REPORT";

/// The store steps of a daemon's first start, in its order. Gives back the workspace's identity.
async fn start(store: &str) -> Result<String> {
    enter_store_format(store, write_options()).await?;
    let id = workspace_identity(store).await?;
    let auth = node_path::join(&[store, "..", "auth"]);
    fs::mkdir_all(&auth)?;
    let lock = node_path::join(&[&auth, "credentials.json.lock"]);
    with_file_lock(&lock, &FileLockOptions::default(), async |_| Ok(())).await?;
    Ok(id)
}

const CHANGES: [&str; 6] = ["mkdir", "open", "write", "rename", "unlink", "rmdir"];

/// Every call that can change a file under `root`, in turn. A file is empty between its `open` and its `write`.
fn on_change(root: String, see: impl Fn(&faults::Call<'_>) + Send + Sync + 'static) -> faults::Guard {
    faults::on(move |call| {
        if CHANGES.contains(&call.syscall) && call.path.starts_with(&root) {
            see(call);
        }
        None
    })
}

/// What a call is made to, without the pid and the random part of its name.
fn target(path: &str) -> String {
    let mut named = Vec::new();
    for part in path.split(['.', '/', '\\']) {
        let random = part.len() >= 36 && part.is_char_boundary(part.len() - 36) && {
            let (_, id) = part.split_at(part.len() - 36);
            id.bytes().enumerate().all(|(at, byte)| match at {
                8 | 13 | 18 | 23 => byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            })
        };
        named.push(match part {
            _ if random => &part[..part.len() - 36],
            _ if !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) => "*",
            _ => part,
        });
    }
    named.join("/")
}

/// A full disk (#2607) from the `at`-th change on. Nothing more can be made or written, but renaming and removing
/// still work. `names` also leaves room for the names of new files, which then stay empty, as a disk with free
/// inodes does. Each refusal goes to `refused`: the call, its target, and the size of the file it was made to.
fn full_from(
    at: usize,
    root: String,
    names: bool,
    makes: Vec<String>,
    refused: Arc<Mutex<Vec<String>>>,
) -> faults::Guard {
    let count = AtomicUsize::new(0);
    faults::on(move |call| {
        if !CHANGES.contains(&call.syscall) || !call.path.starts_with(&root) || count.fetch_add(1, SeqCst) < at {
            return None;
        }
        let target = target(&call.path[root.len()..]);
        let grows = match call.syscall {
            "write" => true,
            // One that is there is refused as that, full or not.
            "mkdir" => !fs::exists(call.path),
            // An `open` that only reads has nothing to do with it.
            "open" => !names && makes.contains(&target) && !fs::exists(call.path),
            _ => false,
        };
        grows.then(|| {
            let size = std::fs::metadata(call.path).map_or("absent".to_owned(), |file| file.len().to_string());
            refused
                .lock()
                .unwrap()
                .push(format!("{} {target} {size}", call.syscall));
            NodeError::of("ENOSPC", call.syscall)
        })
    })
}

/// Not a test by itself: the process that the next ones end, or run on a full disk.
#[test]
fn a_first_start_in_a_process_of_its_own() {
    let Ok(store) = std::env::var(DIR) else { return };
    let at: usize = std::env::var(END_AT).unwrap().parse().unwrap();
    let root = node_path::dirname(&store).to_owned();
    if let Ok(full) = std::env::var(FULL) {
        let refused = Arc::new(Mutex::new(Vec::new()));
        let makes = std::env::var(MAKES).unwrap().lines().map(str::to_owned).collect();
        let disk = full_from(at, root, full == "names", makes, refused.clone());
        let went = local(start(&store)).map_or_else(|error| error.to_string(), |_| "it worked".to_owned());
        drop(disk);
        let refused = refused.lock().unwrap().join("\n");
        std::fs::write(std::env::var(REPORT).unwrap(), format!("{went}\n{refused}")).unwrap();
        return;
    }
    let count = AtomicUsize::new(0);
    let _end = on_change(root, move |_| {
        if count.fetch_add(1, SeqCst) == at {
            process::kill(process::pid().cast_signed(), 9).unwrap();
            loop {
                std::thread::park();
            }
        }
    });
    local(start(&store)).unwrap();
}

/// One change of a first start that nothing disturbs.
struct Change {
    syscall: &'static str,
    path: String,
    /// Nothing was at `path`.
    absent: bool,
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.syscall, self.path)
    }
}

/// Every change of a first start, in turn.
fn changes_of_a_first_start() -> Vec<Change> {
    let changes = Arc::new(Mutex::new(Vec::new()));
    let whole = TempStore::new();
    let root = node_path::dirname(&whole.dir).to_owned();
    let seen = {
        let (changes, root) = (changes.clone(), root.clone());
        on_change(root.clone(), move |call| {
            changes.lock().unwrap().push(Change {
                syscall: call.syscall,
                path: call.path[root.len()..].to_owned(),
                absent: !fs::exists(call.path),
            });
        })
    };
    local(start(&whole.dir)).unwrap();
    drop(seen);
    let changes = std::mem::take(&mut *changes.lock().unwrap());
    // Two locks of the store, the credentials' lock, the format marker and the identity.
    let named: Vec<_> = changes.iter().map(Change::to_string).collect();
    assert!(changes.len() > if cfg!(windows) { 20 } else { 30 }, "{named:?}");
    changes
}

/// Does `each` for every change, a few at a time.
fn at_every(changes: &[Change], each: impl Fn(usize, &Change) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let at = next.fetch_add(1, SeqCst)
                    && let Some(change) = changes.get(at)
                {
                    each(at, change);
                }
            });
        }
    });
}

fn first_start(store: &TempStore, at: usize) -> Command {
    let mut first = Command::new(std::env::current_exe().unwrap());
    first
        .args(["--exact", "interrupted_start::a_first_start_in_a_process_of_its_own"])
        .env(DIR, &store.dir)
        .env(END_AT, at.to_string())
        .stdout(Stdio::null());
    first
}

fn the_next_start_works(store: &TempStore, change: &Change) {
    local(async {
        let started = tokio::time::timeout(Duration::from_secs(15), start(&store.dir)).await;
        let id = started
            .unwrap_or_else(|_| panic!("still waiting, before {change}"))
            .unwrap_or_else(|error| panic!("{error}, before {change}"));
        assert_eq!(
            store.read("workspace-identity/id"),
            format!("{id}\n"),
            "before {change}"
        );
        assert_eq!(workspace_identity(&store.dir).await.unwrap(), id, "before {change}");
    });
}

fn was_ended(status: ExitStatus) -> bool {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(&status) == Some(9);
    #[cfg(not(unix))]
    return status.code() == Some(1);
}

#[test]
fn a_first_start_ended_before_any_one_of_its_file_changes_is_followed_by_a_start_that_works() {
    at_every(&changes_of_a_first_start(), |at, change| {
        let store = TempStore::new();
        let first = first_start(&store, at).status().unwrap();
        assert!(was_ended(first), "{first}, before {change}");
        the_next_start_works(&store, change);
    });
}

/// #2607. The start must fail at the first change from there on that needs space, so that no point passes
/// because the disk was not full there after all. Where no such change is left, it must work.
fn a_first_start_on_a_disk_that_fills_up(full: &str) {
    let changes = changes_of_a_first_start();
    let makes = |at: usize| {
        let written = |later: &Change| later.syscall == "write" && later.path == changes[at].path;
        changes[at].absent && changes[at..].iter().any(written)
    };
    let made: Vec<_> = (0..changes.len())
        .filter(|at| makes(*at))
        .map(|at| target(&changes[at].path))
        .collect();
    let refused = AtomicUsize::new(0);
    at_every(&changes, |at, change| {
        let store = TempStore::new();
        let report = tempfile::NamedTempFile::new().unwrap();
        let first = first_start(&store, at)
            .env(FULL, full)
            .env(MAKES, made.join("\n"))
            .env(REPORT, report.path())
            .status()
            .unwrap();
        assert!(first.success(), "{first}, before {change}");
        let report = std::fs::read_to_string(report.path()).unwrap();
        let mut report = report.lines();
        let (went, hit) = (report.next().unwrap(), report.next());
        let grows = (at..changes.len()).find(|later| match changes[*later].syscall {
            "write" => true,
            "mkdir" => changes[*later].absent,
            "open" => full == "all" && makes(*later),
            _ => false,
        });
        match grows.map(|later| &changes[later]) {
            Some(grows) => {
                // A file whose write is refused was made, and is empty.
                let size = if grows.syscall == "write" { "0" } else { "absent" };
                let expected = format!("{} {} {size}", grows.syscall, target(&grows.path));
                assert_eq!(hit, Some(&*expected), "before {change}");
                assert!(went.contains("ENOSPC"), "{went}, before {change}");
                refused.fetch_add(1, SeqCst);
            }
            None => assert_eq!((went, hit), ("it worked", None), "before {change}"),
        }
        the_next_start_works(&store, change);
    });
    assert!(refused.into_inner() > changes.len() / 2);
}

#[test]
fn a_first_start_with_the_disk_full_from_any_change_on_is_followed_by_a_start_that_works() {
    a_first_start_on_a_disk_that_fills_up("all");
}

#[test]
fn a_first_start_with_room_left_for_names_only_is_followed_by_a_start_that_works() {
    a_first_start_on_a_disk_that_fills_up("names");
}

#[test]
fn a_format_marker_never_renamed_into_place_is_not_a_store_from_before_0_7() {
    let store = TempStore::made();
    let staged = "store-format.json.0b5e55ed-0000-4000-8000-000000002491.tmp";
    store.write(staged, "{");
    let entered = local(enter_store_format(&store.dir, write_options())).unwrap();
    assert_eq!(entered.status, StoreFormatStatus::Fresh);
    assert!(!fs::exists(store.at(staged)));
}

#[test]
fn an_identity_published_without_its_marker_is_kept_and_marked() {
    let store = TempStore::made();
    local(async {
        let id = workspace_identity(&store.dir).await.unwrap();
        fs::unlink(store.at(".workspace-identified")).unwrap();
        assert_eq!(workspace_identity(&store.dir).await.unwrap(), id);
        assert_eq!(store.read(".workspace-identified"), "1\n");
    });
}

#[test]
fn a_damaged_identity_without_its_marker_is_still_refused() {
    let store = TempStore::made();
    local(async {
        workspace_identity(&store.dir).await.unwrap();
        fs::unlink(store.at(".workspace-identified")).unwrap();
        store.write("workspace-identity/id", "broken");
        let error = workspace_identity(&store.dir).await.unwrap_err();
        assert!(error.message().contains("repair"), "{error}");
    });
}
