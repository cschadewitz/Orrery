//! One enrollment per remote at a time.

use orrery_base::{Clock, ErrorCode, OrreryError, Result, SystemClock, json, node_path};
use orrery_js::json::{parse, stringify};
use orrery_sys::fs::{OpenFlags, RmOptions, sync as fs};
use orrery_sys::{crypto, os, process};

use super::files::{ensure_dir, write_new};

/// Whether an enrollment of this remote is under way: its lock is held by a live process (or by one this
/// host cannot judge). Delegation does not start new work while it is, so nothing new binds the generation
/// the enrollment may replace. `file` is the delegation record, whose lock every purpose's enrollment
/// takes.
pub fn enrollment_in_progress(file: &str) -> bool {
    fs::read_text(format!("{file}.lock")).is_ok_and(|text| !dead_owner(&text))
}

/// Whether a lock names a process on this host that no longer runs.
fn dead_owner(text: &str) -> bool {
    let Ok(owner) = parse(text) else { return false };
    let (Some(pid), Some(host)) = (owner["pid"].as_i64(), owner["host"].as_str()) else {
        return false;
    };
    let Ok(pid) = i32::try_from(pid) else { return false };
    host == os::hostname()
        && u32::try_from(pid) != Ok(process::pid())
        && process::kill(pid, 0).is_err_and(|error| error.is("ESRCH"))
}

/// The lock beside the delegation record, `<record>.lock`. Dropping it releases it, if it is still this
/// owner's.
pub struct EnrollmentLock {
    file: String,
    owner: String,
}

impl EnrollmentLock {
    /// Created exclusively, and only ever removed by its owner. A lock left by a process on this host that
    /// no longer runs is taken over through a claim file named by that lock's exact contents, which only
    /// one contender can create: only the claimant removes the dead lock, and every other contender only
    /// ever creates one, so no live lock is removed by anyone else.
    pub fn take(record: &str, remote_id: &str, durable: bool) -> Result<Self> {
        // Before anything can be issued, the directory chain the journal lives in is itself durable.
        ensure_dir(node_path::dirname(record), durable)?;
        let lock = EnrollmentLock {
            file: format!("{record}.lock"),
            owner: stringify(&json!({
                "pid": process::pid(),
                "host": os::hostname(),
                "since": SystemClock.iso_now(),
                "nonce": crypto::random_uuid(),
            })),
        };
        let busy = |detail: &str| {
            OrreryError::new(
                ErrorCode::DelegationRefused,
                format!("Remote {remote_id} is already being enrolled ({}). {detail}", lock.file),
            )
            .with_details(json!({ "reason": "enrollment-in-progress", "profile": remote_id }))
        };
        if lock.create()? {
            return Ok(lock);
        }
        let held = fs::read_text(&lock.file).map_err(|_| busy("Try again."))?;
        if !dead_owner(&held) {
            return Err(busy("Wait for it to finish."));
        }
        let claim = format!("{}.claim-{}", lock.file, &crypto::sha256_hex(&held)[..32]);
        fs::open_mode(&claim, OpenFlags::WX, 0o600)
            .and_then(fs::File::close)
            .map_err(|_| {
                busy(&format!(
                    "Its process is gone and another enrollment is taking it over; if none is, remove {} and {claim}.",
                    lock.file
                ))
            })?;
        let taken = lock.replace_dead(&held);
        fs::rm(&claim, RmOptions::force())?;
        if taken? {
            Ok(lock)
        } else {
            Err(busy("Wait for it to finish."))
        }
    }

    /// Whether the lock was free and is now this owner's.
    fn create(&self) -> Result<bool> {
        match write_new(&self.file, &self.owner) {
            Ok(()) => Ok(true),
            Err(error) if error.is("EEXIST") => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Only the claimant may remove that dead lock, and nobody else can have replaced it.
    fn replace_dead(&self, held: &str) -> Result<bool> {
        if fs::read_text(&self.file)? == held {
            fs::rm(&self.file, RmOptions::default())?;
        }
        self.create()
    }
}

impl Drop for EnrollmentLock {
    fn drop(&mut self) {
        if fs::read_text(&self.file).is_ok_and(|text| text == self.owner) {
            let _ = fs::rm(&self.file, RmOptions::force());
        }
    }
}
