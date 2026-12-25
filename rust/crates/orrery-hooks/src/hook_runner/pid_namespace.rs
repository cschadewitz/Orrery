//! Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the `pid-namespace` route.
//! Each command hook runs in a user and pid namespace of its own, made by the system's bubblewrap,
//! and its end is the end of that namespace's first process, which the kernel does not let happen
//! before every other process in the namespace has gone.
//!
//! **The first process is Orrery's.** Bubblewrap runs a small program of Orrery's (the holder) as
//! process 1 of the namespace (`--as-pid-1`), with the hook's stdin, stdout and stderr, and a
//! channel to Orrery on descriptor 3. Orrery takes the holder's pid from bubblewrap (`--info-fd`),
//! opens the kernel's directory of that process and, through that descriptor, checks that it is
//! process 1 of a pid namespace that is not Orrery's and bubblewrap's child. From then on it knows
//! the holder by that descriptor, which never comes to mean another process
//! (`codex_exec_process_seen`). Only then does it tell the holder to start the program, with the hook's
//! argument vector, environment and working directory. The holder's channel is close-on-exec, so the
//! program never has it (the holder checks, and starts nothing if it is not).
//!
//! **The end.** Every process the hook starts is in the namespace and cannot leave it; one whose
//! parent ends is handed to the holder. When the program exits, the holder says so, and Orrery reads
//! the holder's children through its descriptor: any that is running is a failure (`left-running`).
//! Either way Orrery then closes the channel, the holder exits, and the kernel kills everything left
//! in the namespace before the holder's end is complete. Orrery says `verified` only when the kernel
//! shows, through the descriptor, that the holder was reaped or is finished with no thread left. A
//! stop (timeout, cancellation, output over the bound) closes the channel the same way; a holder
//! that does not end within [`HOOK_STOP_GRACE_MS`] is sent SIGKILL by Orrery (from outside the
//! namespace that reaches process 1 too), and one whose end is still not shown is `unknown`.
//! Bubblewrap's own exit status is never what is believed. A daemon that dies closes the channel,
//! which ends the namespace (`--die-with-parent` ends it with bubblewrap too).
//!
//! **What it proves, and what not.** `verified` here is a statement about process lifetime: every
//! process the hook started has ended. It is not file system or network isolation; the hook sees
//! and may change what its account may.
//!
//! **What the hook sees.** The host's file system as it is (`--dev-bind / /`), a `/proc` of the
//! namespace's own, the host's network, and its own uid and gid mapped to themselves; other ids
//! appear as `nobody`. It holds no capability (`--cap-drop ALL`), so a daemon running as root runs
//! its hooks without root's powers. Needs unprivileged user namespaces, which stock Ubuntu 24.04
//! keeps behind AppArmor (`kernel.apparmor_restrict_unprivileged_userns=1`): a profile that grants
//! `userns` to `/usr/bin/bwrap` (docs/hooks.md) or that setting at 0.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::os::fd::AsRawFd;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Json, ProcessExit, Promise, Resolver};
use orrery_guards::codex_exec_isolation::{ProcessSeen, codex_exec_process_seen};
use orrery_js::json;
use orrery_sys::NodeError;
use orrery_sys::fs::{OpenFlags, sync as fs};
use orrery_sys::spawn::{ChildHandle, ChildStream, SpawnOptions, UnixStream, spawn};
use tokio::io::AsyncReadExt;

use super::command_line::HookCommandLine;
use super::completion::{HookCompletion, HookEndSeen, hook_end_completion};
use super::containment::{
    ChildOpen, HOOK_STOP_GRACE_MS, HookContainment, HookContainmentKind, HookContainmentProbe, HookLaunch,
    HookLaunchControl, HookLaunchSettled, HookStdio,
};
use super::environment::HookEnv;
use super::holder::{HookHolder, HookHolderChannel, HookHolderEvents};
use super::within;

/// How long the probe's namespace has to be made and end.
const PROBE_WAIT: Duration = Duration::from_secs(10);

/// What bubblewrap is asked for: the namespaces, the holder as their first process, the host's files.
const BWRAP_ARGS: [&str; 13] = [
    "--unshare-user",
    "--unshare-pid",
    "--as-pid-1",
    "--die-with-parent",
    "--cap-drop",
    "ALL",
    "--dev-bind",
    "/",
    "/",
    "--proc",
    "/proc",
    "--chdir",
    "/",
];

/// The `pid-namespace` route on this host, or why it is not available: a system bubblewrap that
/// makes the namespaces this route asks for and runs the holder in them.
pub async fn probe_hook_pid_namespace(bubblewrap: Option<String>, holder: HookHolder) -> HookContainmentProbe {
    let Some(bubblewrap) = bubblewrap else {
        return Err("the system has no bubblewrap (bwrap) that only root can change".to_owned());
    };
    let (ended, said) = try_namespace(&bubblewrap, &holder).await;
    if ended != Some(0) {
        let said = match said.trim().lines().next() {
            Some(first) => format!(" ({first})"),
            None => String::new(),
        };
        return Err(format!(
            "bubblewrap could not make a user and pid namespace{said}; unprivileged user namespaces may be restricted (kernel.apparmor_restrict_unprivileged_userns)"
        ));
    }
    Ok(Rc::new(PidNamespace { bubblewrap, holder }))
}

/// Run a holder that ends at once in the namespaces: its exit code, and what bubblewrap wrote.
async fn try_namespace(bubblewrap: &str, holder: &HookHolder) -> (Option<i32>, String) {
    let args = BWRAP_ARGS
        .into_iter()
        .chain(std::iter::once("--"))
        .chain(holder.probe_words());
    let options = SpawnOptions {
        env: Some(Vec::new()),
        stdin: ChildStream::Ignore,
        stdout: ChildStream::Ignore,
        ..SpawnOptions::default()
    };
    let Ok(mut child) = spawn(bubblewrap, args, options) else {
        return (None, String::new());
    };
    let mut said = Vec::new();
    let ended = tokio::time::timeout(PROBE_WAIT, async {
        if let Some(stderr) = &mut child.stderr {
            let _ = stderr.read_to_end(&mut said).await;
        }
        child.handle.exited().await.code
    });
    let code = match ended.await {
        Ok(code) => code,
        Err(_) => {
            child.handle.kill(SIGKILL);
            None
        }
    };
    (code, String::from_utf8_lossy(&said).into_owned())
}

/// The `pid-namespace` route through `bubblewrap`, without probing.
pub fn hook_pid_namespace_containment(bubblewrap: String, holder: HookHolder) -> Rc<dyn HookContainment> {
    Rc::new(PidNamespace { bubblewrap, holder })
}

struct PidNamespace {
    bubblewrap: String,
    holder: HookHolder,
}

/// The holder, once Orrery has checked through its own descriptor what it is.
struct Holder {
    pid: u32,
    /// `/proc/self/fd/<fd>`: the holder's `/proc` directory, by Orrery's descriptor for it.
    directory: String,
    _fd: fs::File,
}

const SIGKILL: i32 = 9;

fn status_field<'a>(status: &'a str, name: &str) -> Vec<&'a str> {
    status
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
        .unwrap_or_default()
        .split_whitespace()
        .collect()
}

/// Open and check the process `pid` names: process 1 of a pid namespace not Orrery's, and `parent`'s child.
fn open_holder(pid: u32, parent: u32) -> Result<Holder, String> {
    let Ok(fd) = fs::open(format!("/proc/{pid}"), OpenFlags::RDONLY | OpenFlags::DIRECTORY) else {
        return Err("the namespace's first process is gone".to_owned());
    };
    let directory = format!("/proc/self/fd/{}", fd.as_std().as_raw_fd());
    let why = match look_at_holder(&directory, parent) {
        Ok(None) => {
            return Ok(Holder {
                pid,
                directory,
                _fd: fd,
            });
        }
        Ok(Some(why)) => why,
        Err(_) => "it could not be read",
    };
    Err(format!("the namespace's first process was not shown: {why}"))
}

/// Why the process of `directory` is not the holder, if it is not.
fn look_at_holder(directory: &str, parent: u32) -> Result<Option<&'static str>, NodeError> {
    let status = fs::read_text(format!("{directory}/status"))?;
    let nspid = status_field(&status, "NSpid");
    if nspid.len() < 2 || nspid.last() != Some(&"1") {
        return Ok(Some("it is not process 1 of a pid namespace"));
    }
    if status_field(&status, "PPid").first() != Some(&parent.to_string().as_str()) {
        return Ok(Some("it is not bubblewrap's child"));
    }
    if fs::readlink(format!("{directory}/ns/pid"))? == fs::readlink("/proc/self/ns/pid")? {
        return Ok(Some("it is in Orrery's own pid namespace"));
    }
    Ok(None)
}

/// Whether any child of the holder is running, read through Orrery's descriptor for it (each of its
/// threads' children, then each child's state). Anything that cannot be read counts as running.
fn holder_has_running_children(directory: &str) -> bool {
    running_children(directory).unwrap_or(true)
}

fn running_children(directory: &str) -> Result<bool, NodeError> {
    let mut children = BTreeSet::new();
    for task in fs::readdir(format!("{directory}/task"))? {
        let listed = fs::read_text(format!("{directory}/task/{task}/children"))?;
        children.extend(listed.split(' ').filter_map(|pid| pid.parse::<u32>().ok()));
    }
    for pid in children {
        let stat = match fs::read_text(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat,
            // Reaped since it was listed: not running.
            Err(error) if error.is("ENOENT") || error.is("ESRCH") => continue,
            Err(_) => return Ok(true),
        };
        let state = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next());
        if !matches!(state, Some("Z" | "X")) {
            return Ok(true);
        }
    }
    Ok(false)
}

impl HookContainment for PidNamespace {
    fn kind(&self) -> HookContainmentKind {
        HookContainmentKind::PidNamespace
    }

    fn best(&self) -> HookCompletion {
        HookCompletion::Verified
    }

    fn launch(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> HookLaunch {
        let args = BWRAP_ARGS
            .into_iter()
            .chain(["--info-fd", "4", "--"])
            .chain(self.holder.words());
        let options = SpawnOptions {
            cwd: Some("/".into()),
            env: Some(Vec::new()),
            extra_pipes: 2,
            detached: true,
            ..SpawnOptions::default()
        };
        let mut child = match spawn(&self.bubblewrap, args, options) {
            Ok(child) => child,
            Err(_) => return HookLaunch::never_started("bubblewrap could not start"),
        };
        let (open, closed) = ChildOpen::new();
        let (settled, settle) = Promise::with_resolver();
        let mut extra = std::mem::take(&mut child.extra).into_iter();
        let streams = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let (Some(control), Some(info), (Some(stdin), Some(stdout), Some(stderr))) =
            (extra.next(), extra.next(), streams)
        else {
            child.handle.kill(SIGKILL);
            return HookLaunch::never_started("bubblewrap could not start");
        };
        let (channel, listener) = HookHolderChannel::new(control, open.clone());
        let launch = Rc::new(Launch {
            child: child.handle,
            closed,
            channel,
            settle,
            exit: Cell::new(ProcessExit {
                code: None,
                signal: None,
            }),
            holder: RefCell::default(),
            named: Cell::new(None),
            ready: Cell::new(false),
            started: Cell::new(false),
            failing: Cell::new(false),
            ending: RefCell::default(),
            start: (line.clone(), cwd.to_owned(), env.clone()),
        });
        launch
            .channel
            .listen(listener, Rc::new(Heard(launch.clone())) as Rc<dyn HookHolderEvents>);
        launch.clone().read_info(info, open.clone());
        let stdio = HookStdio {
            stdin: Box::new(stdin),
            stdout: open.output(Box::new(stdout)),
            stderr: open.output(Box::new(stderr)),
        };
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
    /// Bubblewrap has ended and every pipe is closed.
    closed: Promise<()>,
    channel: HookHolderChannel,
    settle: Resolver<HookLaunchSettled>,
    exit: Cell<ProcessExit>,
    holder: RefCell<Option<Holder>>,
    /// The holder's pid as bubblewrap named it: a claim, checked by `open_holder` before it is used.
    named: Cell<Option<u32>>,
    ready: Cell<bool>,
    /// The program was started (the holder said so).
    started: Cell<bool>,
    /// It is known not to start: [`Launch::not_started`] was called.
    failing: Cell<bool>,
    ending: RefCell<Option<Promise<HookCompletion>>>,
    start: (HookCommandLine, String, HookEnv),
}

impl Launch {
    fn holder_directory(&self) -> Option<String> {
        self.holder.borrow().as_ref().map(|holder| holder.directory.clone())
    }

    fn unseen(&self) -> HookCompletion {
        if self.started.get() {
            HookCompletion::Unknown
        } else {
            HookCompletion::NotStarted
        }
    }

    /// What the kernel shows of the namespace's end, once bubblewrap and the pipes are done.
    fn shown(&self) -> HookCompletion {
        let Some(holder) = self.holder.borrow_mut().take() else {
            return self.unseen();
        };
        hook_end_completion(HookEndSeen::PidNamespace {
            started: self.started.get(),
            holder_ended: codex_exec_process_seen(&holder.directory) == ProcessSeen::Ended,
        })
    }

    /// Close the channel (the holder leaves, the namespace ends); SIGKILL the holder past the grace.
    fn end(self: &Rc<Self>) -> Promise<HookCompletion> {
        if let Some(ending) = &*self.ending.borrow() {
            return ending.clone();
        }
        self.channel.destroy();
        let launch = self.clone();
        let ending = if self.holder.borrow().is_none() {
            // Nothing of the hook's was started: bubblewrap and whatever it made go at once.
            self.child.kill(SIGKILL);
            Promise::spawn(async move {
                within(launch.closed.clone(), HOOK_STOP_GRACE_MS).await;
                launch.unseen()
            })
        } else {
            Promise::spawn(async move {
                if !within(launch.closed.clone(), HOOK_STOP_GRACE_MS).await {
                    launch.kill_holder();
                    within(launch.closed.clone(), HOOK_STOP_GRACE_MS).await;
                }
                launch.shown()
            })
        };
        *self.ending.borrow_mut() = Some(ending.clone());
        ending
    }

    fn kill_holder(&self) {
        // Through the descriptor first: the pid is the holder's only while it is there.
        if let Some(holder) = &*self.holder.borrow()
            && codex_exec_process_seen(&holder.directory) == ProcessSeen::There
        {
            let _ = orrery_sys::process::kill(holder.pid as i32, SIGKILL);
        }
    }

    /// The first reason is the one given.
    fn not_started(self: &Rc<Self>, reason: &str) {
        if self.failing.replace(true) {
            return;
        }
        let (ending, settle, reason) = (self.end(), self.settle.clone(), reason.to_owned());
        orrery_base::spawn(async move {
            let completion = match ending.await {
                HookCompletion::Verified => HookCompletion::Unknown,
                completion => completion,
            };
            settle.resolve(HookLaunchSettled::NotStarted { reason, completion });
        });
    }

    fn maybe_start(self: &Rc<Self>) {
        let Some(named) = self.named.get().filter(|_| self.ready.get()) else {
            return;
        };
        if self.holder.borrow().is_some() || self.settle.is_settled() || self.ending.borrow().is_some() {
            return;
        }
        match open_holder(named, self.child.pid()) {
            Err(why) => self.not_started(&why),
            Ok(holder) => {
                *self.holder.borrow_mut() = Some(holder);
                let (line, cwd, env) = &self.start;
                self.channel.start(line, cwd, env, None);
            }
        }
    }

    /// Bubblewrap's word on the process it made, one JSON object that may come in pieces.
    fn read_info(self: Rc<Self>, mut info: UnixStream, open: Rc<ChildOpen>) {
        orrery_base::spawn(async move {
            let _open = open;
            let mut said = Vec::new();
            while let Ok(1..) = info.read_buf(&mut said).await {
                let text = String::from_utf8_lossy(&said);
                // Anything else is not all of it yet.
                if let Ok(Json::Object(info)) = json::parse(&text)
                    && let Some(pid) = info.get("child-pid").and_then(Json::as_i64)
                    && let Some(pid) = u32::try_from(pid).ok().filter(|pid| *pid > 0)
                {
                    self.named.set(Some(pid));
                }
                self.maybe_start();
            }
        });
    }

    /// Bubblewrap that ends before the holder was shown made nothing Orrery could start a program in.
    fn watch_exit(self: Rc<Self>, open: Rc<ChildOpen>) {
        orrery_base::spawn(async move {
            self.child.exited().await;
            drop(open);
            if self.holder.borrow().is_none() && !self.started.get() {
                self.not_started("its namespace could not be made");
            }
        });
    }
}

struct Heard(Rc<Launch>);

impl HookHolderEvents for Heard {
    fn ready(&self) {
        self.0.ready.set(true);
        self.0.maybe_start();
    }

    fn started(&self) {
        self.0.started.set(true);
    }

    fn failed(&self, reason: &str) {
        self.0.not_started(reason);
    }

    fn exited(&self, exit: ProcessExit) {
        let launch = &self.0;
        launch.exit.set(exit);
        if launch
            .holder_directory()
            .is_none_or(|directory| holder_has_running_children(&directory))
        {
            launch.settle.resolve(HookLaunchSettled::Left);
            return;
        }
        let (ending, settle) = (launch.end(), launch.settle.clone());
        orrery_base::spawn(async move {
            let completion = ending.await;
            settle.resolve(HookLaunchSettled::Ended { completion });
        });
    }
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

    async fn dispose(&self) {}
}
