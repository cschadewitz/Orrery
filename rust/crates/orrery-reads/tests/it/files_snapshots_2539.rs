//! The private folder whole copies of workspace files are kept in (#2539): `files/snapshots.rs`. From
//! packages/daemon/test/files-snapshots-2539.test.ts.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use futures_util::future::{join, join_all};
use orrery_base::{ErrorCode, FakeClock, Result};
use orrery_contracts::agents::WorkspacePieces as _;
use orrery_core::util::hash::sha256;
use orrery_reads::files::snapshots::{SnapshotOptions, Snapshots, workspace_copies_dir};
use orrery_sys::fs::sync::lstat;
use orrery_testkit::{local, until};
use pretty_assertions::{assert_eq, assert_ne};
use tempfile::TempDir;

struct Copies {
    root: TempDir,
    dir: PathBuf,
}

impl Copies {
    fn new() -> Self {
        let root = tempfile::Builder::new().prefix("orrery-copies-").tempdir().unwrap();
        let dir = root.path().join("cache").join("copies");
        Copies { root, dir }
    }

    fn open(&self) -> Snapshots {
        self.with(SnapshotOptions::default())
    }

    fn with(&self, options: SnapshotOptions) -> Snapshots {
        Snapshots::new(self.dir.to_str().unwrap(), options)
    }

    fn of(&self, max_bytes: u64) -> Snapshots {
        self.with(SnapshotOptions {
            max_bytes,
            ..SnapshotOptions::default()
        })
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn names(&self) -> Vec<String> {
        names(&self.dir)
    }

    fn on_disk(&self) -> u64 {
        let sizes = self.names().into_iter();
        // One may be renamed while the others are measured.
        sizes
            .map(|name| fs::symlink_metadata(self.at(&name)).map_or(0, |stats| stats.len()))
            .sum()
    }
}

/// What is in `dir`, in order.
fn names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).unwrap();
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort_unstable();
    names
}

fn sorted<const N: usize>(names: [&str; N]) -> Vec<String> {
    let mut names: Vec<String> = names.map(str::to_owned).to_vec();
    names.sort_unstable();
    names
}

async fn keep(copies: &Snapshots, pieces: &[&str]) -> Result<String> {
    let staged = copies.stage().await?;
    for piece in pieces {
        staged.write(piece.as_bytes()).await?;
    }
    staged.keep().await
}

/// The permission bits of `path`. Windows has none.
#[cfg(unix)]
#[track_caller]
fn assert_mode(path: &Path, expected: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(format!("{mode:o}"), format!("{expected:o}"), "{}", path.display());
}
#[cfg(not(unix))]
fn assert_mode(_: &Path, _: u32) {}

#[test]
fn are_kept_whole_under_their_hash_in_a_folder_and_in_files_only_this_account_may_open() {
    local(async {
        let folder = Copies::new();
        let copies = folder.open();
        let staged = copies.stage().await.unwrap();
        staged.write(b"one ").await.unwrap();
        let [name] = &folder.names()[..] else {
            panic!("{:?}", folder.names())
        };
        assert!(name.starts_with("staged-"), "{name}");
        assert_mode(&folder.dir, 0o700);
        assert_mode(&folder.at(name), 0o600);
        staged.write(b"two").await.unwrap();
        let hash = staged.keep().await.unwrap();
        assert_eq!(hash, sha256("one two"));
        assert_eq!(folder.names(), std::slice::from_ref(&hash));
        assert_mode(&folder.at(&hash), 0o600);
        assert_eq!(copies.read(&hash).await.unwrap(), b"one two");
        assert_eq!(copies.held_bytes(), 7);
        // The same bytes again are the same copy.
        assert_eq!(keep(&copies, &["one two"]).await.unwrap(), hash);
        assert_eq!(copies.held_bytes(), 7);
    });
}

#[test]
fn leave_nothing_of_one_that_was_started_again_or_given_up() {
    local(async {
        let folder = Copies::new();
        let copies = folder.open();
        let again = copies.stage().await.unwrap();
        again.write(b"a longer first try").await.unwrap();
        again.restart().await.unwrap();
        again.write(b"second").await.unwrap();
        let hash = again.keep().await.unwrap();
        assert_eq!(fs::read(folder.at(&hash)).unwrap(), b"second");
        let dropped = copies.stage().await.unwrap();
        dropped.write(b"never").await.unwrap();
        dropped.discard().await.unwrap();
        assert_eq!(folder.names(), [hash]);
        assert_eq!(copies.held_bytes(), 6);
    });
}

#[test]
fn go_when_the_next_daemon_starts_with_what_a_killed_one_was_writing_and_nothing_else_goes() {
    local(async {
        let folder = Copies::new();
        fs::create_dir_all(&folder.dir).unwrap();
        let old = sha256("left behind");
        let inert = "staged-00000000-0000-4000-8000-000000000000";
        let (backup, upper) = (format!("{old}.bak"), old.to_uppercase());
        // On a disk that knows no capitals the last one is the first one's own name.
        let others = match cfg!(target_os = "linux") {
            true => vec!["notes.txt", "staged-by-someone", &backup, &upper],
            false => vec!["notes.txt", "staged-by-someone", &backup],
        };
        for name in [&[old.as_str(), inert], &others[..]].concat() {
            fs::write(folder.at(name), "left behind").unwrap();
        }
        let a_folder = sha256("a folder");
        fs::create_dir(folder.at(&a_folder)).unwrap();
        let aimed_at = folder.root.path().join("aimed-at");
        fs::write(&aimed_at, "kept").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&aimed_at, folder.at(&sha256("a link"))).unwrap();
        let copies = folder.open();
        // Before anything is written, also when nobody asked for it.
        let hash = keep(&copies, &["new"]).await.unwrap();
        let mut left = others.clone();
        left.extend([a_folder.as_str(), &hash]);
        left.sort_unstable();
        assert_eq!(folder.names(), left);
        assert_eq!(fs::read(&aimed_at).unwrap(), b"kept");
        assert!(!copies.has(&old));
        // Once: a staging file that turns up while it runs is another daemon's.
        fs::write(folder.at(inert), "of another").unwrap();
        copies.empty().await;
        keep(&copies, &["newer"]).await.unwrap();
        assert_eq!(fs::read(folder.at(inert)).unwrap(), b"of another");
    });
}

#[cfg(unix)]
#[test]
fn are_not_written_through_a_link_and_a_folder_others_could_enter_is_closed_to_them_first() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    local(async {
        let folder = Copies::new();
        let elsewhere = folder.root.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::create_dir(folder.dir.parent().unwrap()).unwrap();
        fs::write(elsewhere.join(sha256("x")), "x").unwrap();
        symlink(&elsewhere, &folder.dir).unwrap();
        let refused = folder.open().stage().await.err().unwrap();
        assert!(refused.is(ErrorCode::Internal), "{refused:?}");
        assert_eq!(names(&elsewhere), [sha256("x")]);

        let open = folder.root.path().join("open");
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
        let copies = Snapshots::new(open.to_str().unwrap(), SnapshotOptions::default());
        keep(&copies, &["x"]).await.unwrap();
        assert_mode(&open, 0o700);
    });
}

#[test]
fn make_room_by_letting_the_least_recently_used_go() {
    local(async {
        let folder = Copies::new();
        let copies = folder.of(10);
        let a = keep(&copies, &["aaaa"]).await.unwrap();
        let b = keep(&copies, &["bbbb"]).await.unwrap();
        copies.read(&a).await.unwrap();
        let c = keep(&copies, &["cccc"]).await.unwrap();
        assert_eq!([&a, &b, &c].map(|hash| copies.has(hash)), [true, false, true]);
        assert_eq!(folder.names(), sorted([&a, &c]));
        assert_eq!(copies.read(&b).await, None);
        // Nothing is left to let go: what is being written fills it.
        let first = copies.stage().await.unwrap();
        first.write(b"12345678").await.unwrap();
        let second = copies.stage().await.unwrap();
        let refused = second.write(b"123").await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        second.discard().await.unwrap();
        first.discard().await.unwrap();
        assert_eq!(copies.held_bytes(), 0);
        assert!(folder.names().is_empty());
    });
}

#[test]
fn never_fill_more_than_they_may_however_many_are_written_at_once() {
    local(async {
        let folder = Copies::new();
        let copies = folder.of(100);
        // Two that are kept, and room for one more piece without letting them go.
        let old = [
            keep(&copies, &["a".repeat(30).as_str()]).await.unwrap(),
            keep(&copies, &["b".repeat(30).as_str()]).await.unwrap(),
        ];
        let mut staged = Vec::new();
        for _ in 0..8 {
            staged.push(copies.stage().await.unwrap());
        }
        let most = Cell::new(0);
        let writes = staged.iter().zip(0_u8..).map(async |(one, i)| {
            one.write(&[i; 40]).await?;
            most.set(most.get().max(copies.held_bytes()).max(folder.on_disk()));
            Ok(())
        });
        let written: Vec<Result<()>> = join_all(writes).await;
        assert_eq!(written.iter().filter(|one| one.is_ok()).count(), 2);
        for refused in written.iter().filter_map(|one| one.as_ref().err()) {
            assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        }
        assert!(most.get() <= 100, "{}", most.get());
        assert_eq!(old.map(|hash| copies.has(&hash)), [false, false]);
        assert_eq!([copies.held_bytes(), folder.on_disk()], [80, 80]);

        // What is given up, started again or could not be written is free for the next one.
        let (first, second, others) = (&staged[0], &staged[1], &staged[2..]);
        let refused = others[0].write(&[0; 40]).await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState), "{refused:?}");
        first.restart().await.unwrap();
        others[0].write(&[9; 40]).await.unwrap();
        second.discard().await.unwrap();
        others[1].write(&[9; 40]).await.unwrap();
        assert_eq!([copies.held_bytes(), folder.on_disk()], [80, 80]);
        // Kept at once, and of the same bytes: one copy, counted once.
        let (one, other) = tokio::join!(others[0].keep(), others[1].keep());
        let one = one.unwrap();
        assert_eq!(one, other.unwrap());
        assert_eq!([copies.held_bytes(), folder.on_disk()], [40, 40]);
        for rest in std::iter::once(first).chain(&others[2..]) {
            rest.discard().await.unwrap();
        }
        // Given up twice, or after it was kept, changes nothing.
        first.discard().await.unwrap();
        others[0].discard().await.unwrap();
        assert_eq!(copies.held_bytes(), 40);
        assert_eq!(folder.names(), [one]);
    });
}

#[test]
fn give_their_room_back_when_they_could_not_be_put_in_their_place() {
    local(async {
        let folder = Copies::new();
        let copies = folder.of(10);
        let bytes = "12345678";
        // A folder that is in the way of the copy.
        fs::create_dir_all(folder.at(&sha256(bytes)).join("in-the-way")).unwrap();
        keep(&copies, &[bytes]).await.unwrap_err();
        assert_eq!(copies.held_bytes(), 0);
        assert_eq!(folder.names(), [sha256(bytes)]);
        let kept = keep(&copies, &["1234567890"]).await.unwrap();
        assert!(copies.has(&kept));
    });
}

/// The clock decides what has gone unread for too long, and only then is it removed: the timer runs on
/// real time, so it wakes here with the clock where the test put it.
#[test]
fn go_when_nobody_has_read_them_for_a_while() {
    local(async {
        let folder = Copies::new();
        let clock = FakeClock::new();
        let copies = folder.with(SnapshotOptions {
            idle_ms: 100,
            clock: Rc::new(clock.clone()),
            ..SnapshotOptions::default()
        });
        let a = keep(&copies, &["a"]).await.unwrap();
        let b = keep(&copies, &["b"]).await.unwrap();
        clock.advance(60);
        copies.read(&a).await.unwrap();
        clock.advance(60);
        // Also before it is removed.
        assert_eq!([&a, &b].map(|hash| copies.has(hash)), [true, false]);
        // It counts until it is off the disk, so its room is given back a moment later.
        until(|| folder.names() == [a.as_str()] && copies.held_bytes() == 1).await;
        assert_eq!([&a, &b].map(|hash| copies.has(hash)), [true, false]);
    });
}

#[test]
fn go_sooner_when_there_is_a_newer_version_of_their_file_unless_they_are_kept_anew() {
    local(async {
        let folder = Copies::new();
        let clock = FakeClock::new();
        let copies = folder.with(SnapshotOptions {
            idle_ms: 1_000,
            old_idle_ms: 100,
            clock: Rc::new(clock.clone()),
            ..SnapshotOptions::default()
        });
        let a = keep(&copies, &["a"]).await.unwrap();
        let b = keep(&copies, &["b"]).await.unwrap();
        let c = keep(&copies, &["c"]).await.unwrap();
        copies.old(&a);
        copies.old(&b);
        clock.advance(60);
        // Read meanwhile, from memory or from here: it goes that much later.
        assert!(copies.r#use(&b).await);
        keep(&copies, &["a"]).await.unwrap();
        clock.advance(60);
        assert_eq!([&a, &b, &c].map(|hash| copies.has(hash)), [true, true, true]);
        clock.advance(60);
        until(|| folder.names() == sorted([&a, &c]) && copies.held_bytes() == 2).await;
    });
}

#[test]
fn are_found_while_the_same_bytes_are_kept_again() {
    local(async {
        let folder = Copies::new();
        let copies = folder.open();
        let hash = keep(&copies, &["the same bytes"]).await.unwrap();
        for _ in 0..20 {
            let kept = Cell::new(false);
            let again = async {
                keep(&copies, &["the same bytes"]).await.unwrap();
                kept.set(true);
            };
            let uses = async {
                while !kept.get() {
                    assert!(copies.r#use(&hash).await);
                }
            };
            join(again, uses).await;
        }
    });
}

#[test]
fn are_left_in_place_when_the_same_bytes_are_kept_again_as_somebody_may_have_them_open() {
    local(async {
        let folder = Copies::new();
        let copies = folder.open();
        let hash = keep(&copies, &["the same bytes"]).await.unwrap();
        let ino = || lstat(folder.at(&hash)).unwrap().ino;
        let first = ino();
        assert_eq!(keep(&copies, &["the same bytes"]).await.unwrap(), hash);
        assert_eq!(ino(), first);
        assert_eq!(folder.names(), [hash.as_str()]);
        assert_eq!(copies.held_bytes(), 14);
        // Cut short meanwhile, it is replaced.
        fs::write(folder.at(&hash), "the same").unwrap();
        assert_eq!(keep(&copies, &["the same bytes"]).await.unwrap(), hash);
        assert_eq!(copies.read(&hash).await.as_deref(), Some(b"the same bytes".as_slice()));
        assert_eq!(copies.held_bytes(), 14);
    });
}

#[test]
fn are_not_given_when_they_are_not_what_they_were() {
    local(async {
        let folder = Copies::new();
        let copies = folder.open();
        let hash = keep(&copies, &["as it was"]).await.unwrap();
        fs::write(folder.at(&hash), "as it is!").unwrap();
        assert_eq!(copies.read(&hash).await, None);
        assert!(!copies.has(&hash));
    });
}

#[test]
fn live_in_the_accounts_cache_one_folder_for_each_store_outside_the_store() {
    let root = tempfile::tempdir().unwrap();
    let store = root.path().join(".orrery");
    let store = store.to_str().unwrap();
    let cache = root.path().join("cache");
    let own = workspace_copies_dir(store, cache.to_str()).unwrap();
    let named = cache.join("orrery").join("workspace-files").join(&sha256(store)[..32]);
    assert_eq!(Path::new(&own), named);
    assert_ne!(workspace_copies_dir(&format!("{store}2"), cache.to_str()).unwrap(), own);
    let home = PathBuf::from(orrery_sys::os::homedir().unwrap());
    for cache in [None, Some(""), Some("relative")] {
        let dir = workspace_copies_dir(store, cache).unwrap();
        assert!(Path::new(&dir).starts_with(home.join(".cache").join("orrery")), "{dir}");
    }
}
