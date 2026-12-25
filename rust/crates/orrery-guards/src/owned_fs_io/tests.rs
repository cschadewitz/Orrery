//! From `owned-fs-io-703.test.ts`, `owned-fs-bound-dirs-1034.test.ts` and the daemon's side of
//! `owned-fs-native-1034.test.ts`. The best-effort path for macOS and Windows without the native addon is not
//! ported, so its tests run against the native creation where they say something about it.

use std::cell::{Cell, RefCell};
use std::fs;

use orrery_base::node_path::join;
use orrery_contracts::agents::is_host_file_missing;
use orrery_sys::NodeError;
use orrery_sys::fs::{LinkKind, faults};
use orrery_sys::owned_fs_native::OwnedFsNativeResult as Native;

use super::*;

struct Dir(tempfile::TempDir);

impl Dir {
    fn new() -> Self {
        Dir(tempfile::Builder::new().prefix("orrery-owned-io-").tempdir().unwrap())
    }

    fn path(&self) -> String {
        sync::realpath_native(self.0.path()).unwrap()
    }

    fn at(&self, name: &str) -> String {
        join(&[&self.path(), name])
    }

    /// A file of the test's own.
    fn file(&self, name: &str, text: &str) -> String {
        let path = self.at(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn dir(&self, name: &str) -> String {
        let path = self.at(name);
        fs::create_dir(&path).unwrap();
        path
    }
}

fn text(path: &str) -> String {
    fs::read_to_string(path).unwrap()
}

fn there(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn names(path: &str) -> Vec<String> {
    sync::readdir(path).unwrap()
}

fn bind(path: &str) -> OwnedFsBinding {
    bind_owned_fs(path).expect("a binding")
}

fn link(target: &str, path: &str) {
    sync::symlink(target, path, LinkKind::Auto).unwrap();
}

async fn read(binding: &OwnedFsBinding) -> Result<String> {
    read_bound(binding, BoundReadOptions::default()).await
}

fn was_not_dispatched<T: std::fmt::Debug>(result: Result<T>) -> bool {
    result
        .expect_err("a refusal")
        .downcast_ref::<OwnedFsNotDispatched>()
        .is_some()
}

/// The error says that the write may have changed something.
fn effect_unknown(error: &OrreryError) -> bool {
    error.downcast_ref::<OwnedFsNotDispatched>().is_none()
        && error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_none()
}

/// Every way this system can run of making a new file.
fn every_way() -> Vec<NewFiles> {
    vec![
        #[cfg(target_os = "linux")]
        NewFiles::ProcFd,
        NewFiles::Native,
    ]
}

/// A new file the way its mode says.
async fn write_new(new_files: NewFiles, binding: &OwnedFsBinding, content: &str) -> Result<()> {
    if new_file_mode_as(new_files, binding) == OwnedFsWriteMode::Bound {
        write_bound_as(new_files, binding, content).await
    } else {
        write_compatibility_as(new_files, binding, content).await
    }
}

#[tokio::test]
async fn binds_an_existing_file_by_its_own_identity_and_a_new_one_by_its_nearest_existing_directory() {
    let d = Dir::new();
    let a = d.file("a", "a");
    let bound = bind(&a);
    assert!(bound.exists);
    assert_eq!(bound.anchor, a);
    let new = bind(&d.at("x/y/new"));
    assert!(!new.exists);
    assert_eq!(new.anchor, d.path());
    assert_eq!(Some(new.identity), identity_now(&d.path()));
}

#[tokio::test]
async fn reads_and_writes_the_bound_file() {
    let d = Dir::new();
    let a = d.file("a", "before, and longer");
    let binding = bind(&a);
    assert_eq!(read(&binding).await.unwrap(), "before, and longer");
    write_bound(&binding, "after").await.unwrap();
    assert_eq!(text(&a), "after");
}

#[tokio::test]
async fn with_single_link_refuses_before_any_byte_a_file_that_has_gained_another_name() {
    let d = Dir::new();
    let a = d.file("a", "one name");
    let binding = bind(&a);
    let judged = BoundReadOptions {
        single_link: true,
        max_bytes: None,
    };
    assert_eq!(read_bound(&binding, judged).await.unwrap(), "one name");
    fs::hard_link(&a, d.at("elsewhere")).unwrap();
    assert!(was_not_dispatched(read_bound(&binding, judged).await));
    // Without it, an ordinary read of the same file is unchanged.
    assert_eq!(read(&binding).await.unwrap(), "one name");
}

#[tokio::test]
async fn with_max_bytes_returns_nothing_of_a_larger_file() {
    let d = Dir::new();
    let binding = bind(&d.file("a", "12345"));
    let at_most = |max_bytes| BoundReadOptions {
        single_link: false,
        max_bytes: Some(max_bytes),
    };
    assert_eq!(read_bound(&binding, at_most(5)).await.unwrap(), "12345");
    assert_eq!(read_bound(&binding, at_most(i64::MAX)).await.unwrap(), "12345");
    for max in [4, 0] {
        let error = read_bound(&binding, at_most(max)).await.unwrap_err();
        assert!(error.downcast_ref::<OwnedFsTooLarge>().is_some());
        assert_eq!(error.message(), "the file is larger than a read takes");
    }
}

#[tokio::test]
async fn refuses_before_any_byte_a_file_replaced_under_the_same_name() {
    let d = Dir::new();
    let a = d.file("a", "original");
    let binding = bind(&a);
    assert!(still_bound(&a, &binding));
    let b = d.file("b", "replacement");
    fs::rename(b, &a).unwrap();
    assert!(!still_bound(&a, &binding));
    assert!(was_not_dispatched(read(&binding).await));
    assert!(was_not_dispatched(write_bound(&binding, "x").await));
    assert_eq!(text(&a), "replacement");
}

#[tokio::test]
async fn refuses_a_file_that_became_a_link() {
    let d = Dir::new();
    let a = d.file("a", "original");
    let other = d.file("other", "other");
    let binding = bind(&a);
    fs::remove_file(&a).unwrap();
    link(&other, &a);
    assert!(was_not_dispatched(write_bound(&binding, "x").await));
    assert_eq!(text(&other), "other");
}

#[tokio::test]
async fn creates_a_new_file_exclusively() {
    for way in every_way() {
        let d = Dir::new();
        let n = d.at("new");
        let binding = bind(&n);
        assert!(still_bound(&n, &binding));
        fs::write(&n, "someone else's").unwrap();
        assert!(!still_bound(&n, &binding));
        assert!(was_not_dispatched(write_bound_as(way, &binding, "x").await));
        assert_eq!(text(&n), "someone else's");
    }
}

#[tokio::test]
async fn writes_half_of_a_character_as_node_does_in_the_name_and_in_the_content() {
    let half: String = orrery_js::json::from_value(orrery_js::json::parse(r#""\ud800""#).unwrap()).unwrap();
    for way in every_way() {
        let d = Dir::new();
        for name in ["new".to_owned(), format!("{half}/deeper/{half}.txt")] {
            let binding = bind(&d.at(&name));
            write_new(way, &binding, &format!("<{half}>")).await.unwrap();
            assert_eq!(text(&d.at(&name.replace(&half, "\u{fffd}"))), "<\u{fffd}>");
        }
        // The same file, written again as one that exists.
        let binding = bind(&d.at("new"));
        write_bound_as(way, &binding, &half).await.unwrap();
        assert_eq!(text(&d.at("new")), "\u{fffd}");
    }
}

#[tokio::test]
async fn marks_a_file_still_missing_as_missing() {
    let d = Dir::new();
    let error = read(&bind(&d.at("gone"))).await.unwrap_err();
    assert!(is_host_file_missing(&error));
    assert!(error.is_errno("ENOENT"));
}

#[tokio::test]
async fn makes_no_directory_when_the_directory_it_goes_under_was_replaced() {
    for way in every_way() {
        for new in ["under/x/y/new", "under/x/new"] {
            let d = Dir::new();
            let under = d.dir("under");
            let binding = bind(&d.at(new));
            fs::rename(&under, d.at("moved")).unwrap();
            fs::create_dir(&under).unwrap();
            assert!(was_not_dispatched(write_new(way, &binding, "new").await));
            assert!(names(&under).is_empty());
            assert!(names(&d.at("moved")).is_empty());
        }
    }
}

#[tokio::test]
async fn makes_no_directory_when_the_directory_it_goes_under_became_a_link() {
    for way in every_way() {
        let d = Dir::new();
        let (under, elsewhere) = (d.dir("under"), d.dir("elsewhere"));
        let binding = bind(&d.at("under/x/new"));
        fs::remove_dir(&under).unwrap();
        link(&elsewhere, &under);
        assert!(was_not_dispatched(write_new(way, &binding, "new").await));
        assert!(names(&elsewhere).is_empty());
    }
}

#[tokio::test]
async fn refuses_as_not_dispatched_a_directory_that_appeared_before_any_was_made() {
    for way in every_way() {
        let d = Dir::new();
        let binding = bind(&d.at("x/new"));
        d.dir("x");
        d.file("x/theirs", "theirs");
        assert!(was_not_dispatched(write_new(way, &binding, "new").await));
        assert_eq!(names(&d.at("x")), ["theirs"]);
    }
}

#[test]
fn continues_a_short_write_until_all_of_the_content_is_written() {
    let written = RefCell::new(Vec::new());
    let write = |bytes: &[u8], at: u64| {
        let taken = &bytes[..bytes.len().min(3)];
        assert_eq!(at, written.borrow().len() as u64);
        written.borrow_mut().extend_from_slice(taken);
        Ok(taken.len())
    };
    write_all(write, "hello, world").unwrap();
    assert_eq!(written.into_inner(), b"hello, world");
}

#[test]
fn does_not_take_a_write_that_stopped_as_done() {
    let error = write_all(|_, _| Ok(0), "x").unwrap_err();
    assert_eq!(
        error.message(),
        "the write stopped before all of the content was written"
    );
}

#[test]
fn binds_only_an_ordinary_file() {
    let d = Dir::new();
    assert_eq!(bind_owned_fs(&d.path()), None);
    let file = d.file("file", "");
    // Under a file, which is no directory.
    assert_eq!(bind_owned_fs(&format!("{file}/new")), None);
    #[cfg(unix)]
    {
        fifo(&d.at("fifo"));
        assert_eq!(bind_owned_fs(&d.at("fifo")), None);
    }
}

#[cfg(unix)]
fn fifo(path: &str) {
    let made = std::process::Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_without_waiting_on_it_a_fifo_put_in_place_of_the_file() {
    let d = Dir::new();
    let a = d.file("a", "original");
    let binding = bind(&a);
    fs::remove_file(&a).unwrap();
    fifo(&a);
    assert!(was_not_dispatched(read(&binding).await));
    assert!(was_not_dispatched(write_bound(&binding, "x").await));
}

#[tokio::test]
async fn refuses_a_file_that_appeared_where_a_missing_one_was_authorized_to_be_read() {
    let d = Dir::new();
    let binding = bind(&d.at("later"));
    d.file("later", "someone else's");
    assert!(was_not_dispatched(read(&binding).await));
}

#[tokio::test]
async fn a_failure_to_open_changes_nothing_and_one_to_truncate_may_have() {
    let d = Dir::new();
    let a = d.file("a", "original");
    let binding = bind(&a);
    for (syscall, unknown) in [("lstat", false), ("open", false), ("fstat", false), ("ftruncate", true)] {
        let path = a.clone();
        let _fault = faults::on(move |call| {
            (call.syscall == syscall && call.path == path).then(|| NodeError::of("EIO", syscall).on(path.clone()))
        });
        let error = write_bound(&binding, "x").await.unwrap_err();
        assert_eq!(effect_unknown(&error), unknown, "{syscall}");
        assert!(error.message().starts_with("EIO: i/o error, "), "{}", error.message());
        assert_eq!(error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some(), !unknown);
    }
    assert_eq!(text(&a), "original");
}

#[tokio::test]
async fn compatibility_is_only_for_a_new_file_the_strict_path_cannot_bind() {
    for way in every_way() {
        let d = Dir::new();
        let a = d.file("a", "a");
        assert!(was_not_dispatched(write_compatibility_as(way, &bind(&a), "x").await));
        // A new file in a directory that exists is bound; one whose directories must be
        // made first is compatibility, never bound (#1034 review).
        assert!(was_not_dispatched(
            write_compatibility_as(way, &bind(&d.at("b")), "x").await
        ));
        assert!(was_not_dispatched(write_bound_as(way, &bind(&d.at("x/b")), "x").await));
        assert_eq!(names(&d.path()), ["a"]);
    }
}

#[tokio::test]
async fn is_written_anchored_to_the_checked_directory_directories_and_all_but_never_counted_as_bound() {
    for way in every_way() {
        let d = Dir::new();
        let file = d.at("x/y/new.ts");
        let binding = bind(&file);
        assert_eq!(new_file_mode_as(way, &binding), OwnedFsWriteMode::Compatibility);
        assert!(was_not_dispatched(write_bound_as(way, &binding, "ünï").await));
        assert!(!there(&d.at("x")));
        write_compatibility_as(way, &binding, "ünï").await.unwrap();
        assert_eq!(text(&file), "ünï");
        assert!(fs::symlink_metadata(d.at("x")).unwrap().is_dir());
    }
}

#[tokio::test]
async fn a_new_file_in_a_directory_that_exists_is_the_bound_path() {
    for way in every_way() {
        let d = Dir::new();
        let binding = bind(&d.at("new.ts"));
        assert_eq!(new_file_mode_as(way, &binding), OwnedFsWriteMode::Bound);
        write_bound_as(way, &binding, "new").await.unwrap();
        assert_eq!(text(&d.at("new.ts")), "new");
    }
}

/// Runs `race` once, after the directory at `<descriptor>/<name>` was made and before it is opened.
#[cfg(target_os = "linux")]
fn after_mkdir(name: &'static str, race: impl FnOnce() + Send + 'static) -> faults::Guard {
    let race = std::sync::Mutex::new(Some(race));
    faults::on(move |call| {
        let descriptor = call.path.strip_prefix("/proc/self/fd/")?.strip_suffix(name)?;
        let numbered = descriptor
            .strip_suffix('/')
            .is_some_and(|fd| fd.bytes().all(|byte| byte.is_ascii_digit()));
        if call.syscall == "open"
            && numbered
            && let Some(race) = race.lock().unwrap().take()
        {
            race();
        }
        None
    })
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn refuses_as_an_unknown_effect_a_deeper_directory_that_appeared_after_one_was_made() {
    let d = Dir::new();
    let binding = bind(&d.at("deeper-1/y/new"));
    let theirs = d.at("deeper-1/y");
    let _race = after_mkdir("deeper-1", {
        let theirs = theirs.clone();
        move || fs::create_dir(theirs).unwrap()
    });
    let error = write_compatibility(&binding, "new").await.unwrap_err();
    assert!(effect_unknown(&error));
    assert_eq!(
        error.message(),
        "a directory appeared before the file was created, after a directory was made for it"
    );
    assert!(names(&theirs).is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn follows_no_link_put_in_place_of_a_directory_it_just_made() {
    let d = Dir::new();
    let elsewhere = d.dir("elsewhere");
    let binding = bind(&d.at("linked-2/new"));
    let _race = after_mkdir("linked-2", {
        let (made, moved, elsewhere) = (d.at("linked-2"), d.at("made"), elsewhere.clone());
        move || {
            fs::rename(&made, moved).unwrap();
            link(&elsewhere, &made);
        }
    });
    let error = write_compatibility(&binding, "new").await.unwrap_err();
    assert!(effect_unknown(&error));
    assert_eq!(
        error.message(),
        "a directory made for the file could not be opened through the directory above it"
    );
    assert!(names(&elsewhere).is_empty());
    assert!(names(&d.at("made")).is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn keeps_to_the_checked_directory_when_it_is_renamed_away_after_a_directory_was_made() {
    let d = Dir::new();
    let under = d.dir("under");
    let binding = bind(&d.at("under/kept-3/new"));
    let _race = after_mkdir("kept-3", {
        let (under, moved) = (under.clone(), d.at("moved"));
        move || {
            // The checked anchor is renamed away and an empty directory takes its name: the work
            // continues through the open descriptors, inside the directory that was checked.
            fs::rename(&under, moved).unwrap();
            fs::create_dir(&under).unwrap();
        }
    });
    write_compatibility(&binding, "new").await.unwrap();
    assert!(names(&under).is_empty());
    assert_eq!(text(&d.at("moved/kept-3/new")), "new");
}

/// What a caller that goes away leaves behind is a finished write, as a promise nobody awaits does.
#[tokio::test]
async fn goes_on_to_its_end_when_the_caller_stops_waiting() {
    let d = Dir::new();
    let file = d.at("x/left-behind");
    let binding = bind(&file);
    let polled = Cell::new(false);
    {
        let mut write = std::pin::pin!(write_compatibility(&binding, "all of it"));
        std::future::poll_fn(|cx| {
            let _ = write.as_mut().poll(cx);
            polled.set(true);
            std::task::Poll::Ready(())
        })
        .await;
    }
    assert!(polled.get());
    while !there(&file) || text(&file) != "all of it" {
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

#[test]
fn maps_each_native_answer_to_what_it_says_about_the_effect() {
    assert!(native_outcome(Native::Created).is_ok());
    assert!(was_not_dispatched(native_outcome(Native::NotDispatched(
        "a file appeared before it was created"
    ))));
    let error = native_outcome(Native::NoEffect("the directory could not be opened")).unwrap_err();
    assert!(error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some());
    assert_eq!(error.message(), "the directory could not be opened");
    assert!(effect_unknown(
        &native_outcome(Native::EffectUnknown("the write stopped")).unwrap_err()
    ));
}

#[tokio::test]
async fn a_native_call_that_refuses_its_arguments_is_failed_without_effect() {
    let d = Dir::new();
    // More than the 255 bytes the native call takes for a name.
    let binding = bind(&d.at(&"n".repeat(200)));
    let binding = OwnedFsBinding {
        io: format!("{}{}", binding.io, "n".repeat(100)),
        ..binding
    };
    let error = write_bound_as(NewFiles::Native, &binding, "x").await.unwrap_err();
    assert!(error.downcast_ref::<OwnedFsFailedWithoutEffect>().is_some());
    assert_eq!(error.message(), "owned-fs: invalid arguments");
}
