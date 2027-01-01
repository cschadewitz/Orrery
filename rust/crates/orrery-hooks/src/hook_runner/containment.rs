//! Hooks (#2073, experimental flag `hooks`; docs/hooks.md "Containment"): where a command hook's
//! processes run, so that Orrery can prove that every one of them has ended.
//!
//! A route is chosen once per daemon, in [`hook_containment_order`], before any hook starts:
//!
//! - `pid-namespace` (Linux, `pid_namespace.rs`): each hook runs in a user and pid namespace of its
//!   own, made by the system's bubblewrap, under a small first process of Orrery's. Its end is that
//!   first process's end, which the kernel does not let happen before every other process in the
//!   namespace has gone; nothing the hook starts can leave the namespace. The only Linux route that gives
//!   `completion: verified`, and that only about process lifetime (not file system or network
//!   isolation).
//! - `cgroup` (Linux, `cgroup.rs`): each hook runs in a cgroup v2 leaf of its own, made under the
//!   daemon's own cgroup where the daemon may make one and move a process into it (a delegated
//!   subtree: a systemd unit with `Delegate=yes`, or a daemon running as root). The program is in the
//!   leaf before it runs, and the leaf's `populated 0` is watched. But the hook's own account may move
//!   a descendant out of the leaf, so an empty leaf shows only what stayed in it: this route's best is
//!   `completion: observed` (`HOOK_CGROUP_OBSERVED_REASON`), which `require_accepted_completion`
//!   refuses. A cgroup-only host runs command hooks, but never to an end that counts.
//! - `job-object` (Windows, `job_object.rs`): each hook runs in a Job Object of its own that ends with
//!   the daemon and allows no breakaway. When Windows shows the job empty and the hook's pipes closed, it
//!   gives `completion: observed` with `assurance: job`. A program written to start a process under
//!   another process of the account gets out of the job: a documented limit, so the end is not
//!   `verified`, and one the owner accepted for the programs they trust, so
//!   `require_accepted_completion` passes it.
//!
//! Where a host has none of its system's routes, and on every other system (macOS included), command
//! hooks are refused before anything starts, with a fixed code ([`HookContainmentRefusalCode`]).

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::child_process::{ChildOutput, ChildStdin};
use orrery_base::{ProcessExit, Promise, Resolver};
use orrery_core::hooks::NODE_PLATFORM;
use orrery_model::HookAssurance;

use super::command_line::HookCommandLine;
use super::completion::HookCompletion;
use super::environment::HookEnv;

orrery_schema::string_enum! {
    /// A route a command hook can run in for a dispatch.
    pub enum HookContainmentKind {
        Cgroup = "cgroup",
        PidNamespace = "pid-namespace",
        JobObject = "job-object",
    }
}

/// The order the routes are tried in on Linux. The first one this host has is the one every hook runs
/// in. Change it here and nowhere else.
///
/// The pid namespace comes first because it is the only Linux route that can verify a hook's end: no
/// process can leave a pid namespace, and its first process cannot end before every other one in
/// it has. A cgroup leaf can be left by any process whose account may write the delegated parent,
/// which includes the hook's, so its empty leaf is only `observed` (review of #2073). The cgroup is
/// kept as the fallback for hosts without bubblewrap or user namespaces: there it still kills and
/// accounts for what stays in the leaf, but no result it gives authorizes a dispatch.
pub const HOOK_CONTAINMENT_ORDER: [HookContainmentKind; 2] =
    [HookContainmentKind::PidNamespace, HookContainmentKind::Cgroup];

/// The routes tried on `platform` (as Node spells it), in order; none where Orrery has no route for it.
pub fn hook_containment_order(platform: &str) -> &'static [HookContainmentKind] {
    match platform {
        "linux" => &HOOK_CONTAINMENT_ORDER,
        "win32" => &[HookContainmentKind::JobObject],
        _ => &[],
    }
}

/// How long a stopped hook has to end before Orrery stops waiting for it.
pub const HOOK_STOP_GRACE_MS: u64 = 2_000;

orrery_schema::string_enum! {
    /// Why command hooks are refused before anything starts.
    pub enum HookContainmentRefusalCode {
        /// An operating system Orrery has no containment route for (macOS, anything but Linux and Windows).
        Platform = "HOOK_CONTAINMENT_PLATFORM",
        /// Linux or Windows, but none of its routes (`hook_containment_order`) is available on this host
        /// (each one's reason is in the message).
        Unavailable = "HOOK_CONTAINMENT_UNAVAILABLE",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookContainmentRefusal {
    pub code: HookContainmentRefusalCode,
    pub message: String,
}

/// How one start of a hook ended, as far as its containment can say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookLaunchSettled {
    /// The program exited, its output is over and nothing of the hook's is running: `completion` says
    /// how that is known.
    Ended { completion: HookCompletion },
    /// Something of the hook's was found running when the program exited. Call `stop`.
    Left,
    /// The program never started. `completion` is `not-started` once nothing of the attempt is left,
    /// else `unknown`.
    NotStarted { reason: String, completion: HookCompletion },
}

/// Orrery's end of a pipe that the hook writes to. Dropping it closes that end.
pub struct HookOutput {
    pub stream: ChildOutput,
    _open: Rc<ChildOpen>,
}

/// The child's standard streams, which are the hook's.
pub struct HookStdio {
    pub stdin: ChildStdin,
    pub stdout: HookOutput,
    pub stderr: HookOutput,
}

/// What Node's `close` event waits for: the child's end, and Orrery's end of each of its output pipes
/// closed or read to its end. Whoever waits for one of these holds a copy, and the last one gone
/// settles the promise.
pub struct ChildOpen(Resolver<()>);

impl ChildOpen {
    pub fn new() -> (Rc<Self>, Promise<()>) {
        let (closed, resolver) = Promise::with_resolver();
        (Rc::new(ChildOpen(resolver)), closed)
    }

    /// `stream` as an output pipe that this child's close waits for.
    pub fn output(self: &Rc<Self>, stream: ChildOutput) -> HookOutput {
        HookOutput {
            stream,
            _open: self.clone(),
        }
    }
}

impl Drop for ChildOpen {
    fn drop(&mut self) {
        self.0.resolve(());
    }
}

/// One start of a hook's program inside a containment.
pub struct HookLaunch {
    /// `None` when not even the containment's first process could start.
    pub stdio: Option<HookStdio>,
    /// Settles once; see [`HookLaunchSettled`].
    pub settled: Promise<HookLaunchSettled>,
    pub control: Rc<dyn HookLaunchControl>,
}

impl HookLaunch {
    /// Not even the containment's first process could start: there is nothing to end or remove.
    pub fn never_started(reason: &str) -> Self {
        HookLaunch {
            stdio: None,
            settled: Promise::resolved(HookLaunchSettled::NotStarted {
                reason: reason.to_owned(),
                completion: HookCompletion::NotStarted,
            }),
            control: Rc::new(NeverStarted),
        }
    }
}

struct NeverStarted;

#[async_trait(?Send)]
impl HookLaunchControl for NeverStarted {
    fn exit(&self) -> ProcessExit {
        ProcessExit {
            code: None,
            signal: None,
        }
    }

    async fn stop(&self) -> HookCompletion {
        HookCompletion::NotStarted
    }

    async fn dispose(&self) {}
}

#[async_trait(?Send)]
pub trait HookLaunchControl {
    /// The program's own exit, once seen.
    fn exit(&self) -> ProcessExit;
    /// End everything of the hook's now, and say what is known of that end.
    async fn stop(&self) -> HookCompletion;
    /// Remove what the containment made for this start. Called once, after the end.
    async fn dispose(&self);
}

/// A way to start a hook's program.
pub trait HookContainment {
    fn kind(&self) -> HookContainmentKind;
    /// The most this route can say of a hook's end: `verified` for the pid namespace, `observed` otherwise.
    fn best(&self) -> HookCompletion;
    /// Why this route's ends are only `observed`; the result's `completion_reason` when it gives that.
    fn completion_reason(&self) -> Option<&'static str> {
        None
    }
    /// What an `observed` end of this route still assures; the result's `assurance` when it gives that.
    fn assurance(&self) -> Option<HookAssurance> {
        None
    }
    /// Start `line` in `cwd` with exactly `env`. A failure to start is `settled`'s `NotStarted`.
    fn launch(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> HookLaunch;
}

/// The route every hook runs in, or why there is none.
pub type HookContainmentChoice = Result<Rc<dyn HookContainment>, HookContainmentRefusal>;

/// What a route's probe found: the route, or why this host does not have it.
pub type HookContainmentProbe = Result<Rc<dyn HookContainment>, String>;

/// The first route in `order` that `probe` finds, or the refusal, which names `platform` (as Node spells
/// it) where the order has no route at all.
/// Pure but for `probe`, which the default ([`hook_containment`]) runs against this host.
pub async fn choose_hook_containment(
    platform: &str,
    order: &[HookContainmentKind],
    mut probe: impl AsyncFnMut(HookContainmentKind) -> HookContainmentProbe,
) -> HookContainmentChoice {
    let refused = |code, message: String| Err(HookContainmentRefusal { code, message });
    if order.is_empty() {
        return refused(
            HookContainmentRefusalCode::Platform,
            format!(
                "command hooks run only on Linux and Windows for now: on {platform} Orrery cannot contain a hook's processes, so it cannot prove that every one has ended"
            ),
        );
    }
    let mut why = Vec::new();
    for kind in order {
        match probe(*kind).await {
            Ok(containment) => return Ok(containment),
            Err(unavailable) => why.push(format!("{kind}: {unavailable}")),
        }
    }
    refused(
        HookContainmentRefusalCode::Unavailable,
        format!(
            "command hooks need a containment and this host has none ({})",
            why.join("; ")
        ),
    )
}

thread_local! {
    /// The daemon runs on one thread, so this is once per daemon.
    static CHOSEN: RefCell<Option<HookContainmentChoice>> = const { RefCell::new(None) };
}

/// This daemon's route, probed once (the first hook to run pays for it) and kept: a namespace made
/// by bubblewrap, then a cgroup leaf made and removed, in [`HOOK_CONTAINMENT_ORDER`]; on Windows, a Job
/// Object made and closed.
pub async fn hook_containment() -> HookContainmentChoice {
    if let Some(chosen) = CHOSEN.with_borrow(Clone::clone) {
        return chosen;
    }
    let chosen = choose_hook_containment(NODE_PLATFORM, hook_containment_order(NODE_PLATFORM), probe_this_host).await;
    CHOSEN.with_borrow_mut(|kept| kept.get_or_insert(chosen).clone())
}

#[cfg(target_os = "linux")]
async fn probe_this_host(kind: HookContainmentKind) -> HookContainmentProbe {
    let holder = super::holder::HookHolder::own().ok_or("Orrery cannot find its own program")?;
    match kind {
        HookContainmentKind::Cgroup => super::cgroup::probe_hook_cgroup(super::cgroup::own_hook_cgroup(), holder),
        HookContainmentKind::PidNamespace => {
            let bubblewrap = orrery_guards::codex_exec_isolation::system_bubblewrap();
            super::pid_namespace::probe_hook_pid_namespace(bubblewrap, holder).await
        }
        HookContainmentKind::JobObject => Err("it is on Windows only".to_owned()),
    }
}

#[cfg(windows)]
async fn probe_this_host(kind: HookContainmentKind) -> HookContainmentProbe {
    match kind {
        HookContainmentKind::JobObject => super::job_object::probe_hook_job_object(),
        HookContainmentKind::Cgroup | HookContainmentKind::PidNamespace => Err("it is on Linux only".to_owned()),
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
async fn probe_this_host(kind: HookContainmentKind) -> HookContainmentProbe {
    Err(format!("{kind} is on another system"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orrery_testkit::local;

    struct Route(HookContainmentKind);

    impl HookContainment for Route {
        fn kind(&self) -> HookContainmentKind {
            self.0
        }
        fn best(&self) -> HookCompletion {
            HookCompletion::Observed
        }
        fn launch(&self, _: &HookCommandLine, _: &str, _: &HookEnv) -> HookLaunch {
            unreachable!("nothing is started here")
        }
    }

    async fn choose(platform: &str, has: &[HookContainmentKind]) -> (Vec<HookContainmentKind>, HookContainmentChoice) {
        choose_in(hook_containment_order(platform), platform, has).await
    }

    async fn choose_in(
        order: &[HookContainmentKind],
        platform: &str,
        has: &[HookContainmentKind],
    ) -> (Vec<HookContainmentKind>, HookContainmentChoice) {
        let mut asked = Vec::new();
        let chosen = choose_hook_containment(platform, order, async |kind| {
            asked.push(kind);
            if has.contains(&kind) {
                Ok(Rc::new(Route(kind)) as Rc<dyn HookContainment>)
            } else {
                Err(format!("no {kind} here"))
            }
        })
        .await;
        (asked, chosen)
    }

    #[test]
    fn the_first_route_of_the_order_that_the_host_has_is_chosen() {
        use HookContainmentKind::{Cgroup, PidNamespace};
        local(async {
            assert_eq!(HOOK_CONTAINMENT_ORDER, [PidNamespace, Cgroup]);
            let (asked, chosen) = choose("linux", &[Cgroup, PidNamespace]).await;
            assert_eq!((asked, chosen.ok().unwrap().kind()), (vec![PidNamespace], PidNamespace));
            let (asked, chosen) = choose("linux", &[Cgroup]).await;
            assert_eq!(
                (asked, chosen.ok().unwrap().kind()),
                (vec![PidNamespace, Cgroup], Cgroup)
            );
            // The order is one argument, so it can be changed in one place.
            let (asked, chosen) = choose_in(&[Cgroup, PidNamespace], "linux", &[Cgroup, PidNamespace]).await;
            assert_eq!((asked, chosen.ok().unwrap().kind()), (vec![Cgroup], Cgroup));
        });
    }

    #[test]
    fn a_host_without_a_route_is_refused_with_each_ones_reason() {
        local(async {
            let (_, chosen) = choose("linux", &[]).await;
            assert_eq!(
                chosen.err().unwrap(),
                HookContainmentRefusal {
                    code: HookContainmentRefusalCode::Unavailable,
                    message: "command hooks need a containment and this host has none (pid-namespace: no pid-namespace here; cgroup: no cgroup here)".to_owned(),
                }
            );
        });
    }

    #[test]
    fn windows_gets_the_job_object_and_nothing_else_and_is_refused_without_it() {
        use HookContainmentKind::{Cgroup, JobObject, PidNamespace};
        local(async {
            let (asked, chosen) = choose("win32", &[Cgroup, PidNamespace, JobObject]).await;
            assert_eq!((asked, chosen.ok().unwrap().kind()), (vec![JobObject], JobObject));
            let (_, chosen) = choose("win32", &[Cgroup, PidNamespace]).await;
            assert_eq!(
                chosen.err().unwrap(),
                HookContainmentRefusal {
                    code: HookContainmentRefusalCode::Unavailable,
                    message: "command hooks need a containment and this host has none (job-object: no job-object here)"
                        .to_owned(),
                }
            );
        });
    }

    #[test]
    fn another_system_is_refused_before_any_route_is_looked_for() {
        local(async {
            for (platform, message) in [
                (
                    "darwin",
                    "command hooks run only on Linux and Windows for now: on darwin Orrery cannot contain a hook's processes, so it cannot prove that every one has ended",
                ),
                (
                    "freebsd",
                    "command hooks run only on Linux and Windows for now: on freebsd Orrery cannot contain a hook's processes, so it cannot prove that every one has ended",
                ),
            ] {
                let (asked, chosen) = choose(platform, HookContainmentKind::ALL).await;
                assert!(asked.is_empty());
                assert_eq!(
                    chosen.err().unwrap(),
                    HookContainmentRefusal {
                        code: HookContainmentRefusalCode::Platform,
                        message: message.to_owned(),
                    }
                );
            }
        });
    }
}
