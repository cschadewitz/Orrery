//! The job object of `uv_spawn`: Windows does not end a process's children with it, so a child that is not
//! `detached` goes in a job that does.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::OnceLock;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

use super::raw;

/// This process's job. Its only handle is never closed, so the system ends the job's processes when this one
/// goes, however it goes. A child's own children break away from it.
fn job() -> Option<&'static OwnedHandle> {
    static JOB: OnceLock<Option<OwnedHandle>> = OnceLock::new();
    JOB.get_or_init(create).as_ref()
}

fn create() -> Option<OwnedHandle> {
    // SAFETY: both pointers may be null: a handle no child inherits, to a job without a name.
    let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_BREAKAWAY_OK
        | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `job` is open, and `info` is a live local of the type and size that this class takes.
    let set = unsafe {
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    (set != 0).then_some(job)
}

/// Has `child` end with this process: whether the system took it. It refuses inside a job that allows no
/// other, and then the child runs on without, so nothing may rely on this.
pub fn ends_with_this_process(child: &impl AsRawHandle) -> bool {
    let Some(job) = job() else {
        return false;
    };
    // SAFETY: both handles are open during the call.
    unsafe { AssignProcessToJobObject(raw(job), raw(child)) != 0 }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::super::process::kill;
    use crate::spawn::{ChildStream, SpawnOptions, spawn};

    /// Set in the process that stands in for the daemon: whether its child is to be detached.
    const DAEMON: &str = "ORRERY_TEST_JOB_DAEMON";
    /// Set in its child.
    const CHILD: &str = "ORRERY_TEST_JOB_CHILD";
    const THIS: [&str; 3] = [
        "--exact",
        "--nocapture",
        "windows::job::tests::a_child_ends_with_this_process_unless_it_is_detached",
    ];

    #[test]
    fn a_child_ends_with_this_process_unless_it_is_detached() {
        if std::env::var_os(CHILD).is_some() {
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        if let Ok(detached) = std::env::var(DAEMON) {
            daemon(detached == "true");
        }
        assert!(!outlives_its_parent(false));
        assert!(outlives_its_parent(true));
    }

    /// Starts a child, says which process it is, and dies.
    fn daemon(detached: bool) -> ! {
        let options = SpawnOptions {
            env: Some(std::env::vars_os().chain([(CHILD.into(), "1".into())]).collect()),
            stdin: ChildStream::Ignore,
            stdout: ChildStream::Ignore,
            stderr: ChildStream::Ignore,
            detached,
            windows_hide: true,
            ..SpawnOptions::default()
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, async {
            let child = spawn(std::env::current_exe().unwrap(), THIS, options).unwrap();
            println!("\nchild {}", child.handle.pid());
            kill(0, 9).unwrap();
            unreachable!("this process has ended");
        })
    }

    /// Whether the child of a process that died still runs. It is ended here if it does.
    fn outlives_its_parent(detached: bool) -> bool {
        let mut daemon = Command::new(std::env::current_exe().unwrap())
            .args(THIS)
            .env(DAEMON, detached.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // Not to the end: the child inherits the pipe.
        let child = BufReader::new(daemon.stdout.take().unwrap())
            .lines()
            .find_map(|line| line.unwrap().strip_prefix("child ")?.parse::<i32>().ok())
            .expect("a child");
        daemon.wait().unwrap();
        let asked = Instant::now();
        while asked.elapsed() < Duration::from_secs(5) {
            if kill(child, 0).is_err() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        kill(child, 9).unwrap();
        true
    }
}
