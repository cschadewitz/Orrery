//! One enrollment per remote at a time.

use orrery_base::{Clock, ErrorCode, OrreryError, Result, SystemClock, json, node_path};
use orrery_js::json::{parse, stringify};
use orrery_sys::fs::{OpenFlags, RmOptions, sync as fs};
use orrery_sys::{crypto, os, process};

use super::files::{clear_written_aside, ensure_dir, write_new};

/// What `link` fails with on a file system that has none (EISDIR is Windows' "invalid function").
const NO_HARD_LINKS: [&str; 6] = ["EPERM", "ENOTSUP", "EOPNOTSUPP", "ENOSYS", "EINVAL", "EISDIR"];

/// Whether an enrollment of this remote is under way: its lock is held by a live process (or by one this
/// host cannot judge). Delegation does not start new work while it is, so nothing new binds the generation
/// the enrollment may replace. `file` is the delegation record, whose lock every purpose's enrollment
/// takes.
pub fn enrollment_in_progress(file: &str) -> bool {
    match fs::read_text(format!("{file}.lock")) {
        Ok(text) => !dead_owner(&text),
        // Only a lock that is not there is no lock: one that cannot be read counts as held.
        Err(error) => !error.is("ENOENT"),
    }
}

/// Whether a lock names a process of this host that no longer runs. Everything else counts as held: another
/// host's, one that names nobody, and one with this process's own id, which may be this process's or that of
/// another container with the same host name. Not told apart: another container that shares both the host
/// name and this directory, whose process ids mean nothing here. Enrolling from both at once is not supported.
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
    /// Published exclusively with its owner's name already in it, and only ever removed by its owner. A lock left by a process on this host that
    /// no longer runs is taken over through a claim file named by that lock's exact contents, which only
    /// one contender can create: only the claimant removes the dead lock, and every other contender only
    /// ever creates one, so no live lock is removed by anyone else. One that does not say who made it, as an
    /// older release could leave, is never taken over: whoever made it may only have been suspended.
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
            clear_written_aside(node_path::dirname(record), remote_id);
            return Ok(lock);
        }
        let held = fs::read_text(&lock.file).map_err(|_| busy("Try again."))?;
        if !dead_owner(&held) {
            return Err(busy(&format!(
                "Wait for it to finish; if none is running, remove {}.",
                lock.file
            )));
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
            clear_written_aside(node_path::dirname(record), remote_id);
            Ok(lock)
        } else {
            Err(busy("Wait for it to finish."))
        }
    }

    /// Whether the lock was free and is now this owner's. Written in full beside it, then linked into place:
    /// the lock never exists without its owner.
    fn create(&self) -> Result<bool> {
        let aside = format!("{}.{}.tmp", self.file, crypto::random_uuid());
        write_new(&aside, &self.owner)?;
        let linked = match fs::link(&aside, &self.file) {
            // Exclusive all the same. Cut off before the name is in it, it stays until a person removes it.
            Err(error) if NO_HARD_LINKS.iter().any(|code| error.is(code)) => write_new(&self.file, &self.owner),
            linked => linked,
        };
        let _ = fs::rm(&aside, RmOptions::force());
        match linked {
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

/// The lock itself on every system. What an enrollment does with it is in `tests/it/enrollment.rs`, which
/// needs a system that can flush a directory.
#[cfg(test)]
mod tests {
    use orrery_sys::NodeError;
    use orrery_sys::fs::faults;
    use orrery_testkit::TempWorkspace;

    use super::*;

    fn owned_by(pid: u32) -> String {
        json!({ "pid": pid, "host": os::hostname(), "since": "", "nonce": "" }).to_string()
    }

    fn refused(record: &str) -> String {
        let Err(error) = EnrollmentLock::take(record, "member", false) else {
            panic!("the lock was taken");
        };
        assert_eq!(error.details().unwrap()["reason"], "enrollment-in-progress");
        error.message().to_owned()
    }

    /// Takes the lock, is refused it while it is held, and leaves nothing behind.
    fn holds_it_alone(dir: &TempWorkspace, record: &str) {
        let lock = EnrollmentLock::take(record, "member", false).unwrap();
        assert!(enrollment_in_progress(record));
        assert!(refused(record).contains(&format!("remove {record}.lock")));
        assert_eq!(dir.list(""), ["member.json.lock"]);
        drop(lock);
        assert!(!enrollment_in_progress(record));
        assert!(dir.list("").is_empty());
    }

    #[test]
    fn is_held_by_one_at_a_time_with_hard_links_and_without() {
        let dir = TempWorkspace::new();
        let record = dir.join("member.json").display().to_string();
        holds_it_alone(&dir, &record);
        let lock = format!("{record}.lock");
        let _none = faults::on(move |call| {
            (call.syscall == "link" && call.dest == Some(&lock)).then(|| NodeError::of("EPERM", "link"))
        });
        holds_it_alone(&dir, &record);
    }

    /// Makes `syscall` fail with EIO for each file that `names` holds for.
    fn failing(syscall: &'static str, names: impl Fn(&str) -> bool + Send + Sync + 'static) -> faults::Guard {
        faults::on(move |call| (call.syscall == syscall && names(call.path)).then(|| NodeError::of("EIO", syscall)))
    }

    #[test]
    fn stays_its_owners_when_another_cannot_create_it_for_any_reason() {
        let dir = TempWorkspace::new();
        let record = dir.join("member.json").display().to_string();
        let lock = format!("{record}.lock");
        let held = owned_by(process::parent());
        std::fs::write(&lock, &held).unwrap();
        let at = lock.clone();
        let _no_links = faults::on(move |call| {
            (call.syscall == "link" && call.dest == Some(&at)).then(|| NodeError::of("EPERM", "link"))
        });
        let at = lock.clone();
        let _unopened = failing("open", move |path| path == at);
        assert!(EnrollmentLock::take(&record, "member", false).is_err());
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), held);
        assert_eq!(dir.list(""), ["member.json.lock"]);
    }

    #[test]
    fn what_was_created_and_not_written_in_full_is_removed() {
        for syscall in ["write", "fsync"] {
            let dir = TempWorkspace::new();
            let record = dir.join("member.json").display().to_string();
            let (of, at) = (dir.join("member.json").display().to_string(), format!("{record}.lock"));
            // Written aside first, and then, without hard links, in the lock's own place.
            let aside = failing(syscall, move |path| path.starts_with(&of));
            assert!(EnrollmentLock::take(&record, "member", false).is_err());
            assert!(dir.list("").is_empty(), "{syscall}");
            drop(aside);
            let lock = at.clone();
            let _no_links = faults::on(move |call| {
                (call.syscall == "link" && call.dest == Some(&lock)).then(|| NodeError::of("EPERM", "link"))
            });
            let _in_place = failing(syscall, move |path| path == at);
            assert!(EnrollmentLock::take(&record, "member", false).is_err());
            assert!(dir.list("").is_empty(), "{syscall}");
        }
    }

    #[test]
    fn is_taken_over_only_from_a_named_process_that_is_gone() {
        let dir = TempWorkspace::new();
        let record = dir.join("member.json").display().to_string();
        let lock = format!("{record}.lock");
        for held in [String::new(), owned_by(process::parent()), owned_by(process::pid())] {
            std::fs::write(&lock, &held).unwrap();
            refused(&record);
            assert_eq!(std::fs::read_to_string(&lock).unwrap(), held);
        }
        std::fs::remove_file(&lock).unwrap();
        std::fs::create_dir(&lock).unwrap();
        assert!(enrollment_in_progress(&record));
        refused(&record);
        std::fs::remove_dir(&lock).unwrap();

        let mut gone = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        gone.wait().unwrap();
        let pid = gone.id();
        // Windows keeps a process's id in use while a handle to it is open.
        drop(gone);
        std::fs::write(&lock, owned_by(pid)).unwrap();
        holds_it_alone(&dir, &record);
    }
}
