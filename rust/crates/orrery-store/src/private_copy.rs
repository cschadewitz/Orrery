//! Where private copies of a store may be written, from store-format-carryover.ts. It is here and not
//! in orrery-store-format because the user-memory home uses it too.

use async_trait::async_trait;
use orrery_base::Result;
use orrery_sys::fs;
use orrery_sys::process;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    File,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EntryKind::Dir => "dir",
            EntryKind::File => "file",
        }
    }
}

/// Where the private copies may be written.
#[async_trait(?Send)]
pub trait PrivateCopyBackend {
    /// Creates one new directory, private to this user, and fails if anything is already there.
    async fn mkdir(&self, path: &str) -> Result<()>;
    /// Whether an existing directory is private to this user.
    async fn private_root(&self, path: &str) -> Result<bool>;
    /// Checks each directory and file after it is copied.
    async fn private_entry(&self, path: &str, kind: EntryKind) -> Result<bool>;
}

/// POSIX: the owner-only backups directory keeps everything under it from anyone else.
#[derive(Clone, Copy, Debug, Default)]
pub struct PosixPrivateCopy;

#[async_trait(?Send)]
impl PrivateCopyBackend for PosixPrivateCopy {
    async fn mkdir(&self, path: &str) -> Result<()> {
        Ok(fs::mkdir_mode(path, 0o700).await?)
    }

    async fn private_root(&self, path: &str) -> Result<bool> {
        let info = fs::lstat(path).await?;
        Ok(info.is_directory() && info.mode & 0o077 == 0 && Some(info.uid) == process::getuid())
    }

    async fn private_entry(&self, _path: &str, _kind: EntryKind) -> Result<bool> {
        Ok(true)
    }
}
