//! Which file a path names right now, as a decision binds to it: `dev:ino` of a `bigint` stat.

use std::fmt;

use orrery_sys::fs::Stat;

/// Device and inode, written `dev:ino`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

impl FileId {
    /// The identity, unless the file system has none to give (`ino === 0n`).
    pub fn of(stat: &Stat) -> Option<Self> {
        (stat.ino != 0).then_some(FileId {
            dev: stat.dev,
            ino: stat.ino,
        })
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.dev, self.ino)
    }
}
