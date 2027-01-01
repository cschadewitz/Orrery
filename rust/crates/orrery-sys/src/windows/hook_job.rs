//! packages/app/native/diagnostics/hook-job-windows.c: a Job Object for each command hook (#2073;
//! docs/hooks.md "Containment"), for the hook runner's `job-object` route.
//!
//! The daemon makes a job, starts the hook's program suspended, puts it in the job and only then lets it
//! run ([`resume`]), so every process it starts is born in the job. The job allows no breakaway and ends
//! everything in it when its one handle, the daemon's, closes.
//!
//! Each error names the Win32 call and its error code: a caller never mistakes a failure for a count.

use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE,
    STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_QUOTA, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, ResumeThread,
    THREAD_SUSPEND_RESUME, WaitForSingleObject,
};

use super::{Win32Error, last_error, raw};

const MAX_PATH: usize = 260;
const MAX_PROCESSES: usize = 65_536;

fn failed(call: &str, error: Win32Error) -> String {
    format!("hook-job: {call} failed ({error})")
}

/// The handle `call` just answered, or its error.
fn opened(call: &str, handle: HANDLE) -> Result<OwnedHandle, String> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(failed(call, last_error()));
    }
    // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// What runs in a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Others {
    pub running: u32,
    /// Windows would not describe these just now, as it does while a process ends.
    pub unsure: u32,
}

/// An open job. Dropping it closes its only handle, which ends every process in it.
#[derive(Debug)]
pub struct HookJob(OwnedHandle);

impl HookJob {
    pub fn create() -> Result<HookJob, String> {
        // No name and no inheritable handle: nothing else opens it by name or is born holding it.
        // SAFETY: both pointers may be null.
        let job = opened("CreateJobObject", unsafe {
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        })?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Neither breakaway flag: a child asked to leave the job stays in it, or is not started.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        // SAFETY: `job` is open, and `limits` is a live local of the type and size that this class takes.
        let set = unsafe {
            SetInformationJobObject(
                raw(&job),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if set == 0 {
            return Err(failed("SetInformationJobObject", last_error()));
        }
        Ok(HookJob(job))
    }

    /// Put the process in the job, and check that it is there. `pid` must still be the caller's own child's.
    pub fn assign(&self, pid: u32) -> Result<(), String> {
        // Windows itself is content with the limited query right; Wine, which the tests run in, is not.
        let access = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_INFORMATION;
        // SAFETY: takes three numbers.
        let process = opened("OpenProcess", unsafe { OpenProcess(access, 0, pid) })?;
        // SAFETY: both handles are open.
        if unsafe { AssignProcessToJobObject(raw(&self.0), raw(&process)) } == 0 {
            return Err(failed("AssignProcessToJobObject", last_error()));
        }
        if self.holds(&process) == Some(true) {
            Ok(())
        } else {
            Err(failed("IsProcessInJob", last_error()))
        }
    }

    /// Whether the process is in the job, or `None` when Windows does not say.
    fn holds(&self, process: &OwnedHandle) -> Option<bool> {
        let mut inside = 0;
        // SAFETY: both handles are open, and `inside` is a live local.
        let answered = unsafe { IsProcessInJob(raw(process), raw(&self.0), &mut inside) };
        (answered != 0).then_some(inside != 0)
    }

    /// Every process in the job: its accounting's `ActiveProcesses`.
    pub fn active(&self) -> Result<u32, String> {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the job is open, `accounting` is a live local of the type and size that this class fills
        // in, and the length may be null.
        let read = unsafe {
            QueryInformationJobObject(
                raw(&self.0),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of_val(&accounting) as u32,
                std::ptr::null_mut(),
            )
        };
        if read == 0 {
            return Err(failed("QueryInformationJobObject", last_error()));
        }
        Ok(accounting.ActiveProcesses)
    }

    /// The processes in the job but Windows' own console host: how many run, and how many Windows would
    /// not describe just now. One that has ended is neither, though its handle may still be open here.
    pub fn others(&self) -> Result<Others, String> {
        let mut directory = [0; MAX_PATH];
        // SAFETY: the buffer is a live local of the length given.
        let length = unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), MAX_PATH as u32) } as usize;
        if length == 0 || length >= MAX_PATH {
            return Err(failed("GetSystemDirectory", last_error()));
        }
        let mut console_host = directory[..length].to_vec();
        console_host.extend("\\conhost.exe".encode_utf16());

        let mut others = Others { running: 0, unsure: 0 };
        for pid in self.processes()? {
            match self.stands(pid, &console_host) {
                Standing::NotTheHooks => {}
                Standing::Running => others.running += 1,
                Standing::Unsure => others.unsure += 1,
            }
        }
        Ok(others)
    }

    /// The process ids the job lists.
    fn processes(&self) -> Result<Vec<u32>, String> {
        let mut room = 64;
        while room <= MAX_PROCESSES {
            // `JOBOBJECT_BASIC_PROCESS_ID_LIST`: two 32-bit counts, then ids as wide as a pointer.
            const HEAD: usize = 8 / size_of::<usize>();
            let mut list = vec![0_usize; HEAD + room];
            // SAFETY: the job is open, and `list` is as long as the size given and aligned for the class,
            // whose widest field is a `usize`.
            let read = unsafe {
                QueryInformationJobObject(
                    raw(&self.0),
                    JobObjectBasicProcessIdList,
                    list.as_mut_ptr().cast(),
                    size_of_val(list.as_slice()) as u32,
                    std::ptr::null_mut(),
                )
            };
            if read == 0 {
                let error = last_error();
                if error != ERROR_MORE_DATA {
                    return Err(failed("QueryInformationJobObject", error));
                }
            } else {
                // SAFETY: `list` holds at least these 8 bytes, set to zero before the call and by it.
                let [assigned, listed] = unsafe { list.as_ptr().cast::<[u32; 2]>().read() };
                if listed >= assigned {
                    let ids = list[HEAD..].iter().take(listed as usize);
                    return Ok(ids.map(|id| *id as u32).collect());
                }
            }
            room *= 4;
        }
        Err(failed("QueryInformationJobObject", ERROR_MORE_DATA))
    }

    /// What `pid`, listed in the job, is. Windows refuses to open or to name a process that is just ending,
    /// the console host of the hook included: `Unsure`, for the caller to ask again, and so is one that has
    /// its exit code and is not over yet (a program's children that Windows ends with it, as Node's are).
    /// Neither is taken as ended until it is.
    fn stands(&self, pid: u32, console_host: &[u16]) -> Standing {
        // SAFETY: takes three numbers.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            // No process has this pid any more: it ended since it was listed.
            return if last_error() == ERROR_INVALID_PARAMETER {
                Standing::NotTheHooks
            } else {
                Standing::Unsure
            };
        }
        // SAFETY: the call succeeded, so this is an open handle that nothing else owns.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        // SAFETY: `process` is open.
        if unsafe { WaitForSingleObject(raw(&process), 0) } == WAIT_OBJECT_0 {
            return Standing::NotTheHooks;
        }
        // The pid now means a process outside the job: the listed one ended.
        if self.holds(&process) == Some(false) {
            return Standing::NotTheHooks;
        }
        let mut code = 0;
        // SAFETY: `process` is open and `code` is a live local.
        if unsafe { GetExitCodeProcess(raw(&process), &mut code) } != 0 && code != STILL_ACTIVE as u32 {
            return Standing::Unsure;
        }
        let mut image = [0; MAX_PATH + 1];
        let mut length = MAX_PATH as u32;
        // SAFETY: `process` is open, and `image` is a live local with room for the length given.
        if unsafe { QueryFullProcessImageNameW(raw(&process), 0, image.as_mut_ptr(), &mut length) } == 0 {
            // A path too long for the buffer is not the console host's.
            return if last_error() == ERROR_INSUFFICIENT_BUFFER {
                Standing::Running
            } else {
                Standing::Unsure
            };
        }
        if same_text(&image[..(length as usize).min(MAX_PATH)], console_host) {
            Standing::NotTheHooks
        } else {
            Standing::Running
        }
    }

    /// End every process in the job.
    pub fn terminate(&self) -> Result<(), String> {
        // SAFETY: the job is open.
        if unsafe { TerminateJobObject(raw(&self.0), 1) } == 0 {
            return Err(failed("TerminateJobObject", last_error()));
        }
        Ok(())
    }
}

/// One of the hook's still running, or not one: it ended, or it is the console host Windows itself starts
/// for a console program, which outlives the last program on that console by a moment.
enum Standing {
    NotTheHooks,
    Running,
    Unsure,
}

/// `_wcsicmp`: ASCII letters are compared without case, everything else as it is.
fn same_text(left: &[u16], right: &[u16]) -> bool {
    let lower = |unit: &u16| u8::try_from(*unit).map_or(*unit, |byte| byte.to_ascii_lowercase().into());
    left.iter().map(lower).eq(right.iter().map(lower))
}

/// Let a process that was started suspended (`SpawnOptions::suspended`) run. `pid` must still be the
/// caller's own child's. The standard library closes the thread's handle, so it is looked for by its owner.
pub fn resume(pid: u32) -> Result<(), String> {
    // SAFETY: takes two numbers.
    let threads = opened("CreateToolhelp32Snapshot", unsafe {
        CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)
    })?;
    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..THREADENTRY32::default()
    };
    let mut resumed = false;
    // SAFETY: the snapshot is open, and `entry` is a live local that says its own size.
    let mut more = unsafe { Thread32First(raw(&threads), &mut entry) };
    while more != 0 {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: takes three numbers.
            let thread = opened("OpenThread", unsafe {
                OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID)
            })?;
            // SAFETY: `thread` is open.
            match unsafe { ResumeThread(raw(&thread)) } {
                u32::MAX => return Err(failed("ResumeThread", last_error())),
                // How often it was suspended before: a thread that was not is not the one looked for.
                before => resumed |= before > 0,
            }
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(raw(&threads), &mut entry) };
    }
    if resumed {
        Ok(())
    } else {
        Err(failed("Thread32First", ERROR_NOT_FOUND))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::spawn::{ChildProcess, ChildStream, SpawnOptions, spawn};

    /// Set in the processes these tests start: how many children it is to start before it waits.
    const CHILDREN: &str = "ORRERY_TEST_HOOK_JOB_CHILDREN";
    const WAITS: [&str; 3] = [
        "--exact",
        "--nocapture",
        "windows::hook_job::tests::a_process_the_others_start",
    ];

    #[test]
    fn a_process_the_others_start() {
        let Ok(children) = std::env::var(CHILDREN) else {
            return;
        };
        let started: Vec<_> = (0..children.parse::<u32>().unwrap())
            .map(|_| {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child.args(WAITS).env(CHILDREN, "0").spawn().unwrap()
            })
            .collect();
        println!("waiting");
        std::thread::sleep(Duration::from_secs(60));
        for mut child in started {
            child.wait().unwrap();
        }
    }

    fn start(children: u32) -> ChildProcess {
        let options = SpawnOptions {
            env: Some(
                std::env::vars_os()
                    .chain([(CHILDREN.into(), children.to_string().into())])
                    .collect(),
            ),
            stdin: ChildStream::Ignore,
            stdout: ChildStream::Ignore,
            stderr: ChildStream::Ignore,
            windows_hide: true,
            suspended: true,
            ..SpawnOptions::default()
        };
        spawn(std::env::current_exe().unwrap(), WAITS, options).unwrap()
    }

    fn local(work: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tokio::task::LocalSet::new().block_on(&runtime, work);
    }

    async fn until(mut holds: impl FnMut() -> bool) {
        for _ in 0..1_000 {
            if holds() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("not within ten seconds");
    }

    #[test]
    fn everything_a_placed_process_starts_is_in_its_job_and_ends_with_it() {
        local(async {
            let job = HookJob::create().unwrap();
            assert_eq!(
                (job.active(), job.others()),
                (Ok(0), Ok(Others { running: 0, unsure: 0 }))
            );
            let child = start(2).handle;
            job.assign(child.pid()).unwrap();
            // Suspended: it is there and has started nothing.
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!((child.exit(), job.active()), (None, Ok(1)));
            resume(child.pid()).unwrap();
            until(|| job.others().unwrap().running == 3).await;
            job.terminate().unwrap();
            until(|| job.active() == Ok(0)).await;
            assert_eq!(job.others(), Ok(Others { running: 0, unsure: 0 }));
            assert_eq!(child.exited().await.code, Some(1));
        });
    }

    #[test]
    fn closing_the_job_ends_what_is_in_it() {
        local(async {
            let job = HookJob::create().unwrap();
            let child = start(0).handle;
            job.assign(child.pid()).unwrap();
            resume(child.pid()).unwrap();
            until(|| job.others().unwrap().running == 1).await;
            drop(job);
            child.exited().await;
        });
    }

    #[test]
    fn a_process_that_is_gone_is_an_error_that_names_the_call() {
        local(async {
            let job = HookJob::create().unwrap();
            assert_eq!(job.assign(0).unwrap_err(), "hook-job: OpenProcess failed (87)");
            assert_eq!(
                resume(u32::MAX - 3).unwrap_err(),
                "hook-job: Thread32First failed (1168)"
            );
        });
    }
}
