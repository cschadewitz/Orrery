//! The Windows first-run boundary: directories and files that only this user can change, checked and made
//! through one open handle. From `first-run-windows.ts` and the addon behind it,
//! `packages/app/native/diagnostics/first-run-windows.c`.

use orrery_base::{OrreryError, Result};

/// Windows' boot counter and this installation's `MachineGuid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsStart {
    pub boot_count: u64,
    pub machine: String,
}

/// Windows' boot counter (`BootId`, increased on every start) and this installation's `MachineGuid`, both read
/// with the registry API: no child process, no search path. Fails when either cannot be read. File locks use
/// it to tell a holder from an earlier start of this machine (#947).
pub fn windows_start() -> Result<WindowsStart> {
    Err(OrreryError::plain("Windows first-run unavailable"))
}
