//! The daemon's side of packages/protocol/test/update-window.test.ts, on real loopback slots.

use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Mutex;

use orrery_sys::crypto::random_uuid;
use orrery_sys::fs::faults;
use orrery_testkit::{TempWorkspace, local};

use super::*;

pub(crate) struct Fixture {
    dir: TempWorkspace,
    control: String,
    pub(crate) data: Vec<String>,
}

fn directory(at: &Path) -> String {
    sync::mkdir_mode(at, 0o700).unwrap();
    at.to_str().unwrap().to_owned()
}

/// Ports that a fixture of this process has.
static CHOSEN: Mutex<BTreeSet<u16>> = Mutex::new(BTreeSet::new());

/// The ports the kernel gives to outgoing connections, which any process may hold for a moment.
fn autobind_range() -> RangeInclusive<u16> {
    let range = sync::read_text("/proc/sys/net/ipv4/ip_local_port_range").unwrap_or_default();
    let mut ends = range.split_whitespace().filter_map(|end| end.parse().ok());
    match (ends.next(), ends.next()) {
        (Some(low), Some(high)) => low..=high,
        _ => 32768..=65535,
    }
}

/// A new directory whose slots nobody holds or may come to hold. Production derives a slot's port
/// from the directory's identity, so one that collides is put aside for another.
async fn free_directory(at: &Path) -> String {
    for _ in 0..256 {
        let path = directory(at);
        let identity = fence_directory(&path).unwrap();
        let ports: Vec<_> = (0..SLOTS).map(|slot| port(&identity, slot).unwrap()).collect();
        let mut free = !ports.iter().any(|port| autobind_range().contains(port));
        for port in &ports {
            free = free && listen(*port).await.is_ok();
        }
        if free && ports.iter().all(|port| CHOSEN.lock().unwrap().insert(*port)) {
            return path;
        }
        // Kept beside, so that its inode does not come straight back.
        sync::rename(at, at.with_extension(random_uuid())).unwrap();
    }
    panic!("no directory with free slots");
}

fn publish(control: &str, identity: &FenceDirectory, state: &UpdateWindowState) {
    write(&path::join(&[control, "window.json"]), state).unwrap();
    for root in &state.roots {
        write(&guard(&root.path), &anchor_of(&state.id, root, identity)).unwrap();
    }
    let enrollment = Enrollment {
        id: state.id.clone(),
        roots: state.roots.clone(),
        control: identity.clone(),
    };
    write(&path::join(&[control, "enrolled.json"]), &enrollment).unwrap();
}

impl Fixture {
    /// What `provisionUpdateWindow` leaves: an open window over `count` roots.
    pub(crate) async fn new(count: usize) -> Fixture {
        let dir = TempWorkspace::new();
        let control = free_directory(&dir.path().join("control")).await;
        let mut data = Vec::new();
        for index in 0..count {
            data.push(free_directory(&dir.path().join(format!("data-{index}"))).await);
        }
        let identity = fence_directory(&control).unwrap();
        let roots: Vec<_> = data.iter().map(|root| fence_directory(root).unwrap()).collect();
        let state = UpdateWindowState::new(random_uuid(), roots, Phase::Open);
        publish(&control, &identity, &state);
        Fixture { dir, control, data }
    }

    /// Another window takes the place of this one.
    pub(crate) fn replace(&self, id: &str) {
        let state = UpdateWindowState {
            id: id.to_owned(),
            ..state(&self.control).unwrap()
        };
        publish(&self.control, &fence_directory(&self.control).unwrap(), &state);
    }

    fn window(&self) -> String {
        path::join(&[&self.control, "window.json"])
    }

    fn set(&self, change: impl FnOnce(&mut UpdateWindowState)) {
        let mut state = state(&self.control).unwrap();
        change(&mut state);
        write(&self.window(), &state).unwrap();
    }
}

/// Whether a folder can be entered or enrolled on this machine. A Mac may keep it on a disk that is not its own.
pub(crate) fn takes_folders() -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let dir = TempWorkspace::new();
    let refused = assert_fence_volume(dir.path().to_str().unwrap()).err();
    if let Some(refused) = &refused {
        eprintln!("skipped: {refused}");
    }
    refused.is_none()
}

async fn enter(root: &str) -> Result<UpdateWriterLease> {
    enter_update_writer(root, None).await.map(Option::unwrap)
}

#[test]
fn admission_closes_before_existing_writers_finish() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(2).await;
        let lease = enter(&f.data[0]).await.unwrap();
        assert!(update_admission_open(&f.data[0]));
        for (phase, existing) in [
            (Phase::Draining, true),
            (Phase::Deferring, true),
            (Phase::Stopping, false),
            (Phase::Closed, false),
        ] {
            f.set(|state| state.phase = phase);
            assert!(!update_admission_open(&f.data[0]));
            assert_eq!(update_existing_work_allowed(&f.data[0]), existing, "{phase:?}");
            assert!(lease.check());
            assert!(enter(&f.data[1]).await.is_err());
        }
    });
}

#[test]
fn a_replacement_enters_only_with_its_own_launch() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let launch = UpdateLaunch {
            attempt: random_uuid(),
            token: "token".into(),
        };
        f.set(|state| {
            state.phase = Phase::Migrating;
            state.attempt = Some(launch.attempt.clone());
            state.launch_hash = Some(fence_hash("token"));
        });
        let root = &f.data[0];
        let wrong = [
            UpdateLaunch {
                token: "other".into(),
                ..launch.clone()
            },
            UpdateLaunch {
                attempt: random_uuid(),
                ..launch.clone()
            },
        ];
        assert!(enter(root).await.is_err());
        for wrong in &wrong {
            assert!(enter_update_writer(root, Some(wrong)).await.is_err());
        }
        let lease = enter_update_writer(root, Some(&launch)).await.unwrap().unwrap();
        f.set(|state| state.phase = Phase::Validating);
        assert!(lease.check());
        f.set(|state| state.phase = Phase::Validated);
        assert!(!lease.check());
    });
}

#[test]
fn finds_every_enrolled_root_above_a_path() {
    local(async {
        let f = Fixture::new(2).await;
        let (one, two) = (&f.data[0], &f.data[1]);
        let below = path::join(&[two, "deep/store"]);
        let roots = configured_update_writer_roots(&[&below, one, one]).unwrap();
        assert_eq!(roots, [one.clone(), two.clone()]);
        let outside = f.dir.path().to_str().unwrap();
        assert_eq!(configured_update_writer_roots(&[outside]).unwrap(), [""; 0]);
        assert!(enter_update_writer(outside, None).await.unwrap().is_none());
    });
}

#[test]
fn refuses_unsafe_torn_and_changed_records() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let root = &f.data[0];
        let lease = enter(root).await.unwrap();
        let good = sync::read_text(f.window()).unwrap();
        let window = f.window();
        let refused = |what: &str| {
            assert!(!update_admission_open(root), "{what}");
            assert!(!lease.check(), "{what}");
        };
        for torn in ["", "{", &good.replace("\"open\"", "\"other\"")] {
            sync::write_file(&window, torn).unwrap();
            refused(torn);
        }
        sync::write_file(&window, &good).unwrap();
        assert!(lease.check());

        sync::chmod(&window, 0o644).unwrap();
        refused("a record others may read");
        sync::chmod(&window, 0o600).unwrap();

        let temporary = format!("{window}.tmp");
        sync::write_file(&temporary, "").unwrap();
        refused("an unfinished publication");
        sync::unlink(&temporary).unwrap();

        let other = path::join(&[&f.control, "other"]);
        sync::link(&window, &other).unwrap();
        refused("a second name");
        sync::unlink(&other).unwrap();
        assert!(lease.check());

        sync::rename(root, format!("{root}-moved")).unwrap();
        refused("a root that moved");
        assert!(enter_update_writer(root, None).await.unwrap().is_none());
    });
}

#[test]
fn a_root_has_eight_slots_and_a_dropped_lease_gives_its_own_back() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let root = &f.data[0];
        let mut leases = Vec::new();
        for _ in 0..SLOTS {
            leases.push(enter(root).await.unwrap());
        }
        assert_eq!(
            enter(root).await.err().unwrap().message(),
            "Protected update window unavailable"
        );
        leases.pop();
        assert!(enter(root).await.unwrap().check());
        assert!(leases.iter().all(UpdateWriterLease::check));
    });
}

#[test]
fn enrolls_new_roots_and_leaves_the_others_as_they_were() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let app = enter(&f.data[0]).await.unwrap();
        let original = sync::read_file(guard(&f.data[0])).unwrap();
        let next = free_directory(&f.dir.path().join("new-config")).await;
        let store = path::join(&[&next, "future-store"]);
        let state = enroll_update_window_roots(&f.control, &[&next, &store]).await.unwrap();
        let paths: Vec<_> = state.roots.iter().map(|root| root.path.clone()).collect();
        assert_eq!(paths, [f.data[0].clone(), next.clone()]);
        assert!(app.check());
        assert_eq!(sync::read_file(guard(&f.data[0])).unwrap(), original);
        assert!(enter(&next).await.unwrap().check());
        // Enrolled again, it changes nothing.
        assert_eq!(enroll_update_window_roots(&f.control, &[&next]).await.unwrap(), state);
    });
}

#[test]
fn waits_for_a_port_that_is_in_use_for_a_moment() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let next = free_directory(&f.dir.path().join("new-config")).await;
        let identity = fence_directory(&next).unwrap();
        let original = sync::read_file(f.window()).unwrap();
        // It stays in use: refused, and nothing is published.
        let busy = hold(&identity, 7).await.unwrap();
        let refused = enroll_update_window_roots(&f.control, &[&next]).await.unwrap_err();
        assert!(refused.is_errno("EADDRINUSE"), "{}", refused.message());
        assert_eq!(sync::read_file(f.window()).unwrap(), original);
        assert!(!sync::exists(guard(&next)));
        // The control folder's first port is the enrollment's own lock.
        let lock = hold(&fence_directory(&f.control).unwrap(), 0).await.unwrap();
        let freed = async {
            sleep(Duration::from_millis(200)).await;
            drop(lock);
            sleep(Duration::from_millis(200)).await;
            drop(busy);
        };
        let requested = [next.as_str()];
        let (enrolled, ()) = tokio::join!(enroll_update_window_roots(&f.control, &requested), freed);
        assert_eq!(enrolled.unwrap().roots.len(), 2);
        assert!(enter(&next).await.unwrap().check());
    });
}

#[test]
fn leaves_a_root_to_the_window_that_enrolled_it_during_the_wait() {
    if !takes_folders() {
        return;
    }
    local(async {
        let (f, other) = (Fixture::new(1).await, Fixture::new(1).await);
        let next = free_directory(&f.dir.path().join("new-config")).await;
        let identity = fence_directory(&next).unwrap();
        let theirs = anchor_of(
            &state(&other.control).unwrap().id,
            &identity,
            &fence_directory(&other.control).unwrap(),
        );
        let busy = hold(&identity, 0).await.unwrap();
        let taken = async {
            sleep(Duration::from_millis(200)).await;
            write(&guard(&next), &theirs).unwrap();
            drop(busy);
        };
        let requested = [next.as_str()];
        let (enrolled, ()) = tokio::join!(enroll_update_window_roots(&f.control, &requested), taken);
        assert!(enrolled.is_err());
        assert!(holds(&guard(&next), &theirs).unwrap());
        assert_eq!(state(&f.control).unwrap().roots.len(), 1);
    });
}

#[test]
fn enrolls_nothing_into_a_closed_window_or_under_a_broader_root() {
    local(async {
        let f = Fixture::new(1).await;
        let next = free_directory(&f.dir.path().join("new-config")).await;
        let original = sync::read_file(f.window()).unwrap();
        let base = f.dir.path().to_str().unwrap();
        assert!(enroll_update_window_roots(&f.control, &[base]).await.is_err());
        assert_eq!(sync::read_file(f.window()).unwrap(), original);
        f.set(|state| state.phase = Phase::Draining);
        assert!(enroll_update_window_roots(&f.control, &[&next]).await.is_err());
        assert!(!sync::exists(guard(&next)));
    });
}

#[test]
fn a_torn_enrollment_refuses_work_and_keeps_the_first_anchor() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let app = enter(&f.data[0]).await.unwrap();
        let next = free_directory(&f.dir.path().join("new-config")).await;
        let original = sync::read_file(guard(&f.data[0])).unwrap();
        let temporary = format!("{}.tmp", f.window());
        let lost = faults::on(move |call| {
            (call.syscall == "fsync" && call.path == temporary).then(|| NodeError::of("EIO", "fsync"))
        });
        assert!(enroll_update_window_roots(&f.control, &[&next]).await.is_err());
        drop(lost);
        assert!(!app.check());
        assert!(!update_admission_open(&f.data[0]));
        assert!(inspect_update_window_roots(&f.control).is_err());
        assert_eq!(sync::read_file(guard(&f.data[0])).unwrap(), original);
    });
}

#[test]
fn a_writer_leaves_its_own_first_run_port_free() {
    if !takes_folders() {
        return;
    }
    local(async {
        let f = Fixture::new(1).await;
        let real = fence_directory(&f.data[0]).unwrap();
        // Real directories meet this about once in 40,000: only the name is searched. The machine is asked
        // who it is once, because a Mac runs two programs to say so.
        let (kernel_domain, autobind) = (fence_boot().unwrap().kernel_domain, autobind_range());
        let mut shared = None;
        for n in 0..5_000_000 {
            let identity = FenceDirectory {
                path: format!("{}-{n}", f.data[0]),
                ..real.clone()
            };
            let first_run = fence_port(&identity);
            if autobind.contains(&first_run) || port_in(&kernel_domain, &identity, 0).unwrap() != first_run {
                continue;
            }
            if listen(first_run).await.is_ok() && CHOSEN.lock().unwrap().insert(first_run) {
                shared = Some(identity);
                break;
            }
        }
        let shared = shared.expect("a name whose ports overlap");
        sync::unlink(guard(&f.data[0])).unwrap();
        sync::rename(&f.data[0], &shared.path).unwrap();
        let state = UpdateWindowState::new(random_uuid(), vec![shared.clone()], Phase::Open);
        publish(&f.control, &fence_directory(&f.control).unwrap(), &state);
        // Without first-run records no fence needs the port, so the first slot is taken as ever.
        drop(enter(&shared.path).await.unwrap());
        assert_eq!(slots_for(&shared, &state.roots).unwrap()[0], 0);
        directory(&Path::new(&shared.path).join(".orrery-first-run-ownership"));
        assert_eq!(slots_for(&shared, &state.roots).unwrap(), [1, 2, 3, 4, 5, 6, 7, 0]);
        let lease = enter(&shared.path).await.unwrap();
        assert!(lease.check());
        assert!(listen(fence_port(&shared)).await.is_ok());
        drop(lease);
        // One launch admits one replacement, though more than its slot is free.
        let launch = UpdateLaunch {
            attempt: random_uuid(),
            token: "token".into(),
        };
        f.set(|state| {
            state.phase = Phase::Migrating;
            state.attempt = Some(launch.attempt.clone());
            state.launch_hash = Some(fence_hash("token"));
        });
        let _only = enter_update_writer(&shared.path, Some(&launch)).await.unwrap().unwrap();
        assert!(enter_update_writer(&shared.path, Some(&launch)).await.is_err());
        assert!(listen(fence_port(&shared)).await.is_ok());
    });
}
