//! The parts of Node's `process` about processes.

use crate::error::{NodeError, NodeResult};

/// `process.pid`.
pub fn pid() -> u32 {
    std::process::id()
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
pub fn kill(pid: i32, signal: i32) -> NodeResult<()> {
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

/// Whether a process with this id is there: signal 0, with "not yours to signal" as a yes.
pub fn alive(pid: i32) -> bool {
    match kill(pid, 0) {
        Ok(()) => true,
        Err(error) => error.is("EPERM"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_is_alive() {
        assert!(alive(i32::try_from(pid()).unwrap()));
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
