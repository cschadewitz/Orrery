//! Node's `os` module, and `process.platform` and `process.arch`.

use crate::error::{NodeError, SysResult};

#[cfg(target_vendor = "apple")]
#[path = "os_macos.rs"]
mod platform;
#[cfg(windows)]
use crate::windows::os as platform;

/// `process.platform`.
pub const PLATFORM: &str = if cfg!(windows) {
    "win32"
} else if cfg!(target_vendor = "apple") {
    "darwin"
} else {
    "linux"
};

/// `process.arch`.
pub const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else if cfg!(target_arch = "x86") {
    "ia32"
} else {
    "x64"
};

/// What `os.userInfo()` answers. `uid` and `gid` are -1 and `shell` is `None` on Windows, as there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserInfo {
    pub username: String,
    pub uid: i64,
    pub gid: i64,
    pub homedir: String,
    pub shell: Option<String>,
}

/// `os.hostname()`.
pub fn hostname() -> String {
    #[cfg(unix)]
    return rustix::system::uname().nodename().to_string_lossy().into_owned();
    #[cfg(windows)]
    return platform::hostname();
}

/// `os.release()`.
pub fn release() -> String {
    #[cfg(unix)]
    return rustix::system::uname().release().to_string_lossy().into_owned();
    #[cfg(windows)]
    return platform::release();
}

fn env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// The `times` of one processor in `os.cpus()`: milliseconds since the system started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuTimes {
    pub user: i64,
    pub nice: i64,
    pub sys: i64,
    pub idle: i64,
    pub irq: i64,
}

/// The `times` of `os.cpus()`. It is empty when the system call failed, as there, and on Linux, where
/// `/proc/stat` says more and is what the daemon reads.
pub fn cpu_times() -> Vec<CpuTimes> {
    #[cfg(any(windows, target_vendor = "apple"))]
    return platform::cpu_times();
    #[cfg(not(any(windows, target_vendor = "apple")))]
    Vec::new()
}

/// What Node says of the machine's memory, in bytes. A number is 0 when its system call failed, as there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// `os.totalmem()`.
    pub total: u64,
    /// `process.availableMemory()`.
    pub available: u64,
    /// `os.freemem()`.
    pub free: u64,
}

/// `os.totalmem()`, `process.availableMemory()` and `os.freemem()`. All are 0 on Linux, where the daemon
/// reads `/proc/meminfo`.
pub fn memory() -> Memory {
    #[cfg(any(windows, target_vendor = "apple"))]
    return platform::memory();
    #[cfg(not(any(windows, target_vendor = "apple")))]
    Memory::default()
}

/// libuv's `uv_if_indextoiid`: what names a network interface in an address (`fe80::1%eth0`). On Windows,
/// and for an interface that has gone, it is the index itself.
pub fn interface_id(index: u32) -> String {
    #[cfg(unix)]
    {
        let mut name = [0; libc::IF_NAMESIZE];
        // SAFETY: the buffer is live and has the length that the call may write.
        if !unsafe { libc::if_indextoname(index, name.as_mut_ptr()) }.is_null() {
            // SAFETY: the call succeeded, so the buffer holds a NUL-terminated name.
            return unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
        }
    }
    index.to_string()
}

/// The indexes of the interfaces libuv calls internal: the loopback ones, by what the interface is and not
/// by which addresses it has.
pub fn loopback_interfaces() -> std::io::Result<Vec<u32>> {
    #[cfg(unix)]
    {
        let mut list = std::ptr::null_mut();
        // SAFETY: `list` is a live local, which the call fills in when it succeeds.
        if unsafe { libc::getifaddrs(&mut list) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut found = Vec::new();
        let mut next = list;
        // SAFETY: the entries are the system's, each points to the next or to nothing, and none is freed
        // before the loop has ended.
        while let Some(entry) = unsafe { next.as_ref() } {
            next = entry.ifa_next;
            if entry.ifa_flags & libc::IFF_LOOPBACK as libc::c_uint == 0 {
                continue;
            }
            // SAFETY: the name of an entry is NUL-terminated. The index is 0 for an interface that has gone.
            let index = unsafe { libc::if_nametoindex(entry.ifa_name) };
            if index != 0 && !found.contains(&index) {
                found.push(index);
            }
        }
        // SAFETY: `list` came from `getifaddrs`, and nothing refers to it any more.
        unsafe { libc::freeifaddrs(list) };
        Ok(found)
    }
    #[cfg(windows)]
    platform::loopback_interfaces()
}

/// `os.homedir()`. The variable wins, even when it is empty, except on Windows, where too short a value is
/// an error.
pub fn homedir() -> SysResult<String> {
    #[cfg(unix)]
    {
        if let Some(home) = env("HOME") {
            return Ok(home);
        }
        user_info().map(|user| user.homedir)
    }
    #[cfg(windows)]
    {
        match env("USERPROFILE") {
            Some(home) if home.len() < 3 => Err(NodeError::with_message(
                "ERR_SYSTEM_ERROR",
                "uv_os_homedir",
                HOMEDIR_MESSAGE,
            )),
            Some(home) => Ok(home),
            None => user_info().map(|user| user.homedir),
        }
    }
}

#[cfg(windows)]
const HOMEDIR_MESSAGE: &str = "A system error occurred: uv_os_homedir returned ENOENT (no such file or directory)";

/// `os.tmpdir()`.
pub fn tmpdir() -> String {
    #[cfg(unix)]
    {
        let set = ["TMPDIR", "TMP", "TEMP"]
            .into_iter()
            .find_map(|name| env(name).filter(|dir| !dir.is_empty()));
        let Some(mut dir) = set else { return "/tmp".to_owned() };
        if dir.len() > 1 && dir.ends_with('/') {
            dir.pop();
        }
        dir
    }
    #[cfg(windows)]
    {
        let not_empty = |name: &str| env(name).filter(|value| !value.is_empty());
        let mut path = not_empty("TEMP").or_else(|| not_empty("TMP")).unwrap_or_else(|| {
            let root = not_empty("SystemRoot")
                .or_else(|| env("windir"))
                .unwrap_or_else(|| "undefined".to_owned());
            format!("{root}\\temp")
        });
        if path.len() > 1 && path.ends_with('\\') && !path[..path.len() - 1].ends_with(':') {
            path.pop();
        }
        path
    }
}

/// `os.userInfo()`.
#[cfg(unix)]
pub fn user_info() -> SysResult<UserInfo> {
    let uid = rustix::process::geteuid().as_raw();
    let failed = |code: &'static str| {
        NodeError::with_message(
            "ERR_SYSTEM_ERROR",
            "uv_os_get_passwd",
            format!(
                "A system error occurred: uv_os_get_passwd returned {code} ({})",
                crate::error::message_of(code)
            ),
        )
    };
    let mut buffer = vec![0 as libc::c_char; 2000];
    loop {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer is to a live local of the type the call wants, and the length is the
        // buffer's own.
        let status =
            unsafe { libc::getpwuid_r(uid, entry.as_mut_ptr(), buffer.as_mut_ptr(), buffer.len(), &mut found) };
        if status == libc::ERANGE {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status == libc::EINTR {
            continue;
        }
        if status != 0 {
            return Err(failed(crate::error::system_code(status)));
        }
        if found.is_null() {
            return Err(failed("ENOENT"));
        }
        // SAFETY: the call succeeded and found an entry, so it filled `entry` in.
        let entry = unsafe { entry.assume_init() };
        let text = |pointer: *mut libc::c_char| {
            if pointer.is_null() {
                return String::new();
            }
            // SAFETY: the call left a NUL-terminated string here, inside `buffer`, which is still alive.
            unsafe { std::ffi::CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned()
        };
        return Ok(UserInfo {
            username: text(entry.pw_name),
            uid: i64::from(entry.pw_uid),
            gid: i64::from(entry.pw_gid),
            homedir: text(entry.pw_dir),
            shell: Some(text(entry.pw_shell)),
        });
    }
}

/// `os.userInfo()`.
#[cfg(windows)]
pub fn user_info() -> SysResult<UserInfo> {
    platform::user_info().map_err(|code| {
        NodeError::with_message(
            "ERR_SYSTEM_ERROR",
            "uv_os_get_passwd",
            format!(
                "A system error occurred: uv_os_get_passwd returned {code} ({})",
                crate::error::message_of(code)
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_is_known() {
        let user = user_info().unwrap();
        assert!(!user.username.is_empty());
        assert!(!user.homedir.is_empty());
        assert!(!hostname().is_empty());
        assert!(!release().is_empty());
    }

    #[test]
    fn an_interface_is_named_where_the_system_names_it_in_an_address() {
        // The first one is the loopback interface.
        let loopback = match PLATFORM {
            "win32" => "1",
            "darwin" => "lo0",
            _ => "lo",
        };
        assert_eq!(interface_id(1), loopback);
        assert_eq!(interface_id(1_000_000), "1000000");
        // The only one on an ordinary machine.
        assert_eq!(loopback_interfaces().unwrap(), [1]);
    }

    #[cfg(any(windows, target_vendor = "apple"))]
    #[test]
    fn the_processors_and_the_memory_are_measured() {
        let processors = std::thread::available_parallelism().unwrap().get();
        let first = cpu_times();
        assert!(first.len() >= processors, "{first:?}");
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {}
        let sum = |times: &[CpuTimes]| -> i64 { times.iter().map(|one| one.user + one.nice + one.sys).sum() };
        assert!(sum(&cpu_times()) >= sum(&first) + 100, "a busy processor");
        let memory = memory();
        assert!(memory.available > 0 && memory.available <= memory.total, "{memory:?}");
        assert!(memory.free <= memory.available, "{memory:?}");
    }
}
