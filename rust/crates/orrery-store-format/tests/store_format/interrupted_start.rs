//! From `packages/store/test/interrupted-start-2491.test.ts`: a process ended at any step of a first start leaves
//! nothing that keeps the next start out. What it asks of one lock is in `orrery-sys`, `file_lock_tests.rs`.

use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orrery_base::{Result, node_path};
use orrery_store::workspace_identity;
use orrery_store_format::store_format::{StoreFormatStatus, enter_store_format};
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
use orrery_sys::fs::{faults, sync as fs};
use orrery_sys::process;
use orrery_testkit::local;

use super::support::{TempStore, write_options};

const DIR: &str = "ORRERY_TEST_FIRST_START";
const END_AT: &str = "ORRERY_TEST_FIRST_START_ENDS_AT";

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

/// Every call that can change a file under `root`, in turn. A file is empty between its `open` and its `write`.
fn on_change(root: String, see: impl Fn(&faults::Call<'_>) + Send + Sync + 'static) -> faults::Guard {
    const CHANGES: [&str; 6] = ["mkdir", "open", "write", "rename", "unlink", "rmdir"];
    faults::on(move |call| {
        if CHANGES.contains(&call.syscall) && call.path.starts_with(&root) {
            see(call);
        }
        None
    })
}

/// Not a test by itself: the process that the next one ends.
#[test]
fn a_first_start_in_a_process_of_its_own() {
    let Ok(store) = std::env::var(DIR) else { return };
    let end_at: usize = std::env::var(END_AT).unwrap().parse().unwrap();
    let count = AtomicUsize::new(0);
    let _end = on_change(node_path::dirname(&store).to_owned(), move |_| {
        if count.fetch_add(1, SeqCst) == end_at {
            process::kill(process::pid().cast_signed(), 9).unwrap();
            loop {
                std::thread::park();
            }
        }
    });
    local(start(&store)).unwrap();
}

fn was_ended(status: ExitStatus) -> bool {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(&status) == Some(9);
    #[cfg(not(unix))]
    return status.code() == Some(1);
}

#[test]
fn a_first_start_ended_before_any_one_of_its_file_changes_is_followed_by_a_start_that_works() {
    let changes = Arc::new(Mutex::new(Vec::new()));
    let whole = TempStore::new();
    let root = node_path::dirname(&whole.dir).to_owned();
    let seen = {
        let (changes, root) = (changes.clone(), root.clone());
        on_change(root.clone(), move |call| {
            let change = format!("{} {}", call.syscall, &call.path[root.len()..]);
            changes.lock().unwrap().push(change);
        })
    };
    local(start(&whole.dir)).unwrap();
    drop(seen);
    let changes = std::mem::take(&mut *changes.lock().unwrap());
    // Two locks of the store, the credentials' lock, the format marker and the identity.
    assert!(changes.len() > if cfg!(windows) { 20 } else { 30 }, "{changes:?}");
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let end_at = next.fetch_add(1, SeqCst)
                    && let Some(change) = changes.get(end_at)
                {
                    let store = TempStore::new();
                    let first = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", "interrupted_start::a_first_start_in_a_process_of_its_own"])
                        .env(DIR, &store.dir)
                        .env(END_AT, end_at.to_string())
                        .stdout(Stdio::null())
                        .status()
                        .unwrap();
                    assert!(was_ended(first), "{first}, before {change}");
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
            });
        }
    });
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
