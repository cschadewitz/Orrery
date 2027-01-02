//! Enrollment's files: private to this user, and on disk before the next step.

use orrery_base::{Result, node_path};
use orrery_js::regexp;
use orrery_protocol::REMOTE_ENROLLMENT_PURPOSES;
use orrery_sys::crypto;
use orrery_sys::fs::{OpenFlags, RmOptions, sync as fs};

/// Replace `file` with `text`: written aside and flushed, renamed into place, and the directory flushed so
/// the rename itself survives power loss. With `durable`, a directory that cannot be flushed fails: the
/// caller's ordering depends on it. Without, it is best effort.
pub fn write_atomic(file: &str, text: &str, durable: bool) -> Result<()> {
    // Credential and enrollment records live under auth/: private to this user, whatever the umask.
    let dir = node_path::dirname(file);
    fs::mkdir_all_mode(dir, 0o700)?;
    let temp = format!("{file}.{}.tmp", crypto::random_uuid());
    write_new(&temp, text)?;
    fs::rename(&temp, file).inspect_err(|_| {
        // It may hold a credential, and nothing else would remove it before the next enrollment.
        let _ = fs::rm(&temp, RmOptions::force());
    })?;
    sync_dir(dir, durable)
}

/// Remove what an enrollment of this remote wrote aside and was killed before renaming: it may hold a
/// credential. Only under the remote's enrollment lock, which every such write is made under, so none of
/// these is still being written. Another remote's files never match: an id has no dot. Best effort: a
/// leftover that cannot be removed does not refuse the enrollment.
pub fn clear_written_aside(dir: &str, remote_id: &str) {
    // The next enrollment tries again.
    let Ok(names) = fs::readdir_where(dir, |name| written_aside(name, remote_id)) else {
        return;
    };
    for name in names {
        let _ = fs::rm(node_path::join(&[dir, &name]), RmOptions::force());
    }
}

/// Whether `name` is what [`write_atomic`] writes aside for a record, journal or token file of this remote,
/// for any purpose.
fn written_aside(name: &str, remote_id: &str) -> bool {
    let Some(rest) = name.strip_prefix(remote_id) else {
        return false;
    };
    let written = |rest: &str| {
        regexp!(
            r"^(?:\.json(?:\.pending-revoke)?|\.[A-Za-z0-9_-]{12}\.token)\.[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\.tmp$"
        )
        .test(rest)
    };
    let of_purpose = |purpose: &&str| rest.strip_prefix('.')?.strip_prefix(*purpose);
    // Both ways: a credential id may begin like a purpose.
    written(rest) || REMOTE_ENROLLMENT_PURPOSES.iter().filter_map(of_purpose).any(written)
}

/// A new file only this user reads, on disk before this returns. Removed again when it could not be written
/// in full. One that could not be created is not this call's, and may be another's: it stays.
pub fn write_new(file: &str, text: &str) -> orrery_sys::SysResult<()> {
    let created = fs::open_mode(file, OpenFlags::WX, 0o600)?;
    let written = created.write_all(text.as_bytes()).and_then(|()| created.sync());
    let closed = created.close();
    written.and(closed).inspect_err(|_| {
        let _ = fs::rm(file, RmOptions::force());
    })
}

/// Create `dir` and any missing ancestors, flushing each new directory's entry in its parent (top down), so
/// none of them can vanish in a power loss. With `durable`, a flush that fails is an error.
pub fn ensure_dir(dir: &str, durable: bool) -> Result<()> {
    let mut missing = Vec::new();
    let mut at = node_path::resolve(&[dir]);
    while !fs::exists(&at) {
        let above = node_path::dirname(&at).to_owned();
        let root = above == at;
        missing.push(at);
        if root {
            break;
        }
        at = above;
    }
    fs::mkdir_all_mode(dir, 0o700)?;
    for created in missing.iter().rev() {
        sync_dir(created, durable)?;
        sync_dir(node_path::dirname(created), durable)?;
    }
    Ok(())
}

/// Flush a directory's entries (a rename or removal in it).
pub fn sync_dir(dir: &str, durable: bool) -> Result<()> {
    let flushed = fs::open(dir, OpenFlags::R).and_then(|dir| dir.sync());
    match flushed {
        Err(error) if durable => Err(error.into()),
        _ => Ok(()),
    }
}
