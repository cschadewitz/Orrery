//! `fs.stat(path, { bigint: true })`: which file a path names right now.

use std::fmt;
use std::fs::Metadata;

use orrery_base::{NodeResult, Result};

/// Device and inode, written `dev:ino`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.dev, self.ino)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    File,
    Directory,
    /// A link (only from [`lstat`]), a FIFO, a socket or a device.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    pub kind: FileKind,
    pub id: FileId,
    pub nlink: u64,
    pub size: u64,
    /// Permission bits and file type; 0 on Windows.
    pub mode: u32,
    /// `None` on Windows.
    pub uid: Option<u32>,
}

impl FileStat {
    pub fn is_file(&self) -> bool {
        self.kind == FileKind::File
    }

    pub fn is_dir(&self) -> bool {
        self.kind == FileKind::Directory
    }

    /// The identity, unless the file system has none to give (`ino === 0n`).
    pub fn identity(&self) -> Option<FileId> {
        (self.id.ino != 0).then_some(self.id)
    }

    /// Owned by this process's user and not writable by group or others; false with no uid (Windows).
    #[cfg(unix)]
    pub fn owned_privately(&self) -> bool {
        self.uid == Some(rustix::process::getuid().as_raw()) && self.mode & 0o022 == 0
    }

    #[cfg(unix)]
    pub fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        FileStat {
            kind: kind(meta),
            id: FileId {
                dev: meta.dev(),
                ino: meta.ino(),
            },
            nlink: meta.nlink(),
            size: meta.size(),
            mode: meta.mode(),
            uid: Some(meta.uid()),
        }
    }

    /// Without an identity until orrery-sys reads it: every check that needs one refuses.
    #[cfg(windows)]
    pub fn of(meta: &Metadata) -> Self {
        FileStat {
            kind: kind(meta),
            id: FileId { dev: 0, ino: 0 },
            nlink: 0,
            size: meta.len(),
            mode: 0,
            uid: None,
        }
    }
}

fn kind(meta: &Metadata) -> FileKind {
    if meta.is_file() {
        FileKind::File
    } else if meta.is_dir() {
        FileKind::Directory
    } else {
        FileKind::Other
    }
}

/// `statSync`: links followed.
pub fn stat_sync(path: &str) -> Result<FileStat> {
    std::fs::metadata(path)
        .node("stat", path)
        .map(|meta| FileStat::of(&meta))
}

/// `lstatSync`: the entry itself.
pub fn lstat_sync(path: &str) -> Result<FileStat> {
    std::fs::symlink_metadata(path)
        .node("lstat", path)
        .map(|meta| FileStat::of(&meta))
}

/// `await stat(path)`.
pub async fn stat(path: &str) -> Result<FileStat> {
    tokio::fs::metadata(path)
        .await
        .node("stat", path)
        .map(|meta| FileStat::of(&meta))
}

/// `await lstat(path)`.
pub async fn lstat(path: &str) -> Result<FileStat> {
    tokio::fs::symlink_metadata(path)
        .await
        .node("lstat", path)
        .map(|meta| FileStat::of(&meta))
}
