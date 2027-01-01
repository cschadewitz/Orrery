//! `hook-runner-containment-2073.test.ts`: command hook containment (#2073, docs/hooks.md
//! "Containment"): in each route this host has, a descendant that leaves the hook's session and
//! process group with an empty environment from `/` (the gap the `/proc` scan of #1935 could not see)
//! is caught and ended. The result is `verified` only from the pid namespace, once the kernel showed
//! that end; a Windows Job Object's is `observed` with `assurance: job`, which counts too; a cgroup leaf's
//! is `observed` alone, which does not, since the hook's account may move a descendant out of the leaf.
//! What is Windows' own is in `job_object.rs`. A synthetic supervisor (no kernel containment, no escape attempt: a harmless
//! program and a scripted observation) checks that verdict.
//!
//! CI names the routes its host is set up for in `ORRERY_HOOK_TEST_CONTAINMENT` (`cgroup`,
//! `pid-namespace`, both comma-separated, `job-object`, or `none`); the suite then fails unless this
//! host has exactly those. A route this host lacks is checked through its refusal instead.
//!
//! Which route a host gets, and what each observation amounts to, are the unit tests of
//! `containment.rs` and `completion.rs`. The diagnostic `/proc` scan is not ported: the daemon never
//! runs it.

use std::cell::Cell;
use std::fs;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{ProcessExit, Promise, Signal};
use orrery_core::hooks::NODE_PLATFORM;
use orrery_hooks::hook_runner::{
    ChildOpen, HOOK_CGROUP_OBSERVED_REASON, HOOK_JOB_OBSERVED_REASON, HookCommandFailure as Failure, HookCommandLine,
    HookCommandOutcome as Outcome, HookCommandRequest, HookCommandResult, HookCompletion, HookContainment,
    HookContainmentKind as Kind, HookEndSeen, HookEnv, HookLaunch, HookLaunchControl, HookLaunchSettled, HookStdio,
    hook_containment_order, hook_end_completion, require_accepted_completion,
};
#[cfg(target_os = "linux")]
use orrery_hooks::hook_runner::{
    HookCgroupPlace, hook_cgroup_containment, own_hook_cgroup, probe_hook_cgroup, probe_hook_pid_namespace,
};
use orrery_model::HookAssurance;
use orrery_model::HookEventName as Event;
use orrery_model::hooks::HookDecisionValue as Decision;
use orrery_sys::spawn::{ChildHandle, SpawnOptions, spawn};
use orrery_testkit::local;

#[cfg(target_os = "linux")]
use crate::support::holder;
use crate::support::{Bench, SIGKILL, Where, best, chosen, fixture, node, node_hook, only, probe, read_json};

const ASK: &str = r#"{"decision":"ask","reason":"r"}"#;

/// The `orrery-hook-` leaves in this process's own cgroup. Windows has none.
#[cfg(windows)]
fn leaves() -> Vec<String> {
    Vec::new()
}

/// The `orrery-hook-` leaves in this process's own cgroup.
#[cfg(target_os = "linux")]
fn leaves() -> Vec<String> {
    let Ok(own) = own_hook_cgroup() else {
        return Vec::new();
    };
    let names = fs::read_dir(own.dir).unwrap();
    names
        .map(|name| name.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("orrery-hook-"))
        .collect()
}

#[test]
fn this_host_has_exactly_the_routes_it_is_set_up_for() {
    local(async {
        let mut available = Vec::new();
        for kind in hook_containment_order(NODE_PLATFORM) {
            if probe(*kind).await.is_ok() {
                available.push(*kind);
            }
        }
        if let Ok(expected) = std::env::var("ORRERY_HOOK_TEST_CONTAINMENT") {
            let names: Vec<_> = available.iter().map(|kind| kind.as_str()).collect();
            let names = if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(",")
            };
            assert_eq!(names, expected);
        }
        let choice = Bench::new().await.choice;
        assert_eq!(choice.ok().map(|route| route.kind()), available.first().copied());
    });
}

#[cfg(target_os = "linux")]
mod the_probes {
    use super::*;

    #[test]
    fn a_cgroup_this_account_cannot_write_is_not_used() {
        let work = tempfile::tempdir().unwrap();
        // A plain directory has no cgroup.procs to write.
        let place = HookCgroupPlace {
            dir: work.path().to_str().unwrap().to_owned(),
            path: "/not-a-cgroup".to_owned(),
        };
        let unavailable = probe_hook_cgroup(Ok(place), holder()).err().unwrap();
        assert!(unavailable.contains("not delegated"), "{unavailable}");
        let none = probe_hook_cgroup(Err("none here".to_owned()), holder()).err();
        assert_eq!(none.as_deref(), Some("none here"));
    }

    #[test]
    fn without_a_bubblewrap_that_can_make_the_namespaces_there_is_no_pid_namespace() {
        local(async {
            assert_eq!(
                probe_hook_pid_namespace(None, holder()).await.err().as_deref(),
                Some("the system has no bubblewrap (bwrap) that only root can change")
            );
            // `false` stands in for a bubblewrap the kernel or AppArmor refuses.
            let refusing = ["/usr/bin/false", "/bin/false"];
            let refusing = refusing
                .into_iter()
                .find(|path| std::path::Path::new(path).exists())
                .unwrap();
            let refused = probe_hook_pid_namespace(Some(refusing.to_owned()), holder())
                .await
                .err()
                .unwrap();
            assert!(refused.contains("could not make a user and pid namespace"), "{refused}");
        });
    }
}

/// One route, or the check that a host without it refuses `request` before anything starts.
async fn in_route(
    kind: Kind,
    request: impl AsyncFnOnce(&Bench) -> HookCommandRequest,
) -> Option<(Bench, HookCommandResult)> {
    let bench = Bench::with(only(kind).await);
    let request = request(&bench).await;
    let result = bench.run(request).await;
    assert!(result.is_some() || !bench.exists("child"));
    result.map(|result| (bench, result))
}

async fn catches_and_ends_a_descendant_that_left_with_no_trace_of_the_hook(kind: Kind) {
    let ran = in_route(kind, async |bench| {
        let child = bench.file("child");
        let args = ["detach", &child, "20000", "setsid", "scrub", "away"];
        node_hook(Event::StepCompleting, &args).await
    });
    let Some((bench, result)) = ran.await else {
        return;
    };
    let detached: Where = bench.read("child");
    let _leftover = bench.leftover(&detached);
    assert_eq!(result.outcome, Outcome::Failed);
    assert_eq!(result.decision, Decision::Fail);
    assert_eq!(result.failure, Some(Failure::LeftRunning));
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.completion, best(kind));
    assert_eq!(result.containment, Some(kind));
    assert!(result.scratch_removed);
    // The descendant stayed where it was born, so the end the route saw covers it.
    assert!(!detached.still_running());
    match kind {
        Kind::PidNamespace => assert!(!detached.is_outside()),
        Kind::Cgroup => {
            // Born in a leaf of its own, which is removed once it is empty.
            let (_, leaf) = detached.cgroup.rsplit_once('/').unwrap();
            let hex = leaf.strip_prefix("orrery-hook-").unwrap();
            assert!(hex.len() == 18 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert!(!leaves().iter().any(|name| name == leaf));
        }
        Kind::JobObject => {}
    }
}

async fn gives_a_clean_hooks_own_answer(kind: Kind) {
    let ran = in_route(kind, async |_| node_hook(Event::ToolPre, &["print", ASK]).await);
    let Some((_, result)) = ran.await else {
        return;
    };
    assert_eq!(result.outcome, Outcome::Blocked);
    assert_eq!(result.decision, Decision::Ask);
    assert_eq!(result.completion, best(kind));
    assert_eq!(result.containment, Some(kind));
    match kind {
        Kind::PidNamespace => {
            assert_eq!(result.completion_reason, None);
            assert_eq!(
                require_accepted_completion(result).unwrap().reason.as_deref(),
                Some("r")
            );
        }
        Kind::Cgroup => {
            assert_eq!(result.completion_reason, Some(HOOK_CGROUP_OBSERVED_REASON));
            let refused = require_accepted_completion(result).unwrap_err().to_string();
            assert!(refused.contains("only observed"), "{refused}");
        }
        Kind::JobObject => {
            assert_eq!(result.completion_reason, Some(HOOK_JOB_OBSERVED_REASON));
            assert_eq!(result.assurance, Some(HookAssurance::Job));
            assert_eq!(
                require_accepted_completion(result).unwrap().reason.as_deref(),
                Some("r")
            );
        }
    }
}

async fn ends_a_hook_at_its_timeout_with_everything_it_started(kind: Kind) {
    let ran = in_route(kind, async |bench| HookCommandRequest {
        timeout_seconds: 1,
        ..node_hook(Event::ToolPre, &["grandchild", &bench.file("child")]).await
    });
    let Some((bench, result)) = ran.await else {
        return;
    };
    let grandchild: Where = bench.read("child");
    let _leftover = bench.leftover(&grandchild);
    assert_eq!(result.outcome, Outcome::Timeout);
    assert_eq!(result.failure, Some(Failure::Timeout));
    assert_eq!(result.completion, best(kind));
    assert_eq!(result.containment, Some(kind));
    assert!(!grandchild.still_running());
}

/// The daemon's death closes every descriptor it holds and does nothing else: so does the end of the
/// runtime that serves them. (On this same thread, whose own end would be another word to
/// bubblewrap, `--die-with-parent`.)
fn leaves_nothing_running_when_orrery_goes_away(kind: Kind) {
    let work = tempfile::tempdir().unwrap();
    let file = work.path().join("child");
    let started = local(async {
        let Ok(route) = probe(kind).await else {
            return false;
        };
        let line = HookCommandLine {
            file: node().to_owned(),
            args: vec![
                fixture("hook.mjs"),
                "grandchild".to_owned(),
                file.to_str().unwrap().to_owned(),
            ],
            windows_verbatim_arguments: false,
        };
        let env = HookEnv::from([("PATH".to_owned(), std::env::var("PATH").unwrap())]);
        let launch = route.launch(&line, work.path().to_str().unwrap(), &env);
        while !fs::read_to_string(&file).is_ok_and(|text| text.ends_with('}')) {
            assert!(!launch.settled.is_settled());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let child: Where = read_json(&file);
        assert!(child.still_running());
        // Nobody stops it, and nothing here says a word to it. A job is a handle that this end holds, which
        // the daemon's death closes too.
        if kind == Kind::JobObject {
            drop(launch.control);
        } else {
            std::mem::forget(launch.control);
        }
        true
    });
    if !started {
        return;
    }
    let child: Where = read_json(&file);
    for _ in 0..500 {
        if !child.still_running() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = orrery_sys::process::kill(child.pid, SIGKILL);
    panic!("{child:?} still runs");
}

macro_rules! in_the_route {
    ($name:ident, $kind:expr) => {
        mod $name {
            use super::*;

            #[test]
            fn a_descendant_that_left_with_no_trace_of_the_hook_is_caught_and_ended() {
                local(catches_and_ends_a_descendant_that_left_with_no_trace_of_the_hook(
                    $kind,
                ));
            }

            #[test]
            fn a_clean_hooks_own_answer_is_given_as_this_route_can() {
                local(gives_a_clean_hooks_own_answer($kind));
            }

            #[test]
            fn a_hook_ends_at_its_timeout_with_everything_it_started() {
                local(ends_a_hook_at_its_timeout_with_everything_it_started($kind));
            }

            #[test]
            fn nothing_of_the_hooks_is_left_running_when_orrery_goes_away() {
                leaves_nothing_running_when_orrery_goes_away($kind);
            }
        }
    };
}

in_the_route!(in_the_pid_namespace_route, Kind::PidNamespace);
in_the_route!(in_the_cgroup_route, Kind::Cgroup);
in_the_route!(in_the_job_object_route, Kind::JobObject);

/// A synthetic supervisor: a route with no kernel containment behind it. It runs a harmless program
/// (the fixture's `print`, which leaves nothing behind), and when the program's pipes have closed it
/// reports a scripted observation, as a route would, through `hook_end_completion`. Nothing tries to
/// leave anything; only the verdict on what was seen is under test.
struct Synthetic(HookEndSeen);

struct Supervised {
    child: ChildHandle,
    exit: Rc<Cell<ProcessExit>>,
}

#[async_trait(?Send)]
impl HookLaunchControl for Supervised {
    fn exit(&self) -> ProcessExit {
        self.exit.get()
    }

    async fn stop(&self) -> HookCompletion {
        self.child.kill(SIGKILL);
        HookCompletion::Unknown
    }

    async fn dispose(&self) {}
}

impl HookContainment for Synthetic {
    fn kind(&self) -> Kind {
        match self.0 {
            HookEndSeen::Cgroup { .. } => Kind::Cgroup,
            HookEndSeen::PidNamespace { .. } => Kind::PidNamespace,
            HookEndSeen::JobObject { .. } => Kind::JobObject,
        }
    }

    fn best(&self) -> HookCompletion {
        best(self.kind())
    }

    fn completion_reason(&self) -> Option<&'static str> {
        (self.kind() == Kind::Cgroup).then_some(HOOK_CGROUP_OBSERVED_REASON)
    }

    fn launch(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> HookLaunch {
        let options = SpawnOptions {
            cwd: Some(cwd.into()),
            env: Some(env.iter().map(|(name, value)| (name.into(), value.into())).collect()),
            ..SpawnOptions::default()
        };
        let child = spawn(&line.file, &line.args, options).unwrap();
        let (open, closed) = ChildOpen::new();
        let stdio = HookStdio {
            stdin: Box::new(child.stdin.unwrap()),
            stdout: open.output(Box::new(child.stdout.unwrap())),
            stderr: open.output(Box::new(child.stderr.unwrap())),
        };
        let exit = Rc::new(Cell::new(ProcessExit {
            code: None,
            signal: None,
        }));
        let (seen, exited, ended) = (self.0, exit.clone(), child.handle.exited());
        HookLaunch {
            stdio: Some(stdio),
            settled: Promise::spawn(async move {
                let end = ended.await;
                exited.set(ProcessExit {
                    code: end.code,
                    signal: end.signal.and_then(Signal::from_number),
                });
                drop(open);
                closed.await;
                HookLaunchSettled::Ended {
                    completion: hook_end_completion(seen),
                }
            }),
            control: Rc::new(Supervised {
                child: child.handle,
                exit,
            }),
        }
    }
}

mod the_verdict_from_a_synthetic_supervisor {
    use super::*;

    async fn supervised(seen: HookEndSeen) -> HookCommandResult {
        let bench = Bench::with(chosen(Rc::new(Synthetic(seen))));
        let request = node_hook(Event::ToolPre, &["print", ASK]).await;
        let result = bench.run(request).await.unwrap();
        assert_eq!(result.outcome, Outcome::Blocked);
        assert_eq!(result.decision, Decision::Ask);
        result
    }

    #[test]
    fn a_cgroup_observation_alone_is_observed_with_its_reason_and_refused() {
        local(async {
            let result = supervised(HookEndSeen::Cgroup {
                started: true,
                leaf_empty: true,
                pipes_closed: true,
            })
            .await;
            assert_eq!(result.completion, HookCompletion::Observed);
            assert_eq!(result.completion_reason, Some(HOOK_CGROUP_OBSERVED_REASON));
            assert_eq!(result.containment, Some(Kind::Cgroup));
            let refused = require_accepted_completion(result).unwrap_err().to_string();
            assert!(refused.contains("only observed"), "{refused}");
        });
    }

    #[test]
    fn a_pid_namespaces_holder_confirmed_end_is_verified_and_passes() {
        local(async {
            let result = supervised(HookEndSeen::PidNamespace {
                started: true,
                holder_ended: true,
            })
            .await;
            assert_eq!(result.completion, HookCompletion::Verified);
            assert_eq!(result.completion_reason, None);
            assert_eq!(
                require_accepted_completion(result).unwrap().reason.as_deref(),
                Some("r")
            );
        });
    }

    #[test]
    fn a_pid_namespace_whose_holders_end_was_not_shown_is_unknown_and_refused() {
        local(async {
            let result = supervised(HookEndSeen::PidNamespace {
                started: true,
                holder_ended: false,
            })
            .await;
            assert_eq!(result.completion, HookCompletion::Unknown);
            assert!(!result.scratch_removed);
            assert!(require_accepted_completion(result).is_err());
        });
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_cgroup_route_in_a_cgroup_that_is_not_one_starts_nothing() {
    local(async {
        // A plain directory: its `cgroup.procs` is an ordinary file, and the kernel never shows the
        // holder in it, so the program is never started.
        let fake = tempfile::tempdir().unwrap();
        let place = HookCgroupPlace {
            dir: fake.path().to_str().unwrap().to_owned(),
            path: "/orrery-not-a-cgroup".to_owned(),
        };
        let bench = Bench::with(chosen(hook_cgroup_containment(place, holder())));
        let request = node_hook(Event::ToolPre, &["probe", &bench.file("probe")]).await;
        let result = bench.run(request).await.unwrap();
        assert_eq!(result.outcome, Outcome::Failed);
        assert_eq!(result.failure, Some(Failure::Spawn));
        assert_eq!(result.completion, HookCompletion::NotStarted);
        assert_eq!(result.containment, Some(Kind::Cgroup));
        assert_eq!(
            result.message.as_deref(),
            Some("could not start: it was not seen in its cgroup")
        );
        assert!(!bench.exists("probe"));
    });
}
