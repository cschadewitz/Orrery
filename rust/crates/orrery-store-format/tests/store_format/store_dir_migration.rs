//! From packages/store/test/store-dir-migration.test.ts: moving a store from its name before the rename.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::node_path;
use orrery_store::{STORE_SWITCH_FILE, hold_store_writer};
use orrery_store_format::store_dir_migration::{
    AdoptLegacyStoreDirOptions, LEGACY_STORE_DIR_NAME, STORE_DIR_NAME, StoreDirPointer, adopt_legacy_store_dir,
};
use orrery_store_format::store_format_lock::STORE_FORMAT_LOCK;
use orrery_sys::fs::sync as fs;
use orrery_testkit::local;

const RUN: &str = "{\"type\":\"run.created\"}\n";

/// A workspace from before the rename: its store under the old name.
struct Workspace {
    _root: tempfile::TempDir,
    root: String,
    legacy: String,
    store: String,
}

impl Workspace {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("store-dir-migration-")
            .tempdir()
            .unwrap();
        let path = root.path().to_str().unwrap().to_owned();
        let at = |name| node_path::join(&[&path, name]);
        let (legacy, store) = (at(LEGACY_STORE_DIR_NAME), at(STORE_DIR_NAME));
        fs::mkdir_all(node_path::join(&[&legacy, "runs"])).unwrap();
        fs::write_file(node_path::join(&[&legacy, "runs", "r1.jsonl"]), RUN).unwrap();
        Workspace {
            _root: root,
            root: path,
            legacy,
            store,
        }
    }

    fn options(&self) -> AdoptLegacyStoreDirOptions {
        AdoptLegacyStoreDirOptions {
            legacy_dir: Some(self.legacy.clone()),
            warn: Some(Rc::new(|_| {})),
            ..AdoptLegacyStoreDirOptions::default()
        }
    }

    async fn adopt(&self, options: AdoptLegacyStoreDirOptions) -> String {
        adopt_legacy_store_dir(&self.store, options).await.unwrap()
    }
}

fn run_in(dir: &str) -> String {
    fs::read_text(node_path::join(&[dir, "runs", "r1.jsonl"])).unwrap()
}

fn left_in(dir: &str, name: &str) -> bool {
    fs::exists(node_path::join(&[dir, name]))
}

#[test]
#[cfg(unix)]
fn moves_it_once_under_the_format_lock_and_leaves_a_symlink_at_the_old_name() {
    use orrery_sys::file_lock::{FileLockOptions, with_file_lock};

    let own = Workspace::new();
    local(async {
        let options = AdoptLegacyStoreDirOptions {
            pointer: Some(StoreDirPointer::Symlink),
            ..own.options()
        };
        assert_eq!(own.adopt(options).await, own.store);
        assert_eq!(run_in(&own.store), RUN);
        assert!(fs::lstat(&own.legacy).unwrap().is_symbolic_link());
        assert_eq!(fs::readlink(&own.legacy).unwrap(), STORE_DIR_NAME);
        assert_eq!(run_in(&own.legacy), RUN);
        // Nothing of the move is left behind: no announcement, and the lock is free at once.
        assert!(!left_in(&own.store, STORE_SWITCH_FILE));
        assert!(!left_in(&own.store, STORE_FORMAT_LOCK));
        let lock = node_path::join(&[&own.store, STORE_FORMAT_LOCK]);
        let soon = FileLockOptions {
            timeout_ms: Some(100),
            ..FileLockOptions::default()
        };
        with_file_lock(&lock, &soon, async |_| Ok::<_, orrery_base::OrreryError>(()))
            .await
            .unwrap();
        // A second start finds the store where it is now.
        assert_eq!(own.adopt(own.options()).await, own.store);
    });
}

#[test]
fn leaves_a_marker_file_instead_where_a_symlink_is_not_made() {
    let own = Workspace::new();
    let options = AdoptLegacyStoreDirOptions {
        pointer: Some(StoreDirPointer::Marker),
        ..own.options()
    };
    assert_eq!(local(own.adopt(options)), own.store);
    assert!(fs::lstat(&own.legacy).unwrap().is_file());
    assert!(fs::read_text(&own.legacy).unwrap().contains(&own.store));
    assert!(!left_in(&own.store, STORE_FORMAT_LOCK));
}

#[test]
fn leaves_the_old_directory_untouched_and_opens_it_there_while_a_writer_has_it_open() {
    let own = Workspace::new();
    let hold = hold_store_writer(&own.legacy, "0.8.0", "daemon").unwrap();
    let warnings: Rc<RefCell<Vec<String>>> = Rc::default();
    let kept = warnings.clone();
    let options = AdoptLegacyStoreDirOptions {
        warn: Some(Rc::new(move |line| kept.borrow_mut().push(line.to_owned()))),
        ..own.options()
    };
    let opened = local(own.adopt(options));
    hold.release().unwrap();
    assert_eq!(opened, own.legacy);
    let warnings = warnings.borrow().join("\n");
    assert!(warnings.contains("opening it where it is"), "{warnings}");
    assert!(!fs::exists(&own.store));
    assert!(fs::lstat(&own.legacy).unwrap().is_directory());
    assert!(!left_in(&own.legacy, STORE_SWITCH_FILE));
    assert!(!left_in(&own.legacy, STORE_FORMAT_LOCK));
}

#[test]
fn leaves_the_old_directory_alone_when_the_new_one_exists_and_moves_nothing_it_was_not_asked_to() {
    let own = Workspace::new();
    fs::mkdir(&own.store).unwrap();
    local(async {
        assert_eq!(own.adopt(own.options()).await, own.store);
        assert!(fs::lstat(&own.legacy).unwrap().is_directory());
        // A store the config names otherwise is the user's, wherever an old one sits.
        let custom = node_path::join(&[&own.root, "custom-store"]);
        let unasked = AdoptLegacyStoreDirOptions {
            legacy_dir: None,
            ..own.options()
        };
        assert_eq!(adopt_legacy_store_dir(&custom, unasked).await.unwrap(), custom);
        assert!(!fs::exists(&custom));
    });
}

#[test]
fn resolves_the_old_name_beside_a_store_under_the_default_name() {
    let own = Workspace::new();
    let unnamed = AdoptLegacyStoreDirOptions {
        legacy_dir: None,
        ..own.options()
    };
    assert_eq!(local(own.adopt(unnamed)), own.store);
    assert!(fs::lstat(&own.store).unwrap().is_directory());
    assert_eq!(run_in(&own.store), RUN);
}
