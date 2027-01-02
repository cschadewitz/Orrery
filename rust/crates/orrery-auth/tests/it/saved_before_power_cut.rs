//! `packages/daemon/test/saved-before-power-cut.test.ts`, of the files that hold logins. The others are in
//! orrery-config's tests.

use std::path::Path;
use std::sync::{Arc, Mutex};

use orrery_auth::private_file::write_private_file;
use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, Guard};
use pretty_assertions::assert_eq;

type Flushes = Arc<Mutex<Vec<(bool, Option<String>, Option<String>)>>>;

/// For each flush: whether it is the folder's, what was flushed, and what stood at the file's own path then.
fn watch(file: &Path, fails: Option<&'static str>) -> (Flushes, Guard) {
    let flushes = Flushes::default();
    let (seen, file) = (flushes.clone(), file.to_owned());
    let guard = faults::on(move |call| {
        let path = Path::new(call.path);
        let is_folder = Some(path) == file.parent();
        if call.syscall != "fsync" || !(is_folder || path.parent() == file.parent()) {
            return None;
        }
        let read = |path: &Path| std::fs::read_to_string(path).ok();
        seen.lock().unwrap().push((is_folder, read(path), read(&file)));
        fails.filter(|_| is_folder).map(|code| NodeError::of(code, "fsync"))
    });
    (flushes, guard)
}

#[test]
fn is_on_the_disk_before_it_gets_its_name_and_its_name_before_it_counts_as_saved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("credentials.json");
    let mut before = None;
    for text in ["first\n", "second\n"] {
        let (flushes, _watched) = watch(&file, None);
        write_private_file(&file, text).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        let text = Some(text.to_owned());
        let mut expected = vec![(false, text.clone(), before)];
        // Windows has no handle on a folder to flush.
        if cfg!(not(windows)) {
            expected.push((true, None, text.clone()));
        }
        assert_eq!(*flushes.lock().unwrap(), expected);
        before = text;
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
#[cfg(not(windows))]
fn is_saved_where_a_folder_cannot_be_flushed_and_says_so_when_the_disk_fails() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("credentials.json");
    let (_, watched) = watch(&file, Some("EINVAL"));
    write_private_file(&file, "text").unwrap();
    drop(watched);
    let (_, _watched) = watch(&file, Some("EIO"));
    let error = write_private_file(&file, "text").unwrap_err();
    assert!(error.message().starts_with("EIO: "), "{error}");
}
