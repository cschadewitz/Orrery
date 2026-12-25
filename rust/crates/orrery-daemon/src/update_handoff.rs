//! The updater's ownership of a desktop store, carried across an app update into the first start of
//! the new app (#897), from packages/protocol/src/update-handoff.ts.
//!
//! Before the Windows updater launches the installer it has closed admission on the bundled daemon,
//! drained it, stopped it and observed that exact child exit. It then writes a record into the store,
//! bound to the exact store and workspace directories, to the journal claim of the daemon it stopped,
//! and to the version being installed.
//!
//! The record grants nothing by itself. This daemon may carry the store forward only when it also
//! holds the first-run writer fence ([`FirstRunWriterHold`]) and its own claim directly follows the
//! one the record names: that proves no other reservation, and so no other participating writer,
//! opened the store between the update stop and this start.
//!
//! Each record lives at a path named by the claim it passes ownership from, and the updater publishes
//! it without replacing anything. Before converting, the daemon moves the record onto its own claim
//! (bounded by [`HANDOFF_ATTEMPTS`]), so a carryover interrupted by a crash is retried by the next
//! start under the same proof. A finished or refused carryover removes the record. Only a writer that
//! holds the fence ever replaces or removes a record, and only the one for its own claim or the claim
//! it follows ([`spend_update_handoff`]).

use orrery_base::{OrreryError, Result, node_path as path};
use orrery_js::{date, json};
use orrery_protocol::first_run_fence::{FirstRunWriterHold, fence_read};
use orrery_protocol::generated::update_handoff::{HANDOFF_ATTEMPTS, UPDATE_HANDOFF_FILE, UpdateHandoff};
use orrery_schema::Parse as _;
use orrery_sys::crypto::random_uuid;
use orrery_sys::fs::{OpenFlags, sync};

/// The record passing ownership from `claim_hash`.
fn handoff_path(store_dir: &str, claim_hash: &str) -> String {
    path::join(&[store_dir, &format!("{UPDATE_HANDOFF_FILE}.{claim_hash}")])
}

fn sync_directory(path: &str) -> Result<()> {
    if cfg!(windows) {
        return Ok(());
    }
    let flags = OpenFlags::RDONLY | OpenFlags::DIRECTORY | OpenFlags::NOFOLLOW;
    let directory = sync::open(path, flags)?;
    directory.sync()?;
    Ok(directory.close()?)
}

/// A fenced writer's durable replace of the record for `value.claim_hash` (its own claim, when it
/// moves a handoff onto itself).
fn write_update_handoff(store_dir: &str, value: &UpdateHandoff) -> Result<()> {
    let temporary = path::join(&[store_dir, &format!("{UPDATE_HANDOFF_FILE}.{}.tmp", random_uuid())]);
    let file = sync::open_mode(
        &temporary,
        OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL,
        0o600,
    )?;
    file.write_all((json::stringify(value) + "\n").as_bytes())?;
    file.sync()?;
    file.close()?;
    if let Err(error) = sync::rename(&temporary, handoff_path(store_dir, &value.claim_hash)) {
        // What cannot be removed is left for the next writer: never read, never trusted.
        _ = sync::unlink(&temporary);
        return Err(error.into());
    }
    sync_directory(store_dir)
}

/// The record passing ownership from `claim_hash`, or `None` when there is none; a damaged,
/// linked or foreign-owned record, or one naming another claim than its path, is never trusted.
fn read_update_handoff(store_dir: &str, claim_hash: &str) -> Result<Option<UpdateHandoff>> {
    let path = handoff_path(store_dir, claim_hash);
    let info = match sync::lstat(&path) {
        Ok(info) => info,
        Err(error) if error.is("ENOENT") => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // fence_read verifies the owner, a single link and (on Windows) an owner-only ACL; on POSIX the
    // record must also be owner-only.
    if cfg!(unix) && info.mode & 0o077 != 0 {
        return Ok(None);
    }
    let read = || -> Result<UpdateHandoff> {
        let value = json::parse(&fence_read(&path, 4096)?).map_err(OrreryError::foreign)?;
        UpdateHandoff::parse(&value).map_err(OrreryError::foreign)
    };
    Ok(read().ok().filter(|handoff| handoff.claim_hash == claim_hash))
}

fn remove_update_handoff(store_dir: &str, claim_hash: &str) -> Result<()> {
    match sync::unlink(handoff_path(store_dir, claim_hash)) {
        Ok(()) => sync_directory(store_dir),
        Err(error) if error.is("ENOENT") => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Remove a handoff only under proof this writer owns it: only the records for this writer's own
/// claim and the claim it directly follows are considered, the fence holds, and the record on
/// disk satisfies `owns`, with the fence re-checked immediately before each unlink. Otherwise nothing
/// in the store is changed. Returns whether one was removed.
pub fn spend_update_handoff(hold: &FirstRunWriterHold, owns: impl Fn(&UpdateHandoff) -> bool) -> Result<bool> {
    let mut spent = false;
    for claim in [Some(&hold.claim_hash), hold.previous.as_ref()].into_iter().flatten() {
        if !hold.check() {
            continue;
        }
        let current = read_update_handoff(&hold.store_dir, claim)?;
        if !current.is_some_and(|current| owns(&current)) || !hold.check() {
            continue;
        }
        remove_update_handoff(&hold.store_dir, claim)?;
        spent = true;
    }
    Ok(spent)
}

/// A handoff for an update that kept the store format, once its daemon holds the store: one that
/// names this exact store and either the claim this writer directly follows (the stopped daemon's)
/// or this writer's own claim (an earlier start of this writer moved it). Anything else is left.
pub fn spend_same_format_handoff(hold: &FirstRunWriterHold) -> Result<bool> {
    spend_update_handoff(hold, |handoff| {
        handoff.store == hold.store
            && handoff.workspace == hold.workspace
            && (handoff.claim_hash == hold.claim_hash || Some(&handoff.claim_hash) == hold.previous.as_ref())
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffRefusal {
    None,
    NotFirstRun,
    FenceNotHeld,
    OtherStore,
    NotNextReservation,
    OtherVersion,
    AttemptsExhausted,
}

/// Whether this writer may carry its store forward automatically: it holds the first-run writer
/// fence for the exact store the handoff names, its claim directly follows the handoff's, and it
/// is the version the update installed. On success the handoff is moved onto this writer's own
/// claim before anything is copied, so a crash mid-carryover leaves the next start able to retry.
pub fn claim_update_handoff(
    hold: Option<&FirstRunWriterHold>,
    app_version: &str,
) -> Result<Result<UpdateHandoff, HandoffRefusal>> {
    let Some(hold) = hold else {
        return Ok(Err(HandoffRefusal::NotFirstRun));
    };
    // Only the record for the claim this writer directly follows can be its handoff.
    let Some(previous) = &hold.previous else {
        return Ok(Err(HandoffRefusal::NotNextReservation));
    };
    let Some(handoff) = read_update_handoff(&hold.store_dir, previous)? else {
        return Ok(Err(HandoffRefusal::None));
    };
    let refusal = if !hold.check() {
        Some(HandoffRefusal::FenceNotHeld)
    } else if handoff.store != hold.store || handoff.workspace != hold.workspace {
        Some(HandoffRefusal::OtherStore)
    } else if handoff.to != app_version {
        Some(HandoffRefusal::OtherVersion)
    } else if handoff.attempts >= HANDOFF_ATTEMPTS {
        Some(HandoffRefusal::AttemptsExhausted)
    } else {
        None
    };
    if let Some(refusal) = refusal {
        return Ok(Err(refusal));
    }
    let moved = UpdateHandoff {
        reservation_id: hold.reservation_id.clone(),
        claim_hash: hold.claim_hash.clone(),
        attempts: handoff.attempts + 1,
        created_at: date::now_iso(),
        ..handoff
    };
    // Moved onto this writer's own claim first, then the record it came from is removed: a crash
    // in between leaves the moved record for the next start, and the old one inert.
    write_update_handoff(&hold.store_dir, &moved)?;
    if !hold.check() {
        return Ok(Err(HandoffRefusal::FenceNotHeld));
    }
    remove_update_handoff(&hold.store_dir, previous)?;
    if !hold.check() {
        return Ok(Err(HandoffRefusal::FenceNotHeld));
    }
    Ok(Ok(moved))
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use orrery_base::json;
    use orrery_protocol::generated::first_run_fence::FenceDirectory;
    use orrery_sys::crypto::sha256_hex;
    use tempfile::TempDir;

    use super::*;

    const WORKSPACE: &str = "/w";

    struct Fixture {
        dir: TempDir,
        handoff: UpdateHandoff,
        stopped: String,
    }

    fn directory(path: &str, ino: &str) -> FenceDirectory {
        FenceDirectory {
            path: path.into(),
            dev: "1".into(),
            ino: ino.into(),
            uid: "0".into(),
        }
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = TempDir::new().unwrap();
            let store = directory(dir.path().to_str().unwrap(), "11");
            let stopped = sha256_hex("stopped claim");
            let handoff = json!({
                "version": 1,
                "kind": "orca-update-handoff", // rename-keep: persisted name kept on purpose
                "reservationId": random_uuid(),
                "claimHash": stopped,
                "workspace": directory(WORKSPACE, "10"),
                "store": store,
                "from": "0.8.0",
                "to": "0.9.0",
                "drained": true,
                "attempts": 0,
                "createdAt": "2026-11-22T00:00:00.000Z",
            });
            Fixture {
                handoff: json::from_value(handoff).unwrap(),
                dir,
                stopped,
            }
        }

        fn store(&self) -> &str {
            self.dir.path().to_str().unwrap()
        }

        fn read(&self, claim: &str) -> Option<UpdateHandoff> {
            read_update_handoff(self.store(), claim).unwrap()
        }

        fn record(&self, claim: &str) -> String {
            handoff_path(self.store(), claim)
        }

        /// A writer whose claim follows `previous`.
        fn writer(&self, previous: Option<&str>) -> FirstRunWriterHold {
            FirstRunWriterHold {
                workspace: self.handoff.workspace.clone(),
                store: self.handoff.store.clone(),
                store_dir: self.store().into(),
                reservation_id: random_uuid(),
                claim_hash: sha256_hex(random_uuid()),
                previous: previous.map(str::to_owned),
                held: Rc::new(|| true),
            }
        }
    }

    #[test]
    fn only_the_next_writer_of_the_exact_store_at_the_installed_version_claims_it() {
        let f = Fixture::new();
        let claim = |hold: &FirstRunWriterHold, version| claim_update_handoff(Some(hold), version).unwrap().err();
        let next = f.writer(Some(&f.stopped));
        assert_eq!(
            claim_update_handoff(None, "0.9.0").unwrap(),
            Err(HandoffRefusal::NotFirstRun)
        );
        assert_eq!(claim(&next, "0.9.0"), Some(HandoffRefusal::None));
        write_update_handoff(f.store(), &f.handoff).unwrap();
        for (hold, refusal) in [
            (
                FirstRunWriterHold {
                    held: Rc::new(|| false),
                    ..next.clone()
                },
                HandoffRefusal::FenceNotHeld,
            ),
            (
                FirstRunWriterHold {
                    store: directory(f.store(), "99"),
                    ..next.clone()
                },
                HandoffRefusal::OtherStore,
            ),
            (
                FirstRunWriterHold {
                    workspace: directory(WORKSPACE, "98"),
                    ..next.clone()
                },
                HandoffRefusal::OtherStore,
            ),
            // A reservation in between breaks the chain: that writer follows another claim, for
            // which there is no record. A first-ever claim follows none.
            (f.writer(Some(&sha256_hex("someone else"))), HandoffRefusal::None),
            (f.writer(None), HandoffRefusal::NotNextReservation),
        ] {
            assert_eq!(claim(&hold, "0.9.0"), Some(refusal));
        }
        // The version the update did not install (an installer that never ran, then a restart).
        assert_eq!(claim(&next, "0.8.0"), Some(HandoffRefusal::OtherVersion));
        assert_eq!(f.read(&f.stopped).as_ref(), Some(&f.handoff));
    }

    #[test]
    fn moves_onto_the_claiming_writer_so_an_interrupted_carryover_retries_a_few_times() {
        let f = Fixture::new();
        write_update_handoff(f.store(), &f.handoff).unwrap();
        let mut previous = f.stopped.clone();
        for attempt in 1..=HANDOFF_ATTEMPTS {
            let hold = f.writer(Some(&previous));
            let moved = claim_update_handoff(Some(&hold), "0.9.0").unwrap().unwrap();
            assert_eq!((moved.attempts, &moved.claim_hash), (attempt, &hold.claim_hash));
            assert_eq!(f.read(&hold.claim_hash), Some(moved));
            // Moved, not copied: nothing following that claim can claim it again.
            assert_eq!(f.read(&previous), None);
            let late = f.writer(Some(&previous));
            assert_eq!(
                claim_update_handoff(Some(&late), "0.9.0").unwrap(),
                Err(HandoffRefusal::None)
            );
            previous = hold.claim_hash;
        }
        let last = f.writer(Some(&previous));
        assert_eq!(
            claim_update_handoff(Some(&last), "0.9.0").unwrap(),
            Err(HandoffRefusal::AttemptsExhausted)
        );
    }

    #[test]
    fn refuses_when_the_fence_is_lost_while_the_handoff_moves() {
        let f = Fixture::new();
        write_update_handoff(f.store(), &f.handoff).unwrap();
        let checks = Cell::new(0);
        let hold = FirstRunWriterHold {
            held: Rc::new(move || checks.replace(checks.get() + 1) == 0),
            ..f.writer(Some(&f.stopped))
        };
        assert_eq!(
            claim_update_handoff(Some(&hold), "0.9.0").unwrap(),
            Err(HandoffRefusal::FenceNotHeld)
        );
    }

    #[test]
    fn never_trusts_a_damaged_or_shared_record_or_one_for_another_claim() {
        let f = Fixture::new();
        let path = f.record(&f.stopped);
        let private = |text: String| {
            sync::write_file(&path, text).unwrap();
            sync::chmod(&path, 0o600).unwrap();
        };
        private("{not json".into());
        assert_eq!(f.read(&f.stopped), None);
        write_update_handoff(f.store(), &f.handoff).unwrap();
        sync::chmod(&path, 0o644).unwrap();
        assert_eq!(f.read(&f.stopped), None);
        private(json::stringify(&UpdateHandoff {
            claim_hash: sha256_hex("other claim"),
            ..f.handoff.clone()
        }));
        assert_eq!(f.read(&f.stopped), None);
        // Of the right type, but not what the stopped daemon writes.
        let undrained = json::stringify(&f.handoff).replace("\"drained\":true", "\"drained\":false");
        assert_ne!(undrained, json::stringify(&f.handoff));
        private(undrained);
        assert_eq!(f.read(&f.stopped), None);
        remove_update_handoff(f.store(), &f.stopped).unwrap();
        remove_update_handoff(f.store(), &f.stopped).unwrap();
        assert_eq!(sync::readdir(f.store()).unwrap(), [""; 0]);
    }

    #[test]
    fn spends_only_the_record_it_owns() {
        let f = Fixture::new();
        let newer = UpdateHandoff {
            claim_hash: sha256_hex("newer stopped claim"),
            to: "1.0.0".into(),
            ..f.handoff.clone()
        };
        write_update_handoff(f.store(), &newer).unwrap();
        write_update_handoff(f.store(), &f.handoff).unwrap();
        let next = f.writer(Some(&newer.claim_hash));
        assert_eq!(claim_update_handoff(Some(&next), "1.0.0").unwrap().unwrap().to, "1.0.0");
        assert!(!spend_update_handoff(&next, |_| false).unwrap());
        assert!(spend_same_format_handoff(&next).unwrap());
        assert!(!spend_same_format_handoff(&next).unwrap());
        // The stale record is inert for it, and not its to spend.
        assert_eq!(f.read(&f.stopped).as_ref(), Some(&f.handoff));
    }
}
