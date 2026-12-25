//! What the Windows halves of this crate share.

pub mod os;
pub mod process;

use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows_sys::Win32::Foundation::{GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::CreateFileW;

/// A Win32 error number.
pub type Win32Error = u32;

/// The error of the call that just failed on this thread.
pub fn last_error() -> Win32Error {
    // SAFETY: reads a number the system keeps for this thread.
    unsafe { GetLastError() }
}

/// Text as the NUL-terminated UTF-16 that the wide calls take.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A path as the NUL-terminated UTF-16 that the wide calls take, unchanged.
pub fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// A path as Node hands it to the system: absolute, normal and in the `\\?\` form, so it may be long.
pub fn namespaced(path: &Path) -> Vec<u16> {
    wide(&crate::path::win32::to_namespaced_path(&path.to_string_lossy()))
}

/// `CreateFileW` with no security attributes and no template.
pub fn create_file(
    path: &[u16],
    access: u32,
    share: u32,
    disposition: u32,
    attributes: u32,
) -> Result<OwnedHandle, Win32Error> {
    debug_assert_eq!(path.last(), Some(&0));
    // SAFETY: `path` is a live NUL-terminated string, and the two pointers that may be null are.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            share,
            std::ptr::null(),
            disposition,
            attributes,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The raw handle of anything that has one.
pub fn raw(handle: &impl AsRawHandle) -> HANDLE {
    handle.as_raw_handle()
}

/// Text up to the first NUL, or all of it.
pub fn from_wide(units: &[u16]) -> String {
    let end = units.iter().position(|unit| *unit == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}
