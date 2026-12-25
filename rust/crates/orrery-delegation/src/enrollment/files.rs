//! Enrollment's files: private to this user, and on disk before the next step.

use orrery_base::{Result, node_path};
use orrery_sys::crypto;
use orrery_sys::fs::{OpenFlags, WriteOptions, sync as fs};

/// Replace `file` with `text`: written aside and flushed, renamed into place, and the directory flushed so
/// the rename itself survives power loss. With `durable`, a directory that cannot be flushed fails: the
/// caller's ordering depends on it. Without, it is best effort.
pub fn write_atomic(file: &str, text: &str, durable: bool) -> Result<()> {
    // Credential and enrollment records live under auth/: private to this user, whatever the umask.
    let dir = node_path::dirname(file);
    fs::mkdir_all_mode(dir, 0o700)?;
    let temp = format!("{file}.{}.tmp", crypto::random_uuid());
    write_new(&temp, text)?;
    fs::rename(&temp, file)?;
    sync_dir(dir, durable)
}

/// A new file only this user reads, on disk before this returns.
pub fn write_new(file: &str, text: &str) -> orrery_sys::SysResult<()> {
    let options = WriteOptions {
        flush: true,
        ..WriteOptions::new_file(0o600)
    };
    fs::write_file_with(file, text, options)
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
