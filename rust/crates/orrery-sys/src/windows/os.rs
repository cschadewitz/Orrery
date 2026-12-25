//! The Windows half of Node's `os`.

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::Once;

use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Networking::WinSock::{GetHostNameW, WSADATA, WSAStartup};
use windows_sys::Win32::Security::TOKEN_READ;
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;
use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;

use super::{from_wide, last_error, raw};
use crate::error::system_code;
use crate::os::UserInfo;

/// `os.hostname()`: the name the sockets library gives, which is what libuv asks for.
pub fn hostname() -> String {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let mut data = std::mem::MaybeUninit::<WSADATA>::zeroed();
        // SAFETY: `data` is a live local of the type the call fills in. A failure shows up below.
        unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
    });
    let mut name = [0u16; 256];
    // SAFETY: the pointer and the length are of the same live buffer.
    if unsafe { GetHostNameW(name.as_mut_ptr(), name.len() as i32) } != 0 {
        return String::new();
    }
    from_wide(&name)
}

/// `os.release()`: `10.0.26100`.
pub fn release() -> String {
    // SAFETY: all-zero bytes are a valid value of this plain structure.
    let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    info.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
    // SAFETY: `info` is a live local that says its own size.
    unsafe { RtlGetVersion(&mut info) };
    format!("{}.{}.{}", info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber)
}

fn failed() -> &'static str {
    system_code(last_error() as i32)
}

/// `uv_os_get_passwd`.
pub fn user_info() -> Result<UserInfo, &'static str> {
    let mut token = std::ptr::null_mut();
    // SAFETY: `token` is a live local, and the first handle is a constant.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_READ, &mut token) } == 0 {
        return Err(failed());
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut length = 0;
    // SAFETY: a null buffer asks for the length, which goes into a live local.
    unsafe { GetUserProfileDirectoryW(raw(&token), std::ptr::null_mut(), &mut length) };
    if last_error() != ERROR_INSUFFICIENT_BUFFER {
        return Err(failed());
    }
    let mut home = vec![0u16; length as usize];
    // SAFETY: `home` has the `length` units the call may write.
    if unsafe { GetUserProfileDirectoryW(raw(&token), home.as_mut_ptr(), &mut length) } == 0 {
        return Err(failed());
    }
    let mut name = [0u16; 257];
    let mut length = name.len() as u32;
    // SAFETY: the pointer and the length are of the same live buffer.
    if unsafe { GetUserNameW(name.as_mut_ptr(), &mut length) } == 0 {
        return Err(failed());
    }
    Ok(UserInfo {
        username: from_wide(&name),
        uid: -1,
        gid: -1,
        homedir: from_wide(&home),
        shell: None,
    })
}
