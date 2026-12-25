//! Where private copies of a store may be written on this platform (#897), from
//! packages/cli/src/store-privacy.ts, and the owner's user-memory home, from memory-home.ts.
//!
//! Windows: the store's private records (the execution key among them) are copied only into
//! directories the first-run boundary creates with an owner-only protected DACL, and every copied
//! directory and file is then verified owner-only and owned by this user. Windows lets anyone with
//! "bypass traverse checking" reach a child by path, so a private parent alone is not enough.
//! Without the native boundary the copy is refused, never made unverified.
//!
//! POSIX: `None`, meaning the store crate's owner-only backups directory.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_memory::OpenHome;
use orrery_store::{EntryKind, PrivateCopyBackend, UserMemoryHomeOptions, open_user_memory_home, user_memory_home_dir};
use orrery_sys::first_run_windows::{WindowsDirectoryMode, windows_directory, windows_file, windows_private_child};

struct WindowsPrivateCopy;

#[async_trait(?Send)]
impl PrivateCopyBackend for WindowsPrivateCopy {
    async fn mkdir(&self, path: &str) -> Result<()> {
        windows_private_child(path, None).map(drop)
    }

    async fn private_root(&self, path: &str) -> Result<bool> {
        Ok(windows_directory(path, WindowsDirectoryMode::Directory).is_ok())
    }

    async fn private_entry(&self, path: &str, kind: EntryKind) -> Result<bool> {
        Ok(match kind {
            EntryKind::Dir => windows_directory(path, WindowsDirectoryMode::Directory).is_ok(),
            EntryKind::File => windows_file(path).is_ok(),
        })
    }
}

pub fn store_privacy() -> Option<Rc<dyn PrivateCopyBackend>> {
    cfg!(windows).then(|| Rc::new(WindowsPrivateCopy) as Rc<dyn PrivateCopyBackend>)
}

/// Opens the user-memory home of the daemon's owner (#1394, experimental flag `project-memory`; ADR
/// 0012): on Windows through the first-run boundary, which creates the home with a protected
/// owner-only DACL and checks it on every open; on POSIX with owner-only modes. `None` when the
/// account has no home.
pub fn daemon_memory_home(owner: &'static str) -> Result<Option<OpenHome>> {
    let Some(dir) = user_memory_home_dir(&Default::default())? else {
        return Ok(None);
    };
    Ok(Some(Rc::new(move || {
        let dir = dir.clone();
        Box::pin(async move {
            let options = UserMemoryHomeOptions {
                privacy: store_privacy(),
                ..UserMemoryHomeOptions::default()
            };
            open_user_memory_home(&dir, owner, options).await
        })
    })))
}
