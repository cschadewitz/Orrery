//! The Windows half of Node's `os`.

use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::Once;

use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessorPerformanceInformation};
use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2,
};
use windows_sys::Win32::Networking::WinSock::{GetHostNameW, WSADATA, WSAStartup};
use windows_sys::Win32::Security::TOKEN_READ;
use windows_sys::Win32::System::SystemInformation::{
    GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOW, SYSTEM_INFO,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::{GetUserNameW, SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION};
use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;

use super::{from_wide, last_error, raw};
use crate::error::system_code;
use crate::os::{CpuTimes, Memory, UserInfo};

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

/// `uv_cpu_info`. A kernel time has the idle time in it, and the time of interrupts too.
pub fn cpu_times() -> Vec<CpuTimes> {
    // SAFETY: all-zero bytes are a valid value of this plain structure.
    let mut machine: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `machine` is a live local, which the call fills in.
    unsafe { GetSystemInfo(&mut machine) };
    let mut processors =
        vec![SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION::default(); machine.dwNumberOfProcessors as usize];
    let size = size_of_val(processors.as_slice()) as u32;
    let mut written = 0;
    // SAFETY: the pointer and the size are of the same live buffer.
    let status = unsafe {
        NtQuerySystemInformation(
            SystemProcessorPerformanceInformation,
            processors.as_mut_ptr().cast(),
            size,
            &mut written,
        )
    };
    if status < 0 || written != size {
        return Vec::new();
    }
    // The system counts in units of 100 ns.
    const MILLISECOND: i64 = 10_000;
    let times = processors.iter().map(|one| CpuTimes {
        user: one.UserTime / MILLISECOND,
        nice: 0,
        sys: (one.KernelTime - one.IdleTime) / MILLISECOND,
        idle: one.IdleTime / MILLISECOND,
        // The second of the reserved numbers is `InterruptTime`.
        irq: one.Reserved1[1] / MILLISECOND,
    });
    times.collect()
}

/// `uv_get_total_memory`, `uv_get_available_memory` and `uv_get_free_memory`: the last two are one number here.
pub fn memory() -> Memory {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..MEMORYSTATUSEX::default()
    };
    // SAFETY: `status` is a live local that says its own size.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Memory::default();
    }
    Memory {
        total: status.ullTotalPhys,
        available: status.ullAvailPhys,
        free: status.ullAvailPhys,
    }
}

/// The indexes of the interfaces of the loopback type.
pub fn loopback_interfaces() -> std::io::Result<Vec<u32>> {
    let mut table = std::ptr::null_mut();
    // SAFETY: `table` is a live local, which the call fills in when it succeeds.
    let answer = unsafe { GetIfTable2(&mut table) };
    if answer != 0 {
        return Err(std::io::Error::from_raw_os_error(answer as i32));
    }
    // SAFETY: the call succeeded, so the table is live until it is freed below, and has as many rows from
    // its first on as it says. The pointer to the first row is taken without a reference to the one-row
    // array the type declares.
    let rows: &[MIB_IF_ROW2] =
        unsafe { std::slice::from_raw_parts((&raw const (*table).Table).cast(), (*table).NumEntries as usize) };
    let loopback = rows.iter().filter(|row| row.Type == IF_TYPE_SOFTWARE_LOOPBACK);
    let found = loopback.map(|row| row.InterfaceIndex).collect();
    // SAFETY: the table came from `GetIfTable2`, and `rows` is not used after this.
    unsafe { FreeMibTable(table.cast()) };
    Ok(found)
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
