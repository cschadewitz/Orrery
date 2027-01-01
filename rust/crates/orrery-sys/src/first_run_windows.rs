//! The Windows first-run boundary: directories and files that only this user can change, checked and made
//! through one open handle. From `packages/protocol/src/first-run-windows.ts`, with what was an addon there
//! (`packages/app/native/diagnostics/first-run-windows.c`) in `windows/first_run.rs`.
//!
//! Elsewhere every call answers "Windows first-run unavailable", as loading the addon did.

use orrery_base::{OrreryError, Result};

use crate::crypto::is_uuid;

/// A directory or file, by what no other one has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsDirectory {
    pub path: String,
    pub dev: String,
    pub ino: String,
    pub uid: String,
}

/// What a directory has to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowsDirectoryMode {
    /// The user's own, and nobody else may use it.
    #[default]
    Directory,
    /// The user's own, and nobody else may change it.
    Project,
    /// Nobody else may change it.
    Parent,
}

#[cfg(not(windows))]
mod native {
    //! What [`super`] calls, where there is no such thing.

    use super::{OrreryError, WindowsDirectory};

    #[derive(Debug)]
    pub struct Missing;

    impl From<Missing> for OrreryError {
        fn from(_: Missing) -> Self {
            OrreryError::plain("Windows first-run unavailable")
        }
    }

    type Answer<T> = Result<T, Missing>;

    fn unavailable<T>() -> Answer<T> {
        Err(Missing)
    }

    #[derive(Debug)]
    pub enum Lock {}

    impl Lock {
        pub fn retain(&mut self) -> Answer<()> {
            match *self {}
        }

        pub fn release(&mut self) -> Answer<()> {
            match *self {}
        }
    }

    pub fn select(_: &str, _: bool, _: bool) -> Answer<WindowsDirectory> {
        unavailable()
    }

    pub fn make_directory(_: &str, _: Option<&WindowsDirectory>) -> Answer<WindowsDirectory> {
        unavailable()
    }

    pub fn read(_: &str, _: u32) -> Answer<String> {
        unavailable()
    }

    pub fn file(_: &str) -> Answer<WindowsDirectory> {
        unavailable()
    }

    pub fn write(_: &str, _: &str, _: bool) -> Answer<()> {
        unavailable()
    }

    pub fn lock(_: &WindowsDirectory) -> Answer<Lock> {
        unavailable()
    }

    pub fn boot_count() -> Answer<u32> {
        unavailable()
    }

    pub fn machine_guid() -> Answer<String> {
        unavailable()
    }
}
#[cfg(windows)]
use crate::windows::first_run as native;

/// Whether the boundary is there: only on Windows. In TypeScript the addon could also be missing.
pub fn windows_available() -> bool {
    cfg!(windows)
}

pub fn windows_directory(path: &str, mode: WindowsDirectoryMode) -> Result<WindowsDirectory> {
    let private = mode == WindowsDirectoryMode::Directory;
    let owned = mode != WindowsDirectoryMode::Parent;
    Ok(native::select(path, private, owned)?)
}

/// Makes a directory that only this user may use. With `parent`, only when that is still the same directory.
pub fn windows_private_child(path: &str, parent: Option<&WindowsDirectory>) -> Result<WindowsDirectory> {
    Ok(native::make_directory(path, parent)?)
}

pub fn windows_read(path: &str, limit: u32) -> Result<String> {
    Ok(native::read(path, limit)?)
}

pub fn windows_file(path: &str) -> Result<WindowsDirectory> {
    Ok(native::file(path)?)
}

/// Writes a new file, or with `replace` one that may be there.
pub fn windows_write(path: &str, text: &str, replace: bool) -> Result<()> {
    Ok(native::write(path, text, replace)?)
}

/// The writer lock of a first-run workspace.
#[derive(Debug)]
pub struct WindowsLock(native::Lock);

impl WindowsLock {
    /// Keeps the lock until the process is gone.
    pub fn retain(&mut self) -> Result<()> {
        Ok(self.0.retain()?)
    }

    pub fn release(&mut self) -> Result<()> {
        Ok(self.0.release()?)
    }
}

pub fn windows_lock(workspace: &WindowsDirectory) -> Result<WindowsLock> {
    Ok(WindowsLock(native::lock(workspace)?))
}

/// Windows' boot counter and this installation's `MachineGuid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsStart {
    pub boot_count: u64,
    pub machine: String,
}

/// Windows' boot counter alone, or `None` where it cannot be read: also on every other system.
pub fn windows_boot_count() -> Option<u64> {
    native::boot_count().ok().map(u64::from)
}

/// Windows' boot counter (`BootId`, increased on every start) and this installation's `MachineGuid`, both read
/// with the registry API: no child process, no search path. Fails when either cannot be read. File locks use
/// it to tell a holder from an earlier start of this machine (#947).
pub fn windows_start() -> Result<WindowsStart> {
    let boot_count = u64::from(native::boot_count()?);
    let machine = native::machine_guid()?.to_lowercase();
    if !is_uuid(&machine) || machine == "00000000-0000-0000-0000-000000000000" {
        return Err(OrreryError::plain("Windows first-run host unavailable"));
    }
    Ok(WindowsStart { boot_count, machine })
}
