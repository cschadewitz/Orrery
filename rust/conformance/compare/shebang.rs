//! Starts a script on Windows, which knows no `#!`: `claude.exe` runs the `claude` beside it with the program that
//! its first line names and with the arguments it got, and ends as that does. See `writeScript` in stand-in-program.mjs.

use std::ffi::c_void;
use std::process::{Command, exit};
use std::{env, fs, ptr};

fn main() {
    let script = env::current_exe().expect("a program has a path").with_extension("");
    let text = fs::read_to_string(&script).expect("the script beside this program");
    let program = text.lines().next().and_then(|line| line.strip_prefix("#!"));
    end_together();
    let status = Command::new(program.expect("a first line with #!"))
        .arg(&script)
        .args(env::args_os().skip(1))
        .status()
        .expect("the program that the script names");
    exit(status.code().unwrap_or(1));
}

/// Has the script end when this process does, however that comes: who ends an agent knows of this process alone.
fn end_together() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(security: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, limits: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u64 = 0x2000;
    // A JOBOBJECT_EXTENDED_LIMIT_INFORMATION, whose third word holds the flags.
    let mut limits = [0_u64; 18];
    limits[2] = KILL_ON_JOB_CLOSE;
    // SAFETY: the calls take what Windows documents. The job stays open until this process is gone.
    let joined = unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        let size = size_of_val(&limits) as u32;
        SetInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, limits.as_ptr().cast(), size) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
    };
    assert!(joined, "no job: {}", std::io::Error::last_os_error());
}
