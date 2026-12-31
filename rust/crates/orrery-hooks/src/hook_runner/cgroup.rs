//! Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): the `cgroup` route. Each
//! command hook runs in a cgroup v2 leaf of its own, and its end is the kernel's word that the
//! leaf holds no process (`populated 0` in `cgroup.events`).
//!
//! **Where.** The leaf is made in the daemon's own cgroup, as the unified hierarchy names it in
//! `/proc/self/cgroup` and the mount table places it. That needs a cgroup the daemon's account may
//! write: a systemd unit with `Delegate=yes` (the unit's cgroup is then the account's), or a daemon
//! running as root. The probe ([`probe_hook_cgroup`]) makes and removes one leaf and checks that the
//! kernel gives it `cgroup.kill` (Linux 5.14 and later) and `cgroup.events`.
//!
//! **In the leaf before it runs.** The program is not started directly. Orrery's holder
//! (`holder.rs`) is started first; Orrery writes its pid into the leaf's `cgroup.procs` and reads
//! `/proc/<pid>/cgroup` back to see it there, before anything else runs on the daemon's thread (so
//! the pid cannot yet have been reaped and is the holder's), and only then tells the holder to start
//! the program. Everything the program starts is born in the leaf.
//!
//! **The end.** When the program exits, the holder says so, and the leaf's `cgroup.procs` is
//! read: any process in it but the holder is a failure (`left-running`). Otherwise Orrery closes the
//! holder's channel and the holder leaves; `populated 0` then, with both of the hook's pipes closed,
//! is `observed` (never `verified`: see below). A stop (that failure, the timeout, a cancellation,
//! output over the bound) writes `1` to `cgroup.kill`, which the kernel turns into SIGKILL for every
//! process in the leaf, including any forked meanwhile, and is `observed` once `populated 0` and the
//! closing of both pipes are both seen within [`HOOK_STOP_GRACE_MS`]; otherwise `unknown`
//! ([`hook_end_completion`]). Orrery waits for `cgroup.events` through
//! the kernel's change notice (inotify), not by polling. The leaf is removed afterwards.
//!
//! **What it does not hold.** A process may leave a cgroup only by writing its pid into another
//! cgroup's `cgroup.procs`, and only where its account may write the common parent's. The hook runs
//! as the daemon's account, which may write the daemon's delegated cgroup: a descendant that writes
//! its own pid there, or asks the account's service manager to move it (`systemd-run --user
//! --scope` under a user manager), leaves the leaf, and the leaf's `populated 0` no longer covers
//! it. Such a process that still holds one of the hook's pipes keeps the stop from being `verified`;
//! one that closed them is not seen. An empty leaf and closed pipes therefore show only what stayed
//! observable, not that every descendant stopped: membership of the leaf is not enforced
//! independently of the hook's account. So this route's best is `completion: observed`, with
//! [`HOOK_CGROUP_OBSERVED_REASON`], which `require_verified_completion` refuses; it is chosen only on
//! a host without the pid namespace (`HOOK_CONTAINMENT_ORDER`), which has no such exit and is the
//! only route that gives `verified`. docs/hooks.md "Containment" says so.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::node_path::posix;
use orrery_base::{ProcessExit, Promise, Resolver};
use orrery_guards::codex_exec_isolation::parse_mount_info;
use orrery_sys::change_notice::ChangeNotice;
use orrery_sys::fs::{Access, sync as fs};
use orrery_sys::spawn::{ChildHandle, SpawnOptions, spawn};
use orrery_sys::{NodeError, crypto};

use super::command_line::HookCommandLine;
use super::completion::{HOOK_CGROUP_OBSERVED_REASON, HookCompletion, HookEndSeen, hook_end_completion};
use super::containment::{
    ChildOpen, HOOK_STOP_GRACE_MS, HookContainment, HookContainmentKind, HookContainmentProbe, HookLaunch,
    HookLaunchControl, HookLaunchSettled, HookStdio,
};
use super::environment::HookEnv;
use super::holder::{HookHolder, HookHolderChannel, HookHolderEvents};
use super::within;

/// Leaves are named so; never anything else in the daemon's cgroup.
const LEAF_PREFIX: &str = "orrery-hook-";
const SIGKILL: i32 = 9;

/// A cgroup v2 directory and its path as `/proc/<pid>/cgroup` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCgroupPlace {
    pub dir: String,
    pub path: String,
}

/// The daemon's own cgroup in the unified hierarchy, from `/proc/self/cgroup` (`0::<path>`) and the
/// mount table, or why there is none to use.
pub fn own_hook_cgroup() -> Result<HookCgroupPlace, String> {
    own_hook_cgroup_from(|file| fs::read_text(file))
}

/// [`own_hook_cgroup`], reading through `read`.
pub fn own_hook_cgroup_from(read: impl Fn(&str) -> Result<String, NodeError>) -> Result<HookCgroupPlace, String> {
    let Ok(cgroup) = read("/proc/self/cgroup") else {
        return Err("/proc/self/cgroup cannot be read".to_owned());
    };
    let Some(path) = unified(&cgroup) else {
        return Err("this process is in no cgroup v2 (unified) hierarchy".to_owned());
    };
    if !path.starts_with('/') || path.ends_with(" (deleted)") {
        return Err(format!("this process's cgroup is not usable ({path})"));
    }
    let Ok(mounts) = read("/proc/self/mountinfo") else {
        return Err("/proc/self/mountinfo cannot be read".to_owned());
    };
    for mount in parse_mount_info(&mounts) {
        if mount.r#type != "cgroup2" {
            continue;
        }
        let root = if mount.root == "/" { "" } else { mount.root.as_str() };
        // Only below the directory that the mount shows, by whole components.
        if let Some(below) = path.strip_prefix(root)
            && (root.is_empty() || below.is_empty() || below.starts_with('/'))
        {
            return Ok(HookCgroupPlace {
                dir: posix::join(&[&mount.point, below]),
                path: path.to_owned(),
            });
        }
    }
    Err("no cgroup2 file system is mounted where this process's cgroup can be reached".to_owned())
}

/// The unified hierarchy's path in a `/proc/<pid>/cgroup`.
fn unified(cgroup: &str) -> Option<&str> {
    cgroup.split('\n').find_map(|entry| entry.strip_prefix("0::"))
}

/// `populated` from a leaf's `cgroup.events`; `None` when it cannot be read as one.
fn populated(leaf: &str) -> Option<bool> {
    let events = fs::read_text(posix::join(&[leaf, "cgroup.events"])).ok()?;
    events.split('\n').find_map(|line| match line {
        "populated 0" => Some(false),
        "populated 1" => Some(true),
        _ => None,
    })
}

/// True once the kernel says `leaf` is empty, false at `ms` or when it cannot be read. Waits on the
/// kernel's change notice for `cgroup.events`; the file is read again after the watch is armed, so
/// a change between the two is not missed.
async fn when_empty(leaf: &str, ms: u64) -> bool {
    let Ok(notice) = ChangeNotice::on(posix::join(&[leaf, "cgroup.events"])) else {
        return false;
    };
    let empty = async {
        while populated(leaf)? {
            notice.next().await.ok()?;
        }
        Some(())
    };
    matches!(
        tokio::time::timeout(Duration::from_millis(ms), empty).await,
        Ok(Some(()))
    )
}

/// The `cgroup` route on this host, or why it is not available: the daemon's cgroup can be written,
/// and a leaf made in it has `cgroup.kill` and `cgroup.events`. The probe leaf is removed again.
pub fn probe_hook_cgroup(place: Result<HookCgroupPlace, String>, holder: HookHolder) -> HookContainmentProbe {
    let place = place?;
    let writable = fs::access(posix::join(&[&place.dir, "cgroup.procs"]), Access::W_OK)
        .and_then(|()| fs::access(&place.dir, Access::W_OK | Access::X_OK));
    if writable.is_err() {
        return Err(format!(
            "the daemon's cgroup ({}) is not delegated to its account (run the daemon in a unit with Delegate=yes)",
            place.path
        ));
    }
    let name = format!("{LEAF_PREFIX}probe-{}", random_hex::<6>());
    let probe = posix::join(&[&place.dir, &name]);
    if let Err(error) = fs::mkdir(&probe) {
        return Err(format!(
            "a cgroup cannot be made in the daemon's cgroup ({})",
            error.code
        ));
    }
    let has = |file: &str| fs::exists(posix::join(&[&probe, file]));
    let missing = if !has("cgroup.kill") {
        Some("the kernel has no cgroup.kill (Linux 5.14 or later is needed)")
    } else if !has("cgroup.events") {
        Some("the kernel has no cgroup.events")
    } else {
        None
    };
    // Left empty if this fails; the next probe makes another name.
    let _ = fs::rmdir(&probe);
    match missing {
        Some(missing) => Err(missing.to_owned()),
        None => Ok(hook_cgroup_containment(place, holder)),
    }
}

fn random_hex<const N: usize>() -> String {
    orrery_js::buffer::to_hex(&crypto::random_bytes::<N>())
}

/// The `cgroup` route in `place`, without probing.
pub fn hook_cgroup_containment(place: HookCgroupPlace, holder: HookHolder) -> Rc<dyn HookContainment> {
    Rc::new(Cgroup { place, holder })
}

struct Cgroup {
    place: HookCgroupPlace,
    holder: HookHolder,
}

impl HookContainment for Cgroup {
    fn kind(&self) -> HookContainmentKind {
        HookContainmentKind::Cgroup
    }

    fn best(&self) -> HookCompletion {
        HookCompletion::Observed
    }

    fn completion_reason(&self) -> Option<&'static str> {
        Some(HOOK_CGROUP_OBSERVED_REASON)
    }

    fn launch(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> HookLaunch {
        let name = format!("{LEAF_PREFIX}{}", random_hex::<9>());
        let leaf = posix::join(&[&self.place.dir, &name]);
        let leaf_path = match self.place.path.as_str() {
            "/" => format!("/{name}"),
            path => format!("{path}/{name}"),
        };
        let made = fs::mkdir(&leaf).is_ok();
        let options = SpawnOptions {
            cwd: Some("/".into()),
            env: Some(Vec::new()),
            extra_pipes: 1,
            detached: true,
            ..SpawnOptions::default()
        };
        let started = spawn(&self.holder.file, &self.holder.args, options)
            .ok()
            .and_then(|mut child| {
                let control = child.extra.pop()?;
                let streams = (child.stdin?, child.stdout?, child.stderr?);
                Some((child.handle, control, streams))
            });
        let Some((child, control, (stdin, stdout, stderr))) = started else {
            if made {
                let _ = fs::rmdir(&leaf);
            }
            return HookLaunch::never_started(if made {
                "the holder could not start"
            } else {
                "its cgroup could not be made"
            });
        };
        // Before anything is awaited, so before the holder can be reaped: its pid is still its own.
        let placed = if made {
            place_holder(child.pid(), &leaf, &leaf_path)
        } else {
            Err("its cgroup could not be made".to_owned())
        };

        let (open, closed) = ChildOpen::new();
        let (settled, settle) = Promise::with_resolver();
        let (channel, listener) = HookHolderChannel::new(control, open.clone());
        let launch = Rc::new(Launch {
            child,
            closed,
            channel,
            settle,
            exit: Cell::new(ProcessExit {
                code: None,
                signal: None,
            }),
            leaf,
            made,
            placed: placed.is_ok(),
            started: Cell::new(false),
            failing: Cell::new(false),
            stopping: RefCell::default(),
            start: (line.clone(), cwd.to_owned(), env.clone()),
        });
        let stdio = HookStdio {
            stdin: Box::new(stdin),
            stdout: open.output(Box::new(stdout)),
            stderr: open.output(Box::new(stderr)),
        };
        match placed {
            Ok(()) => launch
                .channel
                .listen(listener, Rc::new(Heard(launch.clone())) as Rc<dyn HookHolderEvents>),
            Err(why) => {
                drop(listener);
                launch.not_started(&why);
            }
        }
        launch.clone().watch_exit(open);
        HookLaunch {
            stdio: Some(stdio),
            settled,
            control: Rc::new(Control(launch)),
        }
    }
}

/// Move the holder into the leaf, and see it there.
fn place_holder(pid: u32, leaf: &str, leaf_path: &str) -> Result<(), String> {
    let place = || {
        fs::write_file(posix::join(&[leaf, "cgroup.procs"]), format!("{pid}\n"))?;
        fs::read_text(format!("/proc/{pid}/cgroup"))
    };
    match place() {
        Ok(cgroup) if unified(&cgroup) == Some(leaf_path) => Ok(()),
        Ok(_) => Err("it was not seen in its cgroup".to_owned()),
        Err(error) => Err(format!("it could not be moved into its cgroup ({})", error.code)),
    }
}

struct Launch {
    child: ChildHandle,
    /// The holder has ended and every pipe is closed.
    closed: Promise<()>,
    channel: HookHolderChannel,
    settle: Resolver<HookLaunchSettled>,
    exit: Cell<ProcessExit>,
    leaf: String,
    made: bool,
    /// The kernel showed the holder in the leaf.
    placed: bool,
    started: Cell<bool>,
    /// It is known not to start: [`Launch::not_started`] was called.
    failing: Cell<bool>,
    stopping: RefCell<Option<Promise<HookCompletion>>>,
    start: (HookCommandLine, String, HookEnv),
}

impl Launch {
    fn kill_file(&self) -> String {
        posix::join(&[&self.leaf, "cgroup.kill"])
    }

    /// Whether the leaf holds a process but the holder; one that cannot be read counts as holding one.
    fn left_besides_the_holder(&self) -> bool {
        let holder = self.child.pid().to_string();
        match fs::read_text(posix::join(&[&self.leaf, "cgroup.procs"])) {
            Ok(processes) => processes.split('\n').any(|pid| !pid.is_empty() && pid != holder),
            Err(_) => true,
        }
    }

    /// What is seen of the end of everything in the leaf: the kernel's `populated 0`, and both pipes
    /// closed (nothing outside the leaf still holds them). At most `observed`.
    async fn ended(&self) -> HookCompletion {
        let (leaf_empty, pipes_closed) = tokio::join!(
            when_empty(&self.leaf, HOOK_STOP_GRACE_MS),
            within(self.closed.clone(), HOOK_STOP_GRACE_MS),
        );
        hook_end_completion(HookEndSeen::Cgroup {
            started: self.started.get(),
            leaf_empty,
            pipes_closed,
        })
    }

    fn stop(self: &Rc<Self>) -> Promise<HookCompletion> {
        if let Some(stopping) = &*self.stopping.borrow() {
            return stopping.clone();
        }
        self.channel.destroy();
        let launch = self.clone();
        let stopping = if !self.placed {
            // The holder is outside any leaf and ran nothing of the hook's: it is Orrery's child to end.
            self.child.kill(SIGKILL);
            Promise::spawn(async move {
                if within(launch.closed.clone(), HOOK_STOP_GRACE_MS).await {
                    HookCompletion::NotStarted
                } else {
                    HookCompletion::Unknown
                }
            })
        } else if fs::write_file(self.kill_file(), "1").is_err() {
            Promise::resolved(HookCompletion::Unknown)
        } else {
            Promise::spawn(async move { launch.ended().await })
        };
        *self.stopping.borrow_mut() = Some(stopping.clone());
        stopping
    }

    /// The first reason is the one given.
    fn not_started(self: &Rc<Self>, reason: &str) {
        if self.failing.replace(true) {
            return;
        }
        let (stopping, settle, reason) = (self.stop(), self.settle.clone(), reason.to_owned());
        orrery_base::spawn(async move {
            let completion = match stopping.await {
                HookCompletion::Verified | HookCompletion::Observed => HookCompletion::Unknown,
                completion => completion,
            };
            settle.resolve(HookLaunchSettled::NotStarted { reason, completion });
        });
    }

    /// A holder that ends before the program started ran nothing of the hook's.
    fn watch_exit(self: Rc<Self>, open: Rc<ChildOpen>) {
        orrery_base::spawn(async move {
            self.child.exited().await;
            drop(open);
            if !self.started.get() {
                self.not_started("the holder ended before the program started");
            }
        });
    }
}

struct Heard(Rc<Launch>);

impl HookHolderEvents for Heard {
    fn ready(&self) {
        let launch = &self.0;
        if launch.stopping.borrow().is_none() {
            let (line, cwd, env) = &launch.start;
            launch.channel.start(line, cwd, env, Some(&launch.kill_file()));
        }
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
        if launch.left_besides_the_holder() {
            launch.settle.resolve(HookLaunchSettled::Left);
            return;
        }
        // Nothing but the holder: it leaves, and the leaf is shown empty.
        launch.channel.end();
        let launch = launch.clone();
        orrery_base::spawn(async move {
            let completion = launch.ended().await;
            launch.settle.resolve(HookLaunchSettled::Ended { completion });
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
        self.0.stop().await
    }

    async fn dispose(&self) {
        if self.0.made {
            // Not empty, or already gone: left for the daemon's account to see.
            let _ = fs::rmdir(&self.0.leaf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This process's cgroup on a host whose `/proc/self` has these two files.
    fn own(cgroup: &str, mounts: &str) -> Result<HookCgroupPlace, String> {
        own_hook_cgroup_from(|file| match file {
            "/proc/self/cgroup" => Ok(cgroup.to_owned()),
            "/proc/self/mountinfo" => Ok(mounts.to_owned()),
            other => unreachable!("{other} is not read"),
        })
    }

    fn mount_info(root: &str, point: &str) -> String {
        format!("30 25 0:26 {root} {point} rw,nosuid,nodev,noexec,relatime shared:4 - cgroup2 cgroup2 rw,nsdelegate\n")
    }

    fn place(dir: &str, path: &str) -> HookCgroupPlace {
        HookCgroupPlace {
            dir: dir.to_owned(),
            path: path.to_owned(),
        }
    }

    #[test]
    fn the_daemons_cgroup_is_found_under_the_unified_mount() {
        assert_eq!(
            own("0::/system.slice/orrery.service\n", &mount_info("/", "/sys/fs/cgroup")),
            Ok(place(
                "/sys/fs/cgroup/system.slice/orrery.service",
                "/system.slice/orrery.service"
            ))
        );
        // A hybrid host mounts it elsewhere; a bound subtree shows only part of the hierarchy.
        assert_eq!(
            own(
                "1:cpu:/\n0::/user.slice/a.scope\n",
                &mount_info("/user.slice", "/sys/fs/cgroup/unified")
            ),
            Ok(place("/sys/fs/cgroup/unified/a.scope", "/user.slice/a.scope"))
        );
    }

    #[test]
    fn a_cgroup_that_cannot_be_reached_is_refused_with_the_reason() {
        let mount = "/sys/fs/cgroup";
        for (cgroup, mounts, why) in [
            // No unified hierarchy.
            ("1:cpu:/\n", String::new(), "no cgroup v2"),
            // A removed cgroup.
            ("0::/gone (deleted)\n", mount_info("/", mount), "not usable"),
            // No mount that reaches it.
            ("0::/a/b\n", mount_info("/c", mount), "no cgroup2 file system"),
        ] {
            let refused = own(cgroup, &mounts).unwrap_err();
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn this_routes_ends_are_only_observed_and_say_why() {
        let holder = HookHolder {
            file: "/nowhere".to_owned(),
            args: Vec::new(),
        };
        let route = hook_cgroup_containment(place("/nowhere", "/nowhere"), holder);
        assert_eq!(route.kind(), HookContainmentKind::Cgroup);
        assert_eq!(route.best(), HookCompletion::Observed);
        assert_eq!(route.completion_reason(), Some(HOOK_CGROUP_OBSERVED_REASON));
    }
}
