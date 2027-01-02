//! Taking and releasing a lock so that a process ended between any two steps leaves nothing a later start
//! cannot clear (#2491), beside releases that take the same lock with a plain `mkdir` followed by a token
//! write, and that never clear an empty lock directory.
//!
//! A contender first makes a **claim**: a directory beside the lock that already holds its owner token.
//! Publishing the claim is one rename, so the lock is never seen without its token.
//!
//! - Windows refuses to rename a directory over an existing one, so that rename alone is exclusive.
//! - POSIX lets it replace an *empty* directory, which may be an older release's between its two steps. So the
//!   lock is first taken with `mkdir`, exclusive against every release, and the claim then replaces that
//!   directory. It is made with a mode no older release's can have ([`marked`]), in the one step that creates
//!   it, and no older release touches an empty one. So an empty directory with that mode was left by, or is
//!   about to be filled by, one of these claims.
//!
//! Such an interrupted directory may be taken over once its maker is known to be gone
//! ([`Contender::interrupted`]). An empty directory without the mark may be a live older release's and is never
//! cleared.
//!
//! What belongs together here is one call on the pool, which always runs to its end, also when nobody waits for
//! the lock any more.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use orrery_js::{date, regexp};

use super::{Judged, LockHolder, Recovery, remove_token, sharing};
use crate::error::{NodeError, SysResult};
use crate::fs::{self, OpenFlags, WriteOptions, sync};
use crate::identity::Place;
use crate::{crypto, os, path};

/// See [`marked`].
pub(super) const UNFILLED_MODE: u32 = if cfg!(target_os = "macos") { 0o600 } else { 0o1500 };

/// Whether only this protocol can have made a directory and be about to fill it. Older releases call `mkdir`
/// with 0777 less the umask, and a umask can take any of those bits away, but never add the sticky bit. So
/// Linux needs the sticky bit. macOS drops it from `mkdir`; there the directory must be closed to its owner, and
/// that owner not root: an older release that made such a directory cannot write its token into it.
///
/// It is closed by its search permission. Builds before that closed it by its write permission, 0500, and macOS lets
/// no rename replace such a directory (EACCES), so they filled every lock in two steps.
pub(super) fn marked(mode: u32, uid: u32, platform: &str) -> bool {
    match platform {
        "win32" => false,
        "linux" => mode & 0o1700 == 0o1500,
        _ => uid != 0 && matches!(mode & 0o700, 0o600 | 0o500),
    }
}

fn is_claim(name: &str) -> bool {
    regexp!(r"^\.orrery-(?:host|provable)-[0-9a-f]{16}-[0-9a-f-]{36}\.lock$").test(name)
}

/// What stands where the lock goes.
enum Standing {
    Absent,
    /// An unfilled directory of this protocol.
    Unfilled(Unfilled),
    Other,
}

/// Device, inode, birth time and change time, which tell a directory from the next one there. Two may share them
/// where a filesystem gives an inode out again at once and Linux, before 6.13, stamps times by the tick. A
/// contender may then fill a live one's directory, which that one finds filled when it renames, so the lock still
/// has one holder.
type Unfilled = (u64, u64, i128, i128);

/// How far one try to take the lock came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Taking {
    Taken,
    /// Somebody has it, or may be about to.
    Held,
    /// On Windows: the claim is made and has yet to be renamed.
    Claimed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Renamed {
    Moved,
    Exists,
    /// Something kept a handle open past the deadline.
    Busy,
}

/// The waits while Windows refuses a rename because something has the token open, often a virus scanner or a
/// contender reading it. The last one repeats until the deadline.
const WINDOWS_RENAME_DELAYS_MS: [u64; 6] = [1, 2, 4, 8, 16, 32];
/// How long a release waits for that before it removes the token and the directory in two steps.
const WINDOWS_RELEASE_MS: i64 = 2_000;

/// The directories whose leftovers this process has tidied, by the kind of claim.
static SWEPT: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// One lock and the token under which this process wants it.
pub(super) struct Contender {
    pub place: Place,
    pub lock: String,
    pub token: String,
    pub recovery: Recovery,
}

impl Contender {
    pub fn token_path(&self) -> String {
        path::join(&[&self.lock, &self.token])
    }

    fn kind(&self) -> &'static str {
        match self.recovery {
            Recovery::Host => ".orrery-host-",
            Recovery::Provable => ".orrery-provable-",
        }
    }

    /// Dot-first and `.lock`-last: every listing of a store already leaves such a name out.
    fn claim_prefix(&self) -> String {
        let digest = crypto::sha256_hex(path::basename(&self.lock));
        format!("{}{}-", self.kind(), &digest[..16])
    }

    pub fn claim_path(&self) -> String {
        let name = format!("{}{}.lock", self.claim_prefix(), crypto::random_uuid());
        path::join(&[path::dirname(&self.lock), &name])
    }

    fn standing(&self) -> SysResult<Standing> {
        let look = || {
            let info = sync::lstat(&self.lock)?;
            let ours = !self.place.windows && marked(info.mode, info.uid, os::PLATFORM);
            if !info.is_directory() || !ours || !sync::readdir(&self.lock)?.is_empty() {
                return Ok(Standing::Other);
            }
            let unfilled = (info.dev, info.ino, info.birthtime_ns, info.ctime_ns);
            Ok(Standing::Unfilled(unfilled))
        };
        match look() {
            Err(error) if NodeError::is(&error, "ENOENT") => Ok(Standing::Absent),
            Err(error) if error.is("ENOTDIR") || sharing(self.place.windows, &error) => Ok(Standing::Other),
            standing => standing,
        }
    }

    /// Whether the unfilled directory was left by a process that is gone. The caller's own claim, `mine`, is
    /// already in place.
    ///
    /// The maker's claim stands beside the lock from before it makes the directory until the rename that fills
    /// it. So once no other claim of a process that may be alive is listed, and the directory is still the same
    /// one, unfilled, its maker is gone. Two contenders cannot both pass: each placed its claim before listing,
    /// so at least one of them sees the other's. A claim with an empty or torn token belongs to a process that
    /// has not got as far as either step, and will find the directory, or this claim, when it does.
    fn interrupted(&self, unfilled: Unfilled, mine: &str) -> SysResult<bool> {
        let (dir, prefix) = (path::dirname(&self.lock), self.claim_prefix());
        for name in sync::readdir(dir)? {
            if !name.starts_with(&prefix) || !is_claim(&name) || name == path::basename(mine) {
                continue;
            }
            if self.judge(&path::join(&[dir, &name]))? == Judged::Live {
                return Ok(false);
            }
        }
        Ok(matches!(self.standing()?, Standing::Unfilled(now) if now == unfilled))
    }

    /// `take`, as far as it needs no waiting.
    fn take_now(&self, claim: &str, holder: &str) -> SysResult<Taking> {
        let before = self.standing()?;
        if matches!(before, Standing::Other) {
            return Ok(Taking::Held);
        }
        match sync::mkdir(claim) {
            Err(error) if sharing(self.place.windows, &error) => return Ok(Taking::Held),
            made => made?,
        }
        let taking = self.unless_tidied(self.fill_and_publish(claim, holder, &before), claim);
        if !matches!(taking, Ok(Taking::Taken | Taking::Claimed)) {
            discard(claim, &self.token);
        }
        taking
    }

    /// Another process may tidy the claim before its token is written ([`Contender::sweep`]): then try again.
    /// Not every system says ENOENT when the directory goes while the token is being made: macOS has answered
    /// EINVAL. So a claim that is no longer there tells it as well.
    fn unless_tidied(&self, taking: SysResult<Taking>, claim: &str) -> SysResult<Taking> {
        match taking {
            Err(error) if (error.is("ENOENT") || is_gone(claim)) && is_directory(path::dirname(&self.lock)) => {
                Ok(Taking::Held)
            }
            taking => taking,
        }
    }

    fn fill_and_publish(&self, claim: &str, holder: &str, before: &Standing) -> SysResult<Taking> {
        self.write_token(claim, holder)?;
        if self.place.windows {
            return Ok(Taking::Claimed);
        }
        if let Standing::Unfilled(unfilled) = before {
            if !self.interrupted(*unfilled, claim)? {
                return Ok(Taking::Held);
            }
        } else {
            match sync::mkdir_mode(&self.lock, UNFILLED_MODE) {
                Err(error) if error.is("EEXIST") => return Ok(Taking::Held),
                made => made?,
            }
        }
        let refused = match sync::rename(claim, &self.lock) {
            Ok(()) => return Ok(Taking::Taken),
            Err(error) if error.is("ENOENT") => return Err(error),
            Err(error) => error,
        };
        // The directory at the lock's path is only ours: our claim, which keeps every other contender off it,
        // is still in place.
        if refused.is("EEXIST") || refused.is("ENOTEMPTY") {
            // A mounted filesystem that never replaces a directory, so there the rename alone is exclusive, as
            // on Windows. Or, rarely, another contender filled ours: [`Unfilled`] cannot always tell it from the
            // one before it. Then neither step takes the lock, and it is waited for.
            return match sync::rmdir(&self.lock).and_then(|()| sync::rename(claim, &self.lock)) {
                Err(error) if error.is("EEXIST") || error.is("ENOTEMPTY") => Ok(Taking::Held),
                renamed => renamed.map(|()| Taking::Taken),
            };
        }
        // One that refuses for another reason: fill it as every release before did, the one way left. Ended
        // between these two steps, a process leaves an empty lock that is not cleared.
        let filled = sync::lstat(claim)
            .and_then(|made| sync::chmod(&self.lock, made.mode & 0o777))
            .and_then(|()| self.write_token(&self.lock, holder));
        if filled.is_err() {
            let _ = sync::rmdir(&self.lock);
            return Err(refused);
        }
        // Two that took the directory for theirs both write, then both look, so at least one gives way.
        if sync::readdir(&self.lock)?.len() > 1 {
            discard(&self.lock, &self.token);
            return Ok(Taking::Held);
        }
        discard(claim, &self.token);
        Ok(Taking::Taken)
    }

    fn write_token(&self, dir: &str, holder: &str) -> SysResult<()> {
        let options = WriteOptions {
            flags: OpenFlags::WX,
            ..WriteOptions::default()
        };
        sync::write_file_with(path::join(&[dir, &self.token]), holder, options)
    }

    /// Clears a lock whose holder is gone. The answer is whether to try to take it at once, and the holder that
    /// was cleared where its token named one.
    pub fn remove_dead_owner(&self) -> SysResult<(bool, Option<LockHolder>)> {
        let removed = self.judge(&self.lock).and_then(|found| match found {
            // Released between the attempt and this look, or empty: only the former is worth another try now.
            Judged::Empty => Ok((!is_directory(&self.lock), None)),
            Judged::Gone { token, holder } => {
                let removed = remove_token(&self.lock, &token)?;
                Ok((removed, holder.filter(|_| removed)))
            }
            Judged::Torn | Judged::Live => Ok((false, None)),
        });
        match removed {
            Err(error) if error.is("ENOENT") => Ok((true, None)),
            Err(error) if sharing(self.place.windows, &error) => Ok((false, None)),
            removed => removed,
        }
    }

    /// Once per directory in this process, remove what ended processes left beside its locks. A claim without a
    /// token can go whoever made it: `rmdir` fails once the token is there, and its maker starts over. One with
    /// a token goes only when its holder is provably gone.
    pub async fn sweep(self: &Arc<Self>) -> SysResult<()> {
        let dir = path::dirname(&self.lock);
        let first = format!("{}{dir}", self.kind());
        if !SWEPT.lock().unwrap_or_else(PoisonError::into_inner).insert(first) {
            return Ok(());
        }
        let this = self.clone();
        fs::blocking(move || {
            // Tidying only: taking the lock reports what is really wrong.
            let _ = this.sweep_now();
            Ok(())
        })
        .await
    }

    pub fn sweep_now(&self) -> SysResult<()> {
        let dir = path::dirname(&self.lock);
        for name in sync::readdir(dir)? {
            if !name.starts_with(self.kind()) || !is_claim(&name) {
                continue;
            }
            let claim = path::join(&[dir, &name]);
            match self.judge(&claim)? {
                Judged::Empty => drop(sync::rmdir(&claim)),
                Judged::Gone { token, .. } => discard(&claim, &token),
                Judged::Torn | Judged::Live => {}
            }
        }
        Ok(())
    }
}

fn is_directory(path: &str) -> bool {
    sync::stat(path).is_ok_and(|info| info.is_directory())
}

fn is_gone(path: &str) -> bool {
    sync::lstat(path).is_err_and(|error| error.is("ENOENT"))
}

/// Removes a claim, or a released lock moved aside. Whatever stays is swept later.
fn discard(claim: &str, token: &str) {
    // Not written, or already gone.
    let _ = sync::unlink(path::join(&[claim, token]));
    // Already gone, or not empty.
    let _ = sync::rmdir(claim);
}

/// Renames on Windows, waiting out other handles. When it could not, nothing was published, and never part of
/// it.
async fn rename_on_windows(from: &str, to: &str, deadline: i64) -> SysResult<Renamed> {
    let mut delays = WINDOWS_RENAME_DELAYS_MS.into_iter();
    loop {
        let (from, to) = (from.to_owned(), to.to_owned());
        let renamed = fs::blocking(move || match sync::rename(from, &to) {
            Ok(()) => Ok(Renamed::Moved),
            Err(error) if ["EPERM", "EACCES", "EBUSY", "EEXIST", "ENOTEMPTY"].contains(&error.code) => {
                Ok(if is_gone(&to) { Renamed::Busy } else { Renamed::Exists })
            }
            Err(error) => Err(error),
        })
        .await?;
        if renamed != Renamed::Busy {
            return Ok(renamed);
        }
        let delay = delays.next();
        if delay.is_none() && date::now() >= deadline {
            return Ok(Renamed::Busy);
        }
        let last = WINDOWS_RENAME_DELAYS_MS[WINDOWS_RENAME_DELAYS_MS.len() - 1];
        tokio::time::sleep(Duration::from_millis(delay.unwrap_or(last))).await;
    }
}

/// What a contender has on the disk. It is taken away when the contender is dropped before it could do that
/// itself.
pub(super) struct Hold {
    contender: Arc<Contender>,
    /// A claim, or a released lock moved aside.
    claim: Option<String>,
    /// Whether the lock itself may be ours.
    pub lock: bool,
}

impl Hold {
    pub fn new(contender: Arc<Contender>) -> Self {
        Self {
            contender,
            claim: None,
            lock: true,
        }
    }

    /// Takes the lock if it is free, or was left unfilled by a process that is gone.
    pub async fn take(&mut self, holder: String, deadline: i64) -> SysResult<bool> {
        let claim = self.contender.claim_path();
        self.claim = Some(claim.clone());
        let (contender, made) = (self.contender.clone(), claim.clone());
        let mut taking = fs::blocking(move || contender.take_now(&made, &holder)).await?;
        if taking == Taking::Claimed {
            let renamed = rename_on_windows(&claim, &self.contender.lock, deadline).await;
            let contender = self.contender.clone();
            taking = fs::blocking(move || {
                if matches!(renamed, Ok(Renamed::Moved)) {
                    return Ok(Taking::Taken);
                }
                let taking = contender.unless_tidied(renamed.map(|_| Taking::Held), &claim);
                discard(&claim, &contender.token);
                taking
            })
            .await?;
        }
        self.claim = None;
        Ok(taking == Taking::Taken)
    }

    /// Releases the lock: moves the directory aside in one step, then removes it, so an ended process never
    /// leaves it empty. While our token is in it no one else moves or removes it. Where it cannot be moved
    /// (Windows, while something keeps the token open), removes the token and then the directory: a process
    /// ended between those two leaves an empty lock that is not cleared.
    pub async fn release(mut self) -> SysResult<()> {
        let contender = self.contender.clone();
        let released = if contender.place.windows {
            self.release_on_windows(contender).await
        } else {
            fs::blocking(move || release_now(&contender)).await
        };
        (self.claim, self.lock) = (None, false);
        released
    }

    async fn release_on_windows(&mut self, contender: Arc<Contender>) -> SysResult<()> {
        match fs::stat(contender.token_path()).await {
            Err(error) if error.is("ENOENT") => return Ok(()),
            stat => drop(stat?),
        }
        let aside = contender.claim_path();
        self.claim = Some(aside.clone());
        let renamed = rename_on_windows(&contender.lock, &aside, date::now() + WINDOWS_RELEASE_MS).await;
        fs::blocking(move || {
            if matches!(renamed, Ok(Renamed::Moved)) {
                discard(&aside, &contender.token);
                return Ok(());
            }
            remove_token(&contender.lock, &contender.token).map(drop)
        })
        .await
    }
}

fn release_now(contender: &Contender) -> SysResult<()> {
    match sync::stat(contender.token_path()) {
        Err(error) if error.is("ENOENT") => return Ok(()),
        stat => drop(stat?),
    }
    let aside = contender.claim_path();
    if sync::rename(&contender.lock, &aside).is_ok() {
        discard(&aside, &contender.token);
        return Ok(());
    }
    remove_token(&contender.lock, &contender.token).map(drop)
}

impl Drop for Hold {
    fn drop(&mut self) {
        let (claim, lock) = (self.claim.take(), self.lock);
        if claim.is_none() && !lock {
            return;
        }
        let contender = self.contender.clone();
        fs::after_open_calls(move || {
            if let Some(claim) = claim {
                discard(&claim, &contender.token);
            }
            if lock {
                // There is nobody to tell. A token that stays is this process's, and is cleared once it ended.
                let _ = release_now(&contender);
            }
        });
    }
}
