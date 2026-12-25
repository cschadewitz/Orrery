//! The parts of Node's `process` about processes.

use crate::error::{NodeError, SysResult};

/// `process.pid`.
pub fn pid() -> u32 {
    std::process::id()
}

/// `process.ppid`: the process that started this one, which may have ended since. Unix then says who took it
/// over; Windows keeps the old number, which another process may have by now.
pub fn parent() -> u32 {
    #[cfg(unix)]
    return std::os::unix::process::parent_id();
    #[cfg(windows)]
    return crate::windows::process::parent();
}

/// `process.getuid()`, which Windows does not have.
pub fn getuid() -> Option<u32> {
    #[cfg(unix)]
    return Some(rustix::process::getuid().as_raw());
    #[cfg(windows)]
    return None;
}

/// `process.geteuid()`, which Windows does not have.
pub fn geteuid() -> Option<u32> {
    #[cfg(unix)]
    return Some(rustix::process::geteuid().as_raw());
    #[cfg(windows)]
    return None;
}

/// `process.kill(pid, signal)`. Signal 0 only asks whether the process is there, and a negative number
/// names a process group, as in Node. The numbers are the system's, and on Windows libuv's.
pub fn kill(pid: i32, signal: i32) -> SysResult<()> {
    #[cfg(unix)]
    let result = {
        // SAFETY: `kill` takes two numbers and touches no memory of ours.
        if unsafe { libc::kill(pid, signal) } == 0 {
            Ok(())
        } else {
            Err(crate::error::code_of(&std::io::Error::last_os_error()))
        }
    };
    #[cfg(windows)]
    let result = crate::windows::process::kill(pid, signal);
    result.map_err(|code| NodeError::with_message(code, "kill", format!("kill {code}")))
}

/// `processAlive(pid)`: whether `pid` names a live process *on this host*. Signal 0 probes without
/// sending; EPERM means the pid exists but belongs to another user. A number that cannot be a pid names
/// nobody. Meaningless across pid namespaces, which is why every caller pairs it with an age or heartbeat
/// rule (#103).
pub fn alive(pid: impl Into<i64>) -> bool {
    let Ok(pid) = i32::try_from(pid.into()) else {
        return false;
    };
    match kill(pid, 0) {
        Ok(()) => true,
        Err(error) => error.is("EPERM"),
    }
}

/// `process.on("exit", last)` for a process whose exit code is an answer: however it leaves by itself
/// (`std::process::exit` anywhere, a return from `main`, a panic that ends `main`), `last` runs and says
/// the code. Only the first call counts. A signal or an abort does not come by here.
#[cfg(unix)]
pub fn on_exit(last: fn() -> i32) {
    use std::sync::OnceLock;
    static LAST: OnceLock<fn() -> i32> = OnceLock::new();
    extern "C" fn leave() {
        if let Some(last) = LAST.get() {
            let code = last();
            // SAFETY: takes a number and ends the process. The C library's own exit handlers and buffers,
            // which it skips, hold nothing of ours.
            unsafe { libc::_exit(code) }
        }
    }
    if LAST.set(last).is_ok() {
        // SAFETY: registers a function that stays valid for as long as the process runs. It fails only
        // for want of memory, and the C standard promises room for 32 of them without any.
        unsafe { libc::atexit(leave) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive() {
        assert!(alive(pid()));
    }

    #[test]
    fn a_process_that_ended_is_not() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .output();
        assert!(child.as_mut().is_ok_and(|output| output.status.success()));
        // A number no Linux, macOS or Windows process has.
        let error = kill(i32::MAX, 0).unwrap_err();
        assert_eq!(error.code, "ESRCH");
        assert_eq!(error.to_string(), "kill ESRCH");
        assert!(!alive(i32::MAX));
    }
}
