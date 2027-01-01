//! The parts of Node's `process` about processes.

use std::sync::{Mutex, OnceLock, PoisonError};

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

/// `process.execPath`: this program's own file, or `None` when the system cannot name it. As Node's, it is
/// the name from when the program started, which `main` sees to by asking first: an update may put another
/// file there later, and Linux would then name the one that is gone.
pub fn exec_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| std::env::current_exe().ok()?.into_os_string().into_string().ok())
        .as_deref()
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

/// Give `signal` its default action back, as Node does when the last listener of a signal goes.
#[cfg(unix)]
pub fn default_action(signal: i32) {
    // SAFETY: a zeroed `sigaction` with `SIG_DFL` is a valid action, and the old one is not asked for.
    // It fails only for a number that is no signal, which then has nothing to give back.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = libc::SIG_DFL;
        libc::sigaction(signal, &raw const action, std::ptr::null_mut());
    }
}

/// Node ignores SIGXFSZ from its start, so that a file which may grow no further is an error of the write,
/// `EFBIG`, and not the end of the program. SIGPIPE, the other one it ignores, the standard library sees to.
pub fn survive_file_limits() {
    #[cfg(unix)]
    // SAFETY: a zeroed `sigaction` with `SIG_IGN` is a valid action, and the old one is not asked for.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = libc::SIG_IGN;
        libc::sigaction(libc::SIGXFSZ, &raw const action, std::ptr::null_mut());
    }
}

/// Node opens its inspector on SIGUSR1 and goes on. There is none here, and the signal's default action would
/// end the program with every run it drives.
#[cfg(unix)]
pub fn survive_inspector_signal() {
    // SAFETY: a zeroed `sigaction` with `SIG_IGN` is a valid action, and the old one is not asked for.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = libc::SIG_IGN;
        libc::sigaction(libc::SIGUSR1, &raw const action, std::ptr::null_mut());
    }
}

/// What Node does as it starts: this process, and every program it starts, may open as many files as the
/// system lets it raise the limit to. Many systems begin with 1024, and macOS with 256.
#[cfg(unix)]
pub fn raise_open_file_limit() {
    // SAFETY: `limit` is a valid `rlimit` that both calls only read or fill in. A refusal leaves the limit
    // as it was, and is what the search goes by.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) != 0 || limit.rlim_cur == limit.rlim_max {
            return;
        }
        // An endless limit may still be refused, as on macOS: the highest that is not has to be searched.
        let (mut low, mut high) = match limit.rlim_max {
            libc::RLIM_INFINITY => (limit.rlim_cur, 1 << 20),
            highest => (highest, highest),
        };
        loop {
            limit.rlim_cur = low + high.saturating_sub(low) / 2;
            match libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) {
                0 => low = limit.rlim_cur,
                _ => high = limit.rlim_cur,
            }
            if low + 1 >= high {
                return;
            }
        }
    }
}

/// The end of a child, for a thread that waits for it while another may still have to kill the child.
#[derive(Debug)]
pub struct ChildEnd {
    #[cfg(unix)]
    pid: rustix::process::Pid,
    #[cfg(windows)]
    process: std::os::windows::io::OwnedHandle,
}

impl ChildEnd {
    pub fn of(child: &std::process::Child) -> std::io::Result<ChildEnd> {
        Ok(ChildEnd {
            #[cfg(unix)]
            pid: rustix::process::Pid::from_child(child),
            #[cfg(windows)]
            process: std::os::windows::io::AsHandle::as_handle(child).try_clone_to_owned()?,
        })
    }

    /// Returns once the child has ended. How it did is left for its `Child` to say, and until that is asked no
    /// other process gets the id.
    pub fn wait(self) {
        #[cfg(unix)]
        {
            use rustix::process::{WaitId, WaitIdOptions, waitid};
            let ended = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
            // The only other failure is that there is no such child any more.
            let _ = rustix::io::retry_on_intr(|| waitid(WaitId::Pid(self.pid), ended));
        }
        #[cfg(windows)]
        crate::windows::process::until_ended(std::os::windows::io::AsHandle::as_handle(&self.process));
    }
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

/// [`on_exit`] for a process whose exit code is an answer: however it leaves by itself
/// (`std::process::exit` anywhere, a return from `main`, a panic that ends `main`), `last` runs and says
/// the code. Only the first call counts. A signal or an abort does not come by here.
#[cfg(unix)]
pub fn answer_at_exit(last: fn() -> i32) {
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

type ExitHook = Box<dyn FnOnce() + Send>;

static EXIT_HOOKS: Mutex<Vec<ExitHook>> = Mutex::new(Vec::new());

/// `process.once("exit", hook)`. A hook runs when the program ends through [`exit`] or
/// [`run_exit_hooks`], in the order they were added, and must not wait for anything.
pub fn on_exit(hook: impl FnOnce() + Send + 'static) {
    let mut hooks = EXIT_HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
    hooks.push(Box::new(hook));
}

/// Runs what [`on_exit`] was given, once. A program that ends by returning from `main` calls it last.
pub fn run_exit_hooks() {
    // Taken out first: a hook may add another, and none runs twice.
    loop {
        let hooks = std::mem::take(&mut *EXIT_HOOKS.lock().unwrap_or_else(PoisonError::into_inner));
        if hooks.is_empty() {
            return;
        }
        for hook in hooks {
            hook();
        }
    }
}

/// `process.exit(code)`.
pub fn exit(code: i32) -> ! {
    run_exit_hooks();
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_program_may_open_as_many_files_as_the_system_allows() {
        let limit = || {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: fills in a valid `rlimit`.
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) }, 0);
            limit
        };
        let highest = limit().rlim_max;
        let low = libc::rlimit {
            rlim_cur: 512.min(highest),
            rlim_max: highest,
        };
        // SAFETY: reads a valid `rlimit`.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const low) }, 0);
        raise_open_file_limit();
        let raised = limit();
        assert_eq!(raised.rlim_max, highest);
        // macOS says that there is no limit, and refuses to have none.
        assert!(raised.rlim_cur == highest || (highest == libc::RLIM_INFINITY && raised.rlim_cur > 512));
    }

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
