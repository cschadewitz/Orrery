//! `uv_kill`.

use std::os::windows::io::{BorrowedHandle, FromRawHandle, OwnedHandle};

use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, STILL_ACTIVE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_BASIC_INFORMATION, PROCESS_QUERY_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

use super::{last_error, raw};
use crate::error::system_code;

const SIGNALS: i32 = 23;
const SIGINT: i32 = 2;
const SIGQUIT: i32 = 3;
const SIGKILL: i32 = 9;
const SIGTERM: i32 = 15;

fn code(error: u32) -> &'static str {
    system_code(error as i32)
}

/// Ends a process, or only looks whether it is there. Windows has no other signals.
pub fn kill(pid: i32, signal: i32) -> Result<(), &'static str> {
    let owned;
    let handle = if pid == 0 {
        // SAFETY: answers a constant that stands for this process and needs no closing.
        unsafe { GetCurrentProcess() }
    } else {
        // SAFETY: takes three numbers.
        let handle = unsafe {
            OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid as u32,
            )
        };
        if handle.is_null() {
            let error = last_error();
            return Err(if error == ERROR_INVALID_PARAMETER {
                "ESRCH"
            } else {
                code(error)
            });
        }
        // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
        owned = unsafe { OwnedHandle::from_raw_handle(handle) };
        raw(&owned)
    };
    if !(0..SIGNALS).contains(&signal) {
        return Err("EINVAL");
    }
    let mut status = 0;
    match signal {
        SIGQUIT | SIGTERM | SIGKILL | SIGINT => {
            // SAFETY: `handle` is open until the end of this function.
            if unsafe { TerminateProcess(handle, 1) } != 0 {
                return Ok(());
            }
            let error = last_error();
            if error == ERROR_ACCESS_DENIED {
                // A process that has already ended answers this. Its status says so, unless it chose the
                // number that means "still running"; then whether it can be waited for does.
                // SAFETY: `handle` is open and `status` is a live local.
                let answered = unsafe { GetExitCodeProcess(handle, &mut status) };
                if answered != 0 && status != STILL_ACTIVE as u32 {
                    return Err("ESRCH");
                }
                // SAFETY: `handle` is open.
                if unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0 {
                    return Err("ESRCH");
                }
            }
            Err(code(error))
        }
        0 => {
            // SAFETY: `handle` is open and `status` is a live local.
            if unsafe { GetExitCodeProcess(handle, &mut status) } == 0 {
                return Err(code(last_error()));
            }
            if status != STILL_ACTIVE as u32 {
                return Err("ESRCH");
            }
            // SAFETY: `handle` is open.
            match unsafe { WaitForSingleObject(handle, 0) } {
                WAIT_OBJECT_0 => Err("ESRCH"),
                WAIT_FAILED => Err(code(last_error())),
                WAIT_TIMEOUT => Ok(()),
                _ => Err("UNKNOWN"),
            }
        }
        _ => Err("ENOSYS"),
    }
}

/// Returns once the process of `handle` has ended.
pub fn until_ended(handle: BorrowedHandle<'_>) {
    // SAFETY: the handle is open for as long as it is borrowed.
    unsafe { WaitForSingleObject(raw(&handle), INFINITE) };
}

/// `uv_os_getppid`.
pub fn parent() -> u32 {
    let mut info = PROCESS_BASIC_INFORMATION::default();
    // SAFETY: `info` is a live local of the type and size that this class fills in, the length may be null,
    // and the process handle is a constant.
    let status = unsafe {
        NtQueryInformationProcess(
            GetCurrentProcess(),
            ProcessBasicInformation,
            (&raw mut info).cast(),
            size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            std::ptr::null_mut(),
        )
    };
    if status < 0 {
        return u32::MAX;
    }
    info.InheritedFromUniqueProcessId as u32
}
