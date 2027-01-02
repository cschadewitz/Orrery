//! Shared sidecar file mechanics. All policy writers use this lock and exact byte revision.

use std::time::Duration;

use orrery_base::node_path::dirname;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_js::json;
use orrery_sys::crypto::{random, random_uuid, sha256_hex};
use orrery_sys::durable_file::sync_folder_of;
use orrery_sys::fs::{self, OpenFlags, RmOptions, Stat, WriteOptions};
use orrery_sys::identity::liveness_domain;
use serde_json::json;

/// The content hash of a file as it is right now, `""` when it is not there: the same
/// "revision" `config.get` reports, computed the same way, so the two can be compared at all.
pub async fn revision_of(file: &str) -> Result<String> {
    match fs::read_file(file).await {
        Ok(bytes) => Ok(sha256_hex(bytes)),
        Err(error) if error.is("ENOENT") => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

/// Write `text` to a new file beside `file`, for the caller to put in its place with [`put_in_place`], and
/// return its path. Nobody can guess the name and place a link there, and it has the permissions `file` has,
/// from before its first byte: a file its owner made private stays private. It is on the disk when this
/// returns.
pub async fn write_beside(file: &str, text: impl Into<Vec<u8>>) -> Result<String> {
    let mode = match fs::stat(file).await {
        Ok(stat) => Some(stat.mode & 0o777),
        Err(error) if error.is("ENOENT") => None,
        Err(error) => return Err(error.into()),
    };
    let beside = format!("{file}.{}.tmp", random_uuid());
    let written = async {
        let handle = fs::open_mode(&beside, OpenFlags::WX, mode.unwrap_or(WriteOptions::default().mode)).await?;
        let filled = async {
            handle.write_file(text).await?;
            // The process's umask may have taken some away. Windows keeps its permissions elsewhere.
            if let Some(mode) = mode.filter(|_| cfg!(not(windows))) {
                fs::chmod(&beside, mode).await?;
            }
            handle.sync().await
        }
        .await;
        handle.close().await?;
        filled
    }
    .await;
    if let Err(error) = written {
        fs::rm(&beside, RmOptions::force()).await?;
        return Err(error.into());
    }
    Ok(beside)
}

/// Rename `beside`, a flushed file, over `file`, so that the change is still there after a power cut. Without
/// the second flush an old version can come back: a deny that is gone, or an allow that was taken away.
pub async fn put_in_place(beside: &str, file: &str) -> Result<()> {
    fs::rename(beside, file).await?;
    Ok(sync_folder_of(file).await?)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PolicyLockOptions {
    /// How long to wait for the lock. 10 seconds unless set.
    pub timeout_ms: Option<u64>,
    /// The plain sidecar writers (`permissions.rs`): their lock is marked as theirs, and a
    /// lock one of them left is removed once its process is provably gone
    /// (`remove_dead_sidecar_lock`). Never set by the judge budget, whose dead owners stay closed
    /// for a person to reconcile.
    pub recover_dead_owner: bool,
}

/// The lock while it is held.
pub struct PolicyLock<'a> {
    file: &'a str,
    lock: String,
    token: String,
    contents: String,
    identity: Stat,
}

impl PolicyLock<'_> {
    /// `checkOwnership`: fails when the lock is no longer the one this writer took.
    pub async fn check(&self) -> Result<()> {
        let ours = async {
            let current = fs::stat(&self.lock).await?;
            let same = current.is_directory() && same_entry(&current, &self.identity);
            if !same || fs::read_file(&self.token).await? != self.contents.as_bytes() {
                return Err(OrreryError::plain("ownership changed"));
            }
            Ok(())
        };
        ours.await.map_err(|error| {
            OrreryError::new(
                ErrorCode::StoreLockTimeout,
                "permission sidecar ownership lost; nothing was written",
            )
            .with_details(json!({ "file": self.file }))
            .with_cause(error)
        })
    }
}

/// Serialise read-modify-write of a sidecar across processes. **Every writer takes it the same
/// way, with no automatic takeover** (#701 review): the lock is a directory created with
/// `mkdir` holding one owner token, nothing ever breaks it by age, and the holder can check it
/// still owns it (`PolicyLock::check`) before it publishes. Age cannot prove that a paused owner
/// died, and a lock that can be taken over by time lets a paused writer, once it resumes,
/// overwrite whatever its successor wrote; so a lock left by a writer that crashed stays, and
/// later writes refuse (`STORE_LOCK_TIMEOUT`) until a person removes `<file>.lock` after
/// making sure no writer is running. Reading the file never takes the lock.
///
/// The plain sidecar writers (`recover_dead_owner`) recover one case without a person: a lock
/// their own kind left on this machine whose process is no longer running is removed
/// (`remove_dead_sidecar_lock`). That is not a takeover by age; a paused writer is still running.
///
/// Releases before this one created the lock as a file with `link()` and broke one older than
/// 30 seconds. Such a writer cannot take this lock either: its `link()` finds the directory,
/// and its stale-lock `unlink` cannot remove a directory. A lock *file* one of them left is
/// waited on here, never removed.
///
/// Dropping the future leaves the lock behind, so a caller that may be dropped runs this in
/// `orrery_base::finish`.
pub async fn with_policy_lock<T>(
    file: &str,
    options: PolicyLockOptions,
    run: impl AsyncFnOnce(&PolicyLock<'_>) -> Result<T>,
) -> Result<T> {
    let lock = format!("{file}.lock");
    let nonce = random_uuid();
    let pid = std::process::id();
    let token = format!("{lock}/owner.{pid}.{nonce}.json");
    let contents = json::stringify(&if options.recover_dead_owner {
        json!({
            "version": 1,
            "kind": "sidecar",
            "pid": pid,
            "domain": liveness_domain(),
            "nonce": nonce,
        })
    } else {
        json!({ "version": 1, "pid": pid, "nonce": nonce })
    });
    fs::mkdir_all(dirname(file)).await?;
    take(file, &lock, options).await?;
    // A crash before token publication leaves an empty directory, which also refuses takeover.
    fs::write_file_with(&token, contents.as_str(), WriteOptions::new_file(0o600)).await?;
    let held = PolicyLock {
        file,
        identity: fs::stat(&lock).await?,
        lock,
        token,
        contents,
    };
    let result = match held.check().await {
        Ok(()) => run(&held).await,
        Err(error) => Err(error),
    };
    let released = release(&held).await;
    match (result, released) {
        (Err(error), _) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) => Err(OrreryError::new(
            ErrorCode::Internal,
            "typed transaction ownership release uncertain; inspect without replay",
        )
        .with_details(json!({ "publication": "uncertain", "ownershipRelease": "uncertain" }))
        .with_cause(error)),
    }
}

/// How long Windows may refuse the lock directory before that is taken for an answer. It refuses
/// with EPERM, not EEXIST, while the directory of the writer before is on its way out: for as long
/// as anybody, a virus scanner say, still has it open.
const STILL_GOING: Duration = Duration::from_secs(1);

/// Make the lock directory, waiting for whoever holds it.
async fn take(file: &str, lock: &str, options: PolicyLockOptions) -> Result<()> {
    let timeout = Duration::from_millis(options.timeout_ms.unwrap_or(10_000));
    let started = tokio::time::Instant::now();
    let mut backoff = 1.0_f64;
    let mut refused_since = None;
    loop {
        // Private to this user, so a lock this user's writers leave can be judged for recovery.
        match fs::mkdir_mode(lock, 0o700).await {
            Ok(()) => return Ok(()),
            Err(error) if error.is("EEXIST") => refused_since = None,
            Err(error) if cfg!(windows) && error.is("EPERM") => {
                let since = *refused_since.get_or_insert_with(tokio::time::Instant::now);
                if since.elapsed() >= STILL_GOING {
                    return Err(error.into());
                }
            }
            Err(error) => return Err(error.into()),
        }
        // A lock left by a plain sidecar writer that is provably gone is removed, and the mkdir
        // tried again straight away (#701 follow-up).
        if options.recover_dead_owner && remove_dead_sidecar_lock(lock).await {
            backoff = (backoff * 2.0).min(32.0);
            continue;
        }
        if started.elapsed() >= timeout {
            return Err(OrreryError::new(
                ErrorCode::StoreLockTimeout,
                "the permission sidecar is locked by another writer, or by one that stopped; no takeover",
            )
            .with_details(json!({ "file": file })));
        }
        tokio::time::sleep(Duration::from_secs_f64(backoff * (1.0 + random()) / 1000.0)).await;
        backoff = (backoff * 2.0).min(32.0);
    }
}

/// Only the unlink winner for OUR exact unique token may remove the empty directory.
async fn release(held: &PolicyLock<'_>) -> Result<()> {
    match fs::unlink(&held.token).await {
        Ok(()) => Ok(fs::rmdir(&held.lock).await?),
        Err(error) if error.is("ENOENT") => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The very same file or directory.
fn same_entry(a: &Stat, b: &Stat) -> bool {
    a.dev == b.dev && a.ino == b.ino
}

/// 8-4-4-4-12 lowercase hex.
#[cfg(target_os = "linux")]
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// Remove a sidecar lock whose owner is provably gone, so a crash in the middle of a write does
/// not need a person (#701 follow-up). This is not a takeover by age: a writer that is paused,
/// however long, is a running process and keeps its lock. The lock is removed only when all of
/// these hold, and is otherwise left for a person (the wait goes on, then `STORE_LOCK_TIMEOUT`):
///
/// - the lock is a plain directory (`lstat`: not a link or anything else), holding exactly one
///   entry, a regular file with no other link, named `owner.<pid>.<nonce>.json`, whose content is
///   exactly a plain sidecar writer's token (`sidecar_owner`), with the pid and nonce of its name;
///   a typed or budget owner, an empty directory (a crash between `mkdir` and the token), a
///   legacy lock file and anything malformed or of another version are never touched;
/// - this process has a liveness domain (`liveness_domain`) and the token names the same one, so
///   its pid means the same process here; a lock from another machine, container or boot, or
///   from a platform with no domain, is never judged;
/// - no process with that pid is running. A pid reused since is running, so the lock stays: that
///   errs toward refusing.
/// - the workspace is trusted and local, so only cooperating Orrery writers change the lock:
///   the directory holding the sidecar, the lock directory and its token are all owned by this
///   process's user and none is writable by group or others (`trusted_workspace`). Anywhere that
///   does not hold (a shared or group-writable directory, another user's files, a platform with
///   no uid), recovery stays manual.
///
/// Re-checking device and inode just before the unlink and the `rmdir` guards against the
/// cooperating writers' own races: a writer that took the lock meanwhile keeps it, and one that
/// made the directory but had not yet written its token fails its own token write and ownership
/// check rather than proceed. Both still act by path after awaited checks, so they are **not**
/// atomic against an independent process changing the paths; that is why recovery is limited to
/// a workspace where nothing but these writers can. Any failure leaves the lock as it is.
#[cfg(target_os = "linux")]
async fn remove_dead_sidecar_lock(lock: &str) -> bool {
    let Ok(Some(dir)) = remove_dead_token(lock).await else {
        return false;
    };
    // Not ours to remove unless it is still the directory inspected above. Not empty, or gone:
    // somebody else's lock now, or nothing. Leave it.
    if matches!(fs::lstat(lock).await, Ok(now) if now.is_directory() && same_entry(&now, &dir)) {
        let _ = fs::rmdir(lock).await;
    }
    true
}

/// No platform but Linux has a liveness domain, so no lock there is ever judged.
#[cfg(not(target_os = "linux"))]
async fn remove_dead_sidecar_lock(_lock: &str) -> bool {
    false
}

/// Removes the token and returns the lock directory it was in, or `None` when any condition fails.
#[cfg(target_os = "linux")]
async fn remove_dead_token(lock: &str) -> Result<Option<Stat>> {
    let Some(domain) = liveness_domain() else {
        return Ok(None);
    };
    // The lock itself must be a plain directory, not a link or anything else, in a workspace
    // only this user's cooperating writers can change; later steps re-check its identity.
    let dir = fs::lstat(lock).await?;
    if !dir.is_directory() || !trusted_workspace(lock, &dir).await? {
        return Ok(None);
    }
    let names = fs::readdir(lock).await?;
    let [name] = names.as_slice() else {
        return Ok(None);
    };
    let token = format!("{lock}/{name}");
    let info = fs::lstat(&token).await?;
    if !info.is_file() || info.nlink != 1 || info.size > 4096 || !owned_privately(&info) {
        return Ok(None);
    }
    let text = fs::read_file(&token).await?;
    let Some(pid) = sidecar_owner(name, &text, domain) else {
        return Ok(None);
    };
    if pid == std::process::id() || process_alive(pid) {
        return Ok(None);
    }
    let dir_now = fs::lstat(lock).await?;
    if !dir_now.is_directory() || !same_entry(&dir_now, &dir) {
        return Ok(None);
    }
    let info_now = fs::lstat(&token).await?;
    if !info_now.is_file() || !same_entry(&info_now, &info) {
        return Ok(None);
    }
    fs::unlink(&token).await?;
    Ok(Some(dir))
}

/// The pid in a token written by a plain sidecar writer of this `domain`, exactly, or `None` for
/// anything else. The file's name and its content must agree on who wrote it.
#[cfg(target_os = "linux")]
fn sidecar_owner(name: &str, text: &[u8], domain: &str) -> Option<u32> {
    use serde_json::Value;

    let (pid_text, nonce) = name.strip_prefix("owner.")?.strip_suffix(".json")?.split_once('.')?;
    if !is_uuid(nonce) || pid_text.starts_with('0') || !pid_text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let raw = json::parse_slice(text).ok()?;
    let owner = raw.as_object()?;
    if owner.len() != 5 || owner.get("version")?.as_f64() != Some(1.0) || owner.get("kind")?.as_str() != Some("sidecar")
    {
        return None;
    }
    let pid = owner.get("pid")?.as_u64()?;
    // One nonce names the token and is written in it, so the two identify the same writer.
    if pid == 0 || pid.to_string() != pid_text || owner.get("nonce")?.as_str() != Some(nonce) {
        return None;
    }
    if owner.get("domain")? != &Value::from(domain) {
        return None;
    }
    u32::try_from(pid).ok()
}

/// Whether a process with this pid is running in this domain. A pid we may not signal is running.
#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        // `process.kill` refuses such a pid, which is not "no such process".
        return true;
    };
    !matches!(orrery_sys::process::kill(pid, 0), Err(error) if error.is("ESRCH"))
}

/// Owned by this process's user and not writable by group or others; false with no uid (Windows).
#[cfg(target_os = "linux")]
fn owned_privately(info: &Stat) -> bool {
    orrery_sys::process::getuid() == Some(info.uid) && info.mode & 0o022 == 0
}

/// Whether the lock sits in a trusted local workspace, where only cooperating writers of this user
/// can change it: the sidecar's directory and the lock directory are both private to this user.
#[cfg(target_os = "linux")]
async fn trusted_workspace(lock: &str, dir: &Stat) -> Result<bool> {
    if !owned_privately(dir) {
        return Ok(false);
    }
    let parent = fs::lstat(dirname(lock)).await?;
    Ok(parent.is_directory() && owned_privately(&parent))
}
