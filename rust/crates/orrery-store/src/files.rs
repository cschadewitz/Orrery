//! What the file stores share on top of [`orrery_sys::fs`].

use orrery_base::{NodeResult as _, Result, node_path};
use orrery_sys::fs::{self, FileHandle, OpenFlags, Stat};
use orrery_sys::{SysResult, SysResultExt as _};

/// `.catch(ignoreMissing)`: a file that is not there is already gone.
pub(crate) fn ignore_missing(result: SysResult<()>) -> SysResult<()> {
    result.unless("ENOENT").map(|_| ())
}

/// `stat(path)`, or `None` when there is no such file.
pub(crate) async fn stat(path: &str) -> SysResult<Option<Stat>> {
    fs::stat(path).await.unless("ENOENT")
}

/// Which file this is and whether it changed: `dev`, `ino`, `size`, `mtime` and `ctime`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub identity: (u64, u64),
    pub size: u64,
    pub modified: i128,
    pub changed: i128,
}

impl From<&Stat> for Fingerprint {
    fn from(stat: &Stat) -> Self {
        Fingerprint {
            identity: (stat.dev, stat.ino),
            size: stat.size,
            modified: stat.mtime_ns,
            changed: stat.ctime_ns,
        }
    }
}

/// How to open a file that must exist, to confirm and sync it. `FlushFileBuffers` needs a writable
/// handle, so this is `r+` on Windows, which creates and cuts nothing, and `r` elsewhere.
pub(crate) const READ_TO_SYNC: OpenFlags = if cfg!(windows) { OpenFlags::R_PLUS } else { OpenFlags::R };

/// `length` bytes from `position`; fewer only at the end of the file.
pub(crate) async fn read_at(handle: &FileHandle, position: u64, length: usize) -> SysResult<Vec<u8>> {
    let mut bytes = handle.read(length, Some(position)).await?;
    while bytes.len() < length {
        let more = handle
            .read(length - bytes.len(), Some(position + bytes.len() as u64))
            .await?;
        if more.is_empty() {
            break;
        }
        bytes.extend(more);
    }
    Ok(bytes)
}

/// Sync `dir` and every directory above it. POSIX directory-entry durability includes newly created
/// ancestors. Windows guarantees file synchronization only.
pub(crate) async fn sync_directories(dir: &str) -> SysResult<()> {
    if cfg!(windows) {
        return Ok(());
    }
    let mut dir = dir.to_owned();
    fs::blocking(move || {
        loop {
            fs::sync::open(&dir, OpenFlags::R)?.sync()?;
            let parent = node_path::dirname(&dir).to_owned();
            if parent == dir {
                return Ok(());
            }
            dir = parent;
        }
    })
    .await
}

/// `Buffer.lastIndexOf("\n") + 1`: where the newline-terminated lines end.
pub(crate) fn committed_end(bytes: &[u8]) -> usize {
    memchr::memrchr(b'\n', bytes).map_or(0, |at| at + 1)
}

/// Random text for a scratch name no other writer uses. A pid alone is not enough: two writers in
/// one process, or a pid reused after a crash, would share one path and rename each other's bytes
/// into place.
pub(crate) fn scratch_tag() -> Result<String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random)
        .map_err(std::io::Error::from)
        .node_call("getrandom")?;
    Ok(hex::encode(random))
}

/// The private name a new version of `file` is written under before it is put in place.
pub(crate) fn scratch_name(file: &str) -> Result<String> {
    Ok(format!("{file}.{}.{}.tmp", std::process::id(), scratch_tag()?))
}
