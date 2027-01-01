//! What makes a user's home private on Windows, for tests that are about something else: there a home does
//! not open without it, and the real one belongs to the daemon (orrery-daemon/src/store_privacy.rs).

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_store::{EntryKind, PrivateCopyBackend};

/// Creates a directory as any other, and takes each for private.
struct TakenForPrivate;

#[async_trait(?Send)]
impl PrivateCopyBackend for TakenForPrivate {
    async fn mkdir(&self, path: &str) -> Result<()> {
        Ok(orrery_sys::fs::mkdir(path).await?)
    }
    async fn private_root(&self, _: &str) -> Result<bool> {
        Ok(true)
    }
    async fn private_entry(&self, _: &str, _: EntryKind) -> Result<bool> {
        Ok(true)
    }
}

/// For `UserMemoryHomeOptions::privacy`: nothing but on Windows, where the modes of files say nothing.
pub fn privacy() -> Option<Rc<dyn PrivateCopyBackend>> {
    cfg!(windows).then(|| Rc::new(TakenForPrivate) as _)
}
