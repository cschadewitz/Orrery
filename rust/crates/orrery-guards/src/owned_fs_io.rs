//! The I/O of Orrery's own file executor on a local host, bound to the file it was authorized
//! for (#703 review).
//!
//! A resolved path is a name, and a name can be pointed at another file between the decision
//! and the open. So the decision also captures an identity (`dev:ino`): the file's own when it
//! exists, else that of its nearest existing ancestor directory (the anchor). Only an ordinary
//! file is bound for reading or writing; a directory, FIFO or device is refused.
//!
//! - An existing file is bound. Just before the open it must still be an ordinary file with the
//!   bound identity, so a FIFO or device put in its place is not opened in the usual case. The
//!   open follows no final link (`O_NOFOLLOW`), never waits (`O_NONBLOCK`) and never takes a
//!   terminal (`O_NOCTTY`), where the platform has them. The descriptor is then checked to be
//!   that same ordinary file before a byte is read or written.
//! - A new file is bound on Linux, also when directories must be made for it first (#1034).
//!   The nearest existing directory (the anchor) is opened and checked by identity. Each missing
//!   directory is made through the open directory above it (`/proc/self/fd/N/name`, as `mkdirat`
//!   would), then opened through that same directory without following a link, and checked on
//!   its descriptor to be a directory on the same device (no mount point). The file is finally
//!   created exclusively through the last open directory. No name is looked up from the root
//!   after the anchor is checked, so nothing is created outside the checked anchor. Linux cannot
//!   tell whether the directory opened is the very one `mkdir` made: one put at that name in the
//!   instant between is still a directory at that place in the checked tree, so the file lands
//!   where it was authorized either way. Linux without a usable `/proc/self/fd` refuses a new file.
//! - On macOS and Windows a new file is bound the same way in one native call
//!   (`orrery_sys::owned_fs_native`, #1034): the same chain of handles from the checked anchor. The
//!   TypeScript daemon needs an addon for that and has a best-effort path for when it was not
//!   shipped. Here it is always there, so that path is gone.
//! - A write that fails once it may have changed something (a truncate, a write, a directory
//!   made) is not "failed": its effect is unknown, and it is not safe to retry as if nothing
//!   happened. Only `OwnedFsFailedWithoutEffect` and `OwnedFsNotDispatched` say nothing changed.
//!   A write is completed only when every byte of the content was written.
//! - Remote (SSH) hosts are outside this binding: their files are not on this machine. Their
//!   paths are resolved and contained on the host over SFTP, without identity binding (#1032).

use orrery_base::node_path::{basename, dirname};
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{
    BoundReadOptions, OwnedFsBinding, OwnedFsFailedWithoutEffect, OwnedFsNotDispatched, OwnedFsTooLarge,
    mark_host_file_missing,
};
use orrery_js::string;
use orrery_sys::fs::sync::{self, File};
use orrery_sys::fs::{OpenFlags, blocking};

use crate::file_stat::FileId;
use crate::permissions::physical_path_of;

/// Opening a FIFO or a terminal neither waits nor takes it over; elsewhere (Windows) zero.
fn safe_open() -> OpenFlags {
    OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK | OpenFlags::NOCTTY
}

/// Refused before any byte was read or written.
fn not_dispatched(reason: impl Into<String>) -> OrreryError {
    OwnedFsNotDispatched(reason.into()).into()
}

/// Failed, with positive evidence that nothing changed.
fn without_effect(original: impl Into<OrreryError>) -> OrreryError {
    OwnedFsFailedWithoutEffect {
        original: original.into(),
    }
    .into()
}

fn too_large() -> OrreryError {
    OwnedFsTooLarge("the file is larger than a read takes".into()).into()
}

/// `stats` is of the very file or directory `identity` names.
fn is_the(identity: &str, stats: &orrery_sys::fs::Stat) -> bool {
    FileId::of(stats).is_some_and(|id| id.to_string() == identity)
}

/// The identity of `path` right now, following links, or `None` when it cannot be had.
pub fn identity_now(path: &str) -> Option<String> {
    let stats = sync::stat(path).ok()?;
    Some(FileId::of(&stats)?.to_string())
}

/// Bind `io` (an already resolved path) for an operation; `None` when no identity can be had,
/// or when what is there is not an ordinary file (a directory, a FIFO, a device): only ordinary
/// files are read or written, and only directories are created in.
pub fn bind_owned_fs(io: &str) -> Option<OwnedFsBinding> {
    let mut anchor = io;
    loop {
        match sync::stat(anchor) {
            Ok(stats) => {
                let exists = anchor == io;
                if !(if exists { stats.is_file() } else { stats.is_directory() }) {
                    return None;
                }
                return Some(OwnedFsBinding {
                    io: io.to_owned(),
                    exists,
                    anchor: anchor.to_owned(),
                    identity: FileId::of(&stats)?.to_string(),
                });
            }
            Err(error) if !error.is("ENOENT") || dirname(anchor) == anchor => return None,
            Err(_) => anchor = dirname(anchor),
        }
    }
}

/// Whether `path` still names exactly what `binding` was made for: it resolves to the same file,
/// the anchor has the same identity, and a file that did not exist still does not.
pub fn still_bound(path: &str, binding: &OwnedFsBinding) -> bool {
    physical_path_of(path).as_ref() == Some(&binding.io)
        && identity_now(&binding.anchor).as_ref() == Some(&binding.identity)
        && (binding.exists || identity_now(&binding.io).is_none())
}

/// Open the bound, existing file safely: it is still an ordinary file with the bound identity
/// before the open (so a FIFO or device put in its place is never opened in the usual case),
/// the open follows no final link and neither waits nor takes a terminal, and the descriptor is
/// checked to be that same ordinary file before it is used.
fn open_bound(binding: &OwnedFsBinding, flags: OpenFlags, changed: &str, single_link: bool) -> Result<File> {
    let before = sync::lstat(&binding.io).map_err(|error| {
        if error.is("ENOENT") {
            not_dispatched(changed)
        } else {
            without_effect(error)
        }
    })?;
    if !before.is_file() || !is_the(&binding.identity, &before) {
        return Err(not_dispatched(changed));
    }
    let file = sync::open(&binding.io, flags | safe_open()).map_err(|error| {
        if error.is("ELOOP") || error.is("ENOENT") || error.is("ENXIO") {
            not_dispatched(changed)
        } else {
            // Opening an ordinary file without truncating or creating changes nothing.
            without_effect(error)
        }
    })?;
    let refused = match file.stat() {
        Ok(stats) if !stats.is_file() || !is_the(&binding.identity, &stats) => not_dispatched(changed),
        // A judged read (#701): the opened file still has one name, so no other name of it can sit outside the
        // workspace or under a protected path, as when the judge was shown it.
        Ok(stats) if single_link && stats.nlink != 1 => not_dispatched(changed),
        Ok(_) => return Ok(file),
        Err(error) => without_effect(error),
    };
    file.close()?;
    Err(refused)
}

/// Read the bound file, refusing anything but the very file authorized. With `single_link` (a read a plain-language
/// rule allowed, #701), the opened descriptor must also show a single hard link before any content is read. With
/// `max_bytes`, at most that many bytes and one more are ever read from the descriptor: a file larger than it (by its
/// size on the descriptor, or by what reading finds when it grew) fails with `OwnedFsTooLarge` and returns nothing.
pub async fn read_bound(binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
    let binding = binding.clone();
    blocking(move || read_now(&binding, options)).await
}

fn read_now(binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
    if !binding.exists {
        // Nothing was there when it was authorized: if nothing is there now, that is the answer.
        return Err(match sync::lstat(&binding.io) {
            Ok(_) => not_dispatched("a file appeared before it was read"),
            Err(error) if error.is("ENOENT") => mark_host_file_missing(error.into()),
            Err(error) => error.into(),
        });
    }
    let file = open_bound(
        binding,
        OpenFlags::RDONLY,
        "the file changed before it was read",
        options.single_link,
    )?;
    let bytes = match options.max_bytes {
        None => file.read_file().map_err(OrreryError::from),
        Some(max) => read_at_most(&file, u64::try_from(max).unwrap_or(0)),
    };
    file.close()?;
    Ok(sync::to_text(bytes?))
}

fn read_at_most(file: &File, max: u64) -> Result<Vec<u8>> {
    if file.stat()?.size > max {
        return Err(too_large());
    }
    // Read up to one byte past the bound, from the verified descriptor only: a file that grew is caught too.
    let limit = max.saturating_add(1);
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    while (bytes.len() as u64) < limit {
        let at = bytes.len() as u64;
        let wanted = usize::try_from(limit - at).map_or(chunk.len(), |left| left.min(chunk.len()));
        let read = file.read(&mut chunk[..wanted], Some(at))?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
    if bytes.len() as u64 > max {
        return Err(too_large());
    }
    Ok(bytes)
}

/// Write the bound file: the very file authorized, or a new one under the very directory authorized.
///
/// Once started it goes on to its end, whether or not the caller waits for it.
pub async fn write_bound(binding: &OwnedFsBinding, content: &str) -> Result<()> {
    write_bound_as(NewFiles::here(), binding, content).await
}

async fn write_bound_as(new_files: NewFiles, binding: &OwnedFsBinding, content: &str) -> Result<()> {
    let (binding, content) = (binding.clone(), string::to_utf8(content).into_owned());
    let write = move || {
        if binding.exists {
            return write_existing(&binding, &content);
        }
        // Strict: only the bound creation. Anything else was to be dispatched as compatibility, or
        // refused, before this was called; here it is refused before any change.
        if new_file_mode_as(new_files, &binding) != OwnedFsWriteMode::Bound {
            return Err(not_dispatched(
                "this new file cannot be created bound to the checked directory",
            ));
        }
        create(new_files, &binding, &content)
    };
    blocking(write).await
}

fn write_existing(binding: &OwnedFsBinding, content: &str) -> Result<()> {
    let file = open_bound(
        binding,
        OpenFlags::WRONLY,
        "the file changed before it was written",
        false,
    )?;
    let written = file
        .truncate(0)
        .map_err(OrreryError::from)
        .and_then(|()| write_all(|bytes, at| file.write(bytes, Some(at)), content));
    file.close()?;
    written
}

/// How a write of a new file can be carried out, decided before it is authorized and recorded:
/// `Bound` when its directory exists (`write_bound`); `Compatibility` (`write_compatibility`, best
/// effort, outside the identity-bound guarantee, #1034) when directories must be made first;
/// `Refused` on Linux without a usable `/proc/self/fd`.
///
/// A new file whose directories must be made first is still created anchored to the checked
/// directory, each directory made and opened through the one above it. But
/// the directories it makes are checked only for type and device, which does not prove they stay
/// inside the authorized tree, so it is recorded as `compatibility`, never as proof (#1034
/// review, as for SSH hosts in #1032).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnedFsWriteMode {
    Bound,
    Compatibility,
    Refused,
}

/// How this system creates a file bound to a checked directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NewFiles {
    /// Linux: through `/proc/self/fd/N/name`, where `/proc` is mounted.
    #[cfg(target_os = "linux")]
    ProcFd,
    /// macOS and Windows: one native call.
    #[cfg_attr(target_os = "linux", allow(dead_code, reason = "Linux runs its tests"))]
    Native,
}

impl NewFiles {
    fn here() -> Self {
        #[cfg(target_os = "linux")]
        return NewFiles::ProcFd;
        #[cfg(not(target_os = "linux"))]
        return NewFiles::Native;
    }
}

pub fn new_file_mode(binding: &OwnedFsBinding) -> OwnedFsWriteMode {
    new_file_mode_as(NewFiles::here(), binding)
}

fn new_file_mode_as(new_files: NewFiles, binding: &OwnedFsBinding) -> OwnedFsWriteMode {
    if binding.exists {
        return OwnedFsWriteMode::Bound;
    }
    match new_files {
        #[cfg(target_os = "linux")]
        NewFiles::ProcFd if identity_now("/proc/self/fd").is_none() => return OwnedFsWriteMode::Refused,
        #[cfg(target_os = "linux")]
        NewFiles::ProcFd => {}
        NewFiles::Native => {}
    }
    if binding.anchor == dirname(&binding.io) {
        OwnedFsWriteMode::Bound
    } else {
        OwnedFsWriteMode::Compatibility
    }
}

/// The compatibility path for a new file the strict path cannot bind (#1034): best effort,
/// dispatched and recorded as such by the caller, never in place of a bound write.
///
/// Once started it goes on to its end, whether or not the caller waits for it.
pub async fn write_compatibility(binding: &OwnedFsBinding, content: &str) -> Result<()> {
    write_compatibility_as(NewFiles::here(), binding, content).await
}

async fn write_compatibility_as(new_files: NewFiles, binding: &OwnedFsBinding, content: &str) -> Result<()> {
    let (binding, content) = (binding.clone(), string::to_utf8(content).into_owned());
    let write = move || {
        if binding.exists || new_file_mode_as(new_files, &binding) != OwnedFsWriteMode::Compatibility {
            return Err(not_dispatched(
                "the compatibility path is only for a new file the strict path cannot bind",
            ));
        }
        // Anchored to the checked directory all the same, only not counted as proof.
        create(new_files, &binding, &content)
    };
    blocking(write).await
}

fn create(new_files: NewFiles, binding: &OwnedFsBinding, content: &str) -> Result<()> {
    match new_files {
        #[cfg(target_os = "linux")]
        NewFiles::ProcFd => proc_fd::create_bound(binding, content),
        NewFiles::Native => create_native(binding, content),
    }
}

/// macOS and Windows (#1034): the whole creation in one call, through handles from the checked
/// anchor. On Windows each directory is made by a handle-relative create that returns the very
/// directory made; on macOS through `mkdirat` and `openat`, with the same caveat as Linux.
fn create_native(binding: &OwnedFsBinding, content: &str) -> Result<()> {
    let names: Vec<_> = missing_directories(binding)?.into_iter().map(string::to_utf8).collect();
    let created = orrery_sys::owned_fs_native::create(
        &string::to_utf8(&binding.anchor),
        &binding.identity,
        &names,
        &string::to_utf8(basename(&binding.io)),
        content.as_bytes(),
    );
    match created {
        Ok(result) => native_outcome(result),
        // It refused its arguments before doing anything.
        Err(error) => Err(without_effect(OrreryError::plain(error.to_string()))),
    }
}

/// What the native call's answer says about the effect.
fn native_outcome(result: orrery_sys::owned_fs_native::OwnedFsNativeResult) -> Result<()> {
    use orrery_sys::owned_fs_native::OwnedFsNativeResult as Native;
    match result {
        Native::Created => Ok(()),
        Native::NotDispatched(reason) => Err(not_dispatched(reason)),
        Native::NoEffect(message) => Err(without_effect(OrreryError::plain(message))),
        // Anything after a directory or the file was made: the effect is unknown.
        Native::EffectUnknown(message) => Err(OrreryError::plain(message)),
    }
}

/// The names of the directories between the anchor and the new file, nearest the anchor first.
fn missing_directories(binding: &OwnedFsBinding) -> Result<Vec<&str>> {
    let mut missing = Vec::new();
    let mut dir = dirname(&binding.io);
    while dir != binding.anchor {
        if dirname(dir) == dir {
            return Err(not_dispatched(
                "the file is not under the directory it was authorized for",
            ));
        }
        missing.push(basename(dir));
        dir = dirname(dir);
    }
    missing.reverse();
    Ok(missing)
}

/// Write all of `content` from the start of the file: a short write is continued, never taken as
/// done. `write` takes bytes and where they go, and answers how many of them it wrote.
fn write_all(write: impl Fn(&[u8], u64) -> orrery_sys::SysResult<usize>, content: &str) -> Result<()> {
    let bytes = content.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        let written = write(&bytes[at..], at as u64)?;
        if written == 0 {
            return Err(OrreryError::plain(
                "the write stopped before all of the content was written",
            ));
        }
        at += written;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod proc_fd {
    use std::os::fd::AsRawFd;

    use super::*;

    /// The anchor (the nearest existing directory) is opened as a
    /// directory and checked by identity on the descriptor. Each missing directory is made through
    /// the open directory above it, as `mkdirat` would, and opened through it without following a
    /// link; its descriptor must show a directory on the anchor's device. The file is created
    /// exclusively through the last open directory (`/proc/self/fd/N/name`, which the kernel
    /// resolves through that descriptor). Nothing is made anywhere but under the checked anchor.
    /// With the directory already there this is the guaranteed (`Bound`) path; with directories to
    /// make it is `Compatibility`, since those are checked only for type and device (`new_file_mode`).
    pub(super) fn create_bound(binding: &OwnedFsBinding, content: &str) -> Result<()> {
        const CHANGED: &str = "the directory changed before the file was created";
        let directory = OpenFlags::RDONLY | OpenFlags::DIRECTORY | OpenFlags::NOFOLLOW;
        let missing = missing_directories(binding)?;
        let mut dir = sync::open(&binding.anchor, directory).map_err(|error| {
            if error.is("ENOENT") || error.is("ENOTDIR") || error.is("ELOOP") {
                not_dispatched(CHANGED)
            } else {
                without_effect(error)
            }
        })?;
        // Once a directory is made, no later failure is "no effect".
        let mut made = false;
        let refuse = |made: bool, reason: &str| {
            if made {
                OrreryError::plain(format!("{reason}, after a directory was made for it"))
            } else {
                not_dispatched(reason)
            }
        };
        let created = (|| {
            let anchor = dir.stat()?;
            if !anchor.is_directory() || !is_the(&binding.identity, &anchor) {
                return Err(not_dispatched(CHANGED));
            }
            // The descriptor must really be reachable as that directory through /proc: else nothing is made.
            if identity_now(&reached(&dir)).as_ref() != Some(&binding.identity) {
                return Err(without_effect(OrreryError::plain(
                    "the open directory cannot be reached through /proc/self/fd",
                )));
            }
            for name in missing {
                let at = format!("{}/{name}", reached(&dir));
                // A mkdir that failed made nothing.
                sync::mkdir(&at).map_err(|error| match made {
                    _ if error.is("EEXIST") => refuse(made, "a directory appeared before the file was created"),
                    true => error.into(),
                    false => without_effect(error),
                })?;
                made = true;
                let next = sync::open(&at, directory).map_err(|error| {
                    OrreryError::plain(
                        "a directory made for the file could not be opened through the directory above it",
                    )
                    .with_cause(error)
                })?;
                if let Err(error) = made_directory(&next, &anchor) {
                    next.close()?;
                    return Err(error);
                }
                std::mem::replace(&mut dir, next).close()?;
            }
            let file = sync::open_mode(
                format!("{}/{}", reached(&dir), basename(&binding.io)),
                OpenFlags::WRONLY | OpenFlags::CREAT | OpenFlags::EXCL | safe_open(),
                0o666,
            )
            // An exclusive create that failed made nothing.
            .map_err(|error| match made {
                _ if error.is("EEXIST") || error.is("ELOOP") => refuse(made, "a file appeared before it was created"),
                true => error.into(),
                false => without_effect(error),
            })?;
            let written = write_all(|bytes, at| file.write(bytes, Some(at)), content);
            file.close()?;
            written
        })();
        dir.close()?;
        created
    }

    /// The open directory by a name that the kernel resolves through its descriptor.
    fn reached(dir: &File) -> String {
        format!("/proc/self/fd/{}", dir.as_std().as_raw_fd())
    }

    /// A directory on the anchor's device: not a link (`O_NOFOLLOW`), not a mount point.
    fn made_directory(next: &File, anchor: &orrery_sys::fs::Stat) -> Result<()> {
        let stats = next.stat()?;
        let id = FileId::of(&stats).filter(|_| stats.is_directory() && stats.dev == anchor.dev);
        let Some(id) = id else {
            return Err(OrreryError::plain(
                "what was opened in place of a directory made for the file is not that directory",
            ));
        };
        if identity_now(&reached(next)) != Some(id.to_string()) {
            return Err(OrreryError::plain(
                "a directory made for the file cannot be reached through /proc/self/fd",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
