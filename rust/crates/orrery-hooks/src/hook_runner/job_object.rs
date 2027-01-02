//! Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the `job-object` route, for
//! Windows. Each command hook runs in a Job Object of its own (`orrery_sys::hook_job`).
//!
//! **In the job before it runs.** Orrery starts the program stopped before its first instruction and, in
//! the same turn, while the pid can only be its own, puts it in the job, checks that it is there and only
//! then has it run. Windows starts every process in its parent's job, and this job allows no breakaway,
//! so what the hook starts is born in the job. (The TypeScript daemon cannot start a program stopped. It
//! puts a holder of its own in the job, which then starts the program; here nothing stands between.)
//!
//! **The end.** When the program exits, Orrery asks Windows what else runs in the job: anything is a
//! failure (`left-running`), except the console host (`conhost.exe` in the system directory) that Windows
//! itself starts for a console program and ends a moment after it. A process Windows will not describe,
//! as while one is ending, is asked about again until it is known, and counts as left running if it is
//! not within [`HOOK_STOP_GRACE_MS`]. Either way Orrery then ends the whole job (`TerminateJobObject`), as
//! it does at a timeout, a cancellation or output over the bound. It says `observed` with
//! `assurance: job` only when the job's count of active processes is 0 and the hook's pipes have closed,
//! each within [`HOOK_STOP_GRACE_MS`]; a pipe still held means that something got out, and is `unknown`.
//!
//! **When Orrery goes away.** The job's one handle is the daemon's, and closing it ends everything in the
//! job, which Windows does for a daemon that dies.
//!
//! **What it does not hold.** Windows lets a program name another process of the same account as the
//! parent of one it starts, and the new process then belongs to that parent's job, not the hook's. A hook
//! written to do that leaves a process Orrery neither sees nor ends, and its run may still count. So the
//! end is never `verified`: it is recorded as job-scoped, and why, in [`HOOK_JOB_OBSERVED_REASON`]. The
//! owner accepted that limit for programs they have trusted (docs/hooks.md); the suite shows it. As on
//! Linux, what the hook asks an already running program to start for it (Task Scheduler, a service, WMI)
//! is not in the job either.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{ProcessExit, Promise, Resolver, Signal};
use orrery_model::HookAssurance;
use orrery_sys::NodeError;
use orrery_sys::spawn::{ChildHandle, ChildProcess};
use tokio::time::Instant;

use super::command_line::HookCommandLine;
use super::completion::{HOOK_JOB_OBSERVED_REASON, HookCompletion, HookEndSeen, hook_end_completion};
use super::containment::{
    ChildOpen, HOOK_STOP_GRACE_MS, HookContainment, HookContainmentKind, HookContainmentProbe, HookLaunch,
    HookLaunchControl, HookLaunchSettled, HookStdio,
};
use super::environment::HookEnv;
use super::within;

/// How often the job's count is read while waiting for it to reach 0; Windows signals no such event reliably.
const POLL: Duration = Duration::from_millis(10);

const SIGKILL: i32 = 9;

/// The processes of a job that count as the hook's: how many run, and how many Windows would not describe
/// just now, as it does while a process ends. Windows' own console host is neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookJobOthers {
    pub running: u32,
    pub unsure: u32,
}

/// An open job. Dropping it closes it, which ends whatever is still in it. Each call fails with the
/// system's own words when it does not work: a failure is never a count.
pub trait HookJob {
    /// Start the program stopped before its first instruction, outside the job.
    fn start(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> Result<ChildProcess, NodeError>;
    /// Put the stopped program in the job, and see it there.
    fn assign(&self, program: &ChildHandle) -> Result<(), String>;
    /// Have the placed program run.
    fn resume(&self, program: &ChildHandle) -> Result<(), String>;
    fn others(&self) -> Result<HookJobOthers, String>;
    /// Every process in the job.
    fn active(&self) -> Result<u32, String>;
    fn terminate(&self) -> Result<(), String>;
}

/// Where the jobs come from: Windows, or a stand-in for it in the tests.
pub trait HookJobs {
    fn create(&self) -> Result<Box<dyn HookJob>, String>;
}

/// The `job-object` route on this host, or why it is not available: Windows makes a job.
#[cfg(windows)]
pub fn probe_hook_job_object() -> HookContainmentProbe {
    probe_hook_job_object_in(Rc::new(windows::WindowsJobs))
}

/// The `job-object` route over `jobs`, once they have made one.
pub fn probe_hook_job_object_in(jobs: Rc<dyn HookJobs>) -> HookContainmentProbe {
    match jobs.create() {
        Ok(_closed) => Ok(hook_job_object_containment(jobs)),
        Err(why) => Err(format!("Windows made no Job Object ({why})")),
    }
}

/// The `job-object` route over `jobs`, without probing.
pub fn hook_job_object_containment(jobs: Rc<dyn HookJobs>) -> Rc<dyn HookContainment> {
    Rc::new(JobObject { jobs })
}

struct JobObject {
    jobs: Rc<dyn HookJobs>,
}

impl HookContainment for JobObject {
    fn kind(&self) -> HookContainmentKind {
        HookContainmentKind::JobObject
    }

    fn best(&self) -> HookCompletion {
        HookCompletion::Observed
    }

    fn completion_reason(&self) -> Option<&'static str> {
        Some(HOOK_JOB_OBSERVED_REASON)
    }

    fn assurance(&self) -> Option<HookAssurance> {
        Some(HookAssurance::Job)
    }

    fn launch(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> HookLaunch {
        let Ok(job) = self.jobs.create() else {
            return HookLaunch::never_started("its Job Object could not be made");
        };
        let child = match job.start(line, cwd, env) {
            Ok(child) => child,
            Err(error) => return HookLaunch::never_started(error.code),
        };
        // In this turn, while Orrery still holds the program's process: its pid is its own.
        let placed = job.assign(&child.handle);

        let (open, closed) = ChildOpen::new();
        let (settled, settle) = Promise::with_resolver();
        let launch = Rc::new(Launch {
            child: child.handle,
            closed,
            settle,
            exit: Cell::new(ProcessExit {
                code: None,
                signal: None,
            }),
            job: RefCell::new(Some(job)),
            placed: placed.is_ok(),
            started: Cell::new(false),
            ending: RefCell::default(),
        });
        let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin, child.stdout, child.stderr) else {
            launch.not_started("its pipes could not be made");
            return HookLaunch {
                stdio: None,
                settled,
                control: Rc::new(Control(launch)),
            };
        };
        let stdio = HookStdio {
            stdin: Box::new(stdin),
            stdout: open.output(Box::new(stdout)),
            stderr: open.output(Box::new(stderr)),
        };
        match placed {
            Err(why) => launch.not_started(&format!("it could not be put in its Job Object ({why})")),
            Ok(()) => match launch.with_job(|job| job.resume(&launch.child)) {
                Err(why) => launch.not_started(&format!("it could not be let run in its Job Object ({why})")),
                Ok(()) => launch.started.set(true),
            },
        }
        launch.clone().watch_exit(open);
        HookLaunch {
            stdio: Some(stdio),
            settled,
            control: Rc::new(Control(launch)),
        }
    }
}

struct Launch {
    child: ChildHandle,
    /// The program has ended and every pipe is closed.
    closed: Promise<()>,
    settle: Resolver<HookLaunchSettled>,
    exit: Cell<ProcessExit>,
    /// Until it is disposed of.
    job: RefCell<Option<Box<dyn HookJob>>>,
    /// Windows showed the program in the job.
    placed: bool,
    /// The program was let run.
    started: Cell<bool>,
    ending: RefCell<Option<Promise<HookCompletion>>>,
}

impl Launch {
    /// `ask` of the job; a job that is closed answers nothing.
    fn with_job<T>(&self, ask: impl FnOnce(&dyn HookJob) -> Result<T, String>) -> Result<T, String> {
        match &*self.job.borrow() {
            Some(job) => ask(&**job),
            None => Err("the job is closed".to_owned()),
        }
    }

    /// True once the job's count is 0; false after the grace, or when it cannot be read.
    async fn empty(&self) -> bool {
        let until = grace();
        loop {
            match self.with_job(|job| job.active()) {
                Ok(0) => return true,
                Ok(_) if Instant::now() < until => tokio::time::sleep(POLL).await,
                _ => return false,
            }
        }
    }

    /// Whether anything still runs in the job, the program having exited; what stays unknown or unreadable
    /// counts.
    async fn left_running(&self) -> bool {
        let until = grace();
        loop {
            // Stopped or over meanwhile: `end` says what is known.
            if self.ending.borrow().is_some() {
                return false;
            }
            match self.with_job(|job| job.others()) {
                Ok(HookJobOthers { running: 0, unsure: 0 }) => return false,
                Ok(HookJobOthers { running: 0, .. }) if Instant::now() < until => tokio::time::sleep(POLL).await,
                _ => return true,
            }
        }
    }

    /// End everything in the job, and say what Windows showed of that end.
    fn end(self: &Rc<Self>) -> Promise<HookCompletion> {
        if let Some(ending) = &*self.ending.borrow() {
            return ending.clone();
        }
        let launch = self.clone();
        let ending = if !self.placed {
            // The program is in no job and has run nothing: it is Orrery's child to end.
            self.child.kill(SIGKILL);
            Promise::spawn(async move {
                if within(launch.closed.clone(), HOOK_STOP_GRACE_MS).await {
                    HookCompletion::NotStarted
                } else {
                    HookCompletion::Unknown
                }
            })
        } else if self.with_job(|job| job.terminate()).is_err() {
            Promise::resolved(HookCompletion::Unknown)
        } else {
            Promise::spawn(async move {
                let (job_empty, pipes_closed) =
                    tokio::join!(launch.empty(), within(launch.closed.clone(), HOOK_STOP_GRACE_MS));
                hook_end_completion(HookEndSeen::JobObject {
                    started: launch.started.get(),
                    job_empty,
                    pipes_closed,
                })
            })
        };
        *self.ending.borrow_mut() = Some(ending.clone());
        ending
    }

    fn not_started(self: &Rc<Self>, reason: &str) {
        let (ending, settle, reason) = (self.end(), self.settle.clone(), reason.to_owned());
        orrery_base::spawn(async move {
            let completion = match ending.await {
                HookCompletion::Verified | HookCompletion::Observed => HookCompletion::Unknown,
                completion => completion,
            };
            settle.resolve(HookLaunchSettled::NotStarted { reason, completion });
        });
    }

    fn watch_exit(self: Rc<Self>, open: Rc<ChildOpen>) {
        orrery_base::spawn(async move {
            let exit = self.child.exited().await;
            drop(open);
            // Stopped meanwhile: `end` says what is known.
            if !self.started.get() || self.ending.borrow().is_some() {
                return;
            }
            self.exit.set(ProcessExit {
                code: exit.code,
                signal: exit.signal.and_then(Signal::from_number),
            });
            let settled = if self.left_running().await {
                HookLaunchSettled::Left
            } else {
                HookLaunchSettled::Ended {
                    completion: self.end().await,
                }
            };
            self.settle.resolve(settled);
        });
    }
}

fn grace() -> Instant {
    Instant::now() + Duration::from_millis(HOOK_STOP_GRACE_MS)
}

struct Control(Rc<Launch>);

#[async_trait(?Send)]
impl HookLaunchControl for Control {
    fn exit(&self) -> ProcessExit {
        self.0.exit.get()
    }

    async fn stop(&self) -> HookCompletion {
        self.0.end().await
    }

    async fn dispose(&self) {
        // Closing it also ends whatever an end that was not shown left in the job.
        drop(self.0.job.borrow_mut().take());
    }
}

#[cfg(windows)]
mod windows {
    use orrery_sys::hook_job::{self, HookJob as Job};
    use orrery_sys::spawn::{SpawnOptions, spawn};

    use super::*;

    pub(super) struct WindowsJobs;

    impl HookJobs for WindowsJobs {
        fn create(&self) -> Result<Box<dyn HookJob>, String> {
            Ok(Box::new(WindowsJob(Job::create()?)))
        }
    }

    struct WindowsJob(Job);

    impl HookJob for WindowsJob {
        fn start(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> Result<ChildProcess, NodeError> {
            let options = SpawnOptions {
                cwd: Some(cwd.into()),
                env: Some(env.iter().map(|(name, value)| (name.into(), value.into())).collect()),
                // A console of its own that nobody sees, out of the daemon's.
                windows_hide: true,
                windows_verbatim_arguments: line.windows_verbatim_arguments,
                suspended: true,
                ..SpawnOptions::default()
            };
            spawn(&line.file, &line.args, options)
        }

        fn assign(&self, program: &ChildHandle) -> Result<(), String> {
            self.0.assign(program.pid())
        }

        fn resume(&self, program: &ChildHandle) -> Result<(), String> {
            hook_job::resume(program.pid())
        }

        fn others(&self) -> Result<HookJobOthers, String> {
            let hook_job::Others { running, unsure } = self.0.others()?;
            Ok(HookJobOthers { running, unsure })
        }

        fn active(&self) -> Result<u32, String> {
            self.0.active()
        }

        fn terminate(&self) -> Result<(), String> {
            self.0.terminate()
        }
    }
}
