//! `hook-runner-containment-2073.test.ts`: the `job-object` route's own steps over a stand-in for Windows,
//! whose job is only a list, and then what only Windows itself can show. The cases every route shares are
//! in `containment.rs`.

#[cfg(unix)]
mod over_a_stand_in_for_windows {
    use std::cell::{Cell, RefCell};
    use std::io::Write;
    use std::rc::Rc;

    use orrery_hooks::hook_runner::{
        HOOK_JOB_OBSERVED_REASON, HookCommandFailure as Failure, HookCommandLine, HookCommandOutcome as Outcome,
        HookCommandRequest, HookCommandResult, HookCompletion, HookContainmentKind, HookEnv, HookJob, HookJobOthers,
        HookJobs, hook_job_object_containment, probe_hook_job_object_in, require_accepted_completion,
    };
    use orrery_model::hooks::HookDecisionValue as Decision;
    use orrery_model::{HookAssurance, HookEventName as Event};
    use orrery_sys::NodeError;
    use orrery_sys::spawn::{ChildHandle, ChildProcess, SpawnOptions, UnixStream, spawn};
    use orrery_testkit::local;

    use crate::support::{Bench, SIGKILL, chosen, node_hook};

    const NONE: HookJobOthers = HookJobOthers { running: 0, unsure: 0 };

    /// What of the stand-in a test changes.
    struct Change {
        create: Result<(), String>,
        assign: Result<(), String>,
        resume: Result<(), String>,
        others: Box<dyn Fn() -> Result<HookJobOthers, String>>,
        /// Whether the job is ever empty.
        empties: bool,
    }

    impl Default for Change {
        fn default() -> Self {
            Change {
                create: Ok(()),
                assign: Ok(()),
                resume: Ok(()),
                others: Box::new(|| Ok(NONE)),
                empties: true,
            }
        }
    }

    #[derive(Default)]
    struct StandIn {
        change: Change,
        calls: RefCell<Vec<&'static str>>,
    }

    impl StandIn {
        fn call(&self, name: &'static str) {
            self.calls.borrow_mut().push(name);
        }

        /// Run `request` with this in Windows' place.
        async fn run(self: &Rc<Self>, request: HookCommandRequest) -> HookCommandResult {
            let bench = Bench::with(chosen(hook_job_object_containment(Rc::new(Windows(self.clone())))));
            bench.run(request).await.unwrap()
        }
    }

    struct Windows(Rc<StandIn>);

    impl HookJobs for Windows {
        fn create(&self) -> Result<Box<dyn HookJob>, String> {
            self.0.call("create");
            self.0.change.create.clone()?;
            Ok(Box::new(Job {
                windows: self.0.clone(),
                placed: RefCell::default(),
                go: RefCell::default(),
                ended: Cell::new(false),
            }))
        }
    }

    struct Job {
        windows: Rc<StandIn>,
        placed: RefCell<Option<ChildHandle>>,
        /// The program waits for a line here.
        go: RefCell<Option<UnixStream>>,
        ended: Cell<bool>,
    }

    impl HookJob for Job {
        fn start(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> Result<ChildProcess, NodeError> {
            self.windows.call("start");
            let options = SpawnOptions {
                cwd: Some(cwd.into()),
                env: Some(env.iter().map(|(name, value)| (name.into(), value.into())).collect()),
                extra_pipes: 1,
                ..SpawnOptions::default()
            };
            // Stopped before its first instruction: a shell in its place until it is told to go.
            let script = "read go <&3 && exec \"$0\" \"$@\" 3<&-";
            let args = ["-c", script, &line.file].into_iter();
            let mut child = spawn("/bin/sh", args.chain(line.args.iter().map(String::as_str)), options)?;
            *self.go.borrow_mut() = child.extra.pop();
            Ok(child)
        }

        fn assign(&self, program: &ChildHandle) -> Result<(), String> {
            self.windows.call("assign");
            self.windows.change.assign.clone()?;
            *self.placed.borrow_mut() = Some(program.clone());
            Ok(())
        }

        fn resume(&self, _: &ChildHandle) -> Result<(), String> {
            self.windows.call("resume");
            self.windows.change.resume.clone()?;
            let mut go = self.go.take().unwrap().into_std().unwrap();
            go.write_all(b"\n").unwrap();
            Ok(())
        }

        fn others(&self) -> Result<HookJobOthers, String> {
            self.windows.call("others");
            (self.windows.change.others)()
        }

        fn active(&self) -> Result<u32, String> {
            Ok(u32::from(!self.ended.get() || !self.windows.change.empties))
        }

        fn terminate(&self) -> Result<(), String> {
            self.windows.call("terminate");
            self.ended.set(true);
            // It has often already gone; Windows ends an empty job without complaint too.
            self.placed.borrow().as_ref().unwrap().kill(SIGKILL);
            Ok(())
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            self.windows.call("close");
        }
    }

    fn stand_in(change: Change) -> Rc<StandIn> {
        Rc::new(StandIn {
            change,
            ..StandIn::default()
        })
    }

    #[test]
    fn a_host_without_a_job_object_does_not_have_the_route() {
        let windows = stand_in(Change {
            create: Err("create: 5".to_owned()),
            ..Change::default()
        });
        assert_eq!(
            probe_hook_job_object_in(Rc::new(Windows(windows))).err().as_deref(),
            Some("Windows made no Job Object (create: 5)")
        );
        let windows = stand_in(Change::default());
        let route = probe_hook_job_object_in(Rc::new(Windows(windows.clone())))
            .ok()
            .unwrap();
        assert_eq!(*windows.calls.borrow(), ["create", "close"]);
        assert_eq!(route.kind(), HookContainmentKind::JobObject);
        assert_eq!(route.best(), HookCompletion::Observed);
        assert_eq!(route.assurance(), Some(HookAssurance::Job));
    }

    /// An end that counts, job-scoped and not verified.
    #[test]
    fn the_program_is_placed_then_run_and_the_job_is_ended_and_closed() {
        local(async {
            let windows = stand_in(Change::default());
            let ask = r#"{"decision":"ask","reason":"r"}"#;
            let result = windows.run(node_hook(Event::ToolPre, &["print", ask]).await).await;
            assert_eq!((result.outcome, result.decision), (Outcome::Blocked, Decision::Ask));
            assert_eq!(result.exit_code, Some(0));
            // What was shown is never the pid namespace's `verified`; the policy takes it all the same.
            assert_eq!(result.completion, HookCompletion::Observed);
            assert_eq!(result.assurance, Some(HookAssurance::Job));
            assert_eq!(result.completion_reason, Some(HOOK_JOB_OBSERVED_REASON));
            assert_eq!(*require_accepted_completion(result.clone()).unwrap(), result);
            let bare = HookCommandResult {
                assurance: None,
                ..result
            };
            let refused = require_accepted_completion(bare).unwrap_err().to_string();
            assert!(refused.contains("only observed"), "{refused}");
            assert_eq!(
                *windows.calls.borrow(),
                ["create", "start", "assign", "resume", "others", "terminate", "close"]
            );
        });
    }

    #[test]
    fn anything_else_in_the_job_when_the_program_exits_is_a_failure_then_ended() {
        local(async {
            let windows = stand_in(Change {
                others: Box::new(|| Ok(HookJobOthers { running: 1, unsure: 0 })),
                ..Change::default()
            });
            let result = windows.run(node_hook(Event::ToolPre, &["empty"]).await).await;
            assert_eq!(
                (result.outcome, result.failure),
                (Outcome::Failed, Some(Failure::LeftRunning))
            );
            assert_eq!(result.completion, HookCompletion::Observed);
            assert_eq!(result.assurance, Some(HookAssurance::Job));
            assert!(windows.calls.borrow().contains(&"terminate"));
        });
    }

    #[test]
    fn a_process_windows_will_not_describe_is_asked_about_again_and_counts_if_it_stays_so() {
        local(async {
            let asked = Rc::new(Cell::new(0));
            let times = asked.clone();
            let ending = stand_in(Change {
                others: Box::new(move || {
                    times.set(times.get() + 1);
                    Ok(HookJobOthers {
                        running: 0,
                        unsure: u32::from(times.get() < 3),
                    })
                }),
                ..Change::default()
            });
            let ended = ending.run(node_hook(Event::ToolPre, &["empty"]).await).await;
            assert_eq!(
                (ended.outcome, ended.completion),
                (Outcome::Ok, HookCompletion::Observed)
            );
            assert_eq!(ended.assurance, Some(HookAssurance::Job));
            assert_eq!(asked.get(), 3);
            let stays = stand_in(Change {
                others: Box::new(|| Ok(HookJobOthers { running: 0, unsure: 1 })),
                ..Change::default()
            });
            let left = stays.run(node_hook(Event::ToolPre, &["empty"]).await).await;
            assert_eq!(
                (left.outcome, left.failure),
                (Outcome::Failed, Some(Failure::LeftRunning))
            );
        });
    }

    #[test]
    fn a_job_that_cannot_be_read_when_the_program_exits_counts_as_something_left_running() {
        local(async {
            let windows = stand_in(Change {
                others: Box::new(|| Err("QueryInformationJobObject: 5".to_owned())),
                ..Change::default()
            });
            let result = windows.run(node_hook(Event::ToolPre, &["empty"]).await).await;
            assert_eq!(
                (result.outcome, result.failure),
                (Outcome::Failed, Some(Failure::LeftRunning))
            );
        });
    }

    #[test]
    fn a_job_windows_never_shows_empty_is_unknown_and_refused() {
        local(async {
            let windows = stand_in(Change {
                empties: false,
                ..Change::default()
            });
            let result = windows.run(node_hook(Event::ToolPre, &["empty"]).await).await;
            assert_eq!((result.completion, result.assurance), (HookCompletion::Unknown, None));
            assert!(require_accepted_completion(result).is_err());
        });
    }

    #[test]
    fn a_hook_is_ended_with_its_job_at_its_timeout() {
        local(async {
            let windows = stand_in(Change::default());
            let request = HookCommandRequest {
                timeout_seconds: 1,
                ..node_hook(Event::ToolPre, &["hang"]).await
            };
            let result = windows.run(request).await;
            assert_eq!(
                (result.outcome, result.completion),
                (Outcome::Timeout, HookCompletion::Observed)
            );
            assert_eq!((result.exit_code, result.signal), (None, None));
            // Nothing is asked of a job that is being ended.
            assert_eq!(
                *windows.calls.borrow(),
                ["create", "start", "assign", "resume", "terminate", "close"]
            );
        });
    }

    #[test]
    fn nothing_of_the_hooks_runs_unless_it_is_in_its_job() {
        let refused = |call: &str| Err(format!("{call}: 5"));
        let cases = [
            (
                Change {
                    create: refused("CreateJobObject"),
                    ..Change::default()
                },
                "could not start: its Job Object could not be made",
                &["create"][..],
            ),
            (
                Change {
                    assign: refused("AssignProcessToJobObject"),
                    ..Change::default()
                },
                "could not start: it could not be put in its Job Object (AssignProcessToJobObject: 5)",
                &["create", "start", "assign", "close"],
            ),
            (
                Change {
                    resume: refused("ResumeThread"),
                    ..Change::default()
                },
                "could not start: it could not be let run in its Job Object (ResumeThread: 5)",
                &["create", "start", "assign", "resume", "terminate", "close"],
            ),
        ];
        local(async {
            let work = Bench::with(chosen(hook_job_object_containment(Rc::new(Windows(stand_in(
                Change::default(),
            ))))));
            for (change, why, calls) in cases {
                let windows = stand_in(change);
                let request = node_hook(Event::ToolPre, &["probe", &work.file("probe")]).await;
                let result = windows.run(request).await;
                assert_eq!(
                    (result.outcome, result.failure),
                    (Outcome::Failed, Some(Failure::Spawn))
                );
                assert_eq!(result.completion, HookCompletion::NotStarted);
                assert_eq!(result.message.as_deref(), Some(why));
                assert_eq!(*windows.calls.borrow(), calls);
                assert!(!work.exists("probe"));
            }
        });
    }
}

#[cfg(windows)]
mod on_windows {
    use std::path::Path;

    use orrery_hooks::hook_runner::{
        HookCommandFailure as Failure, HookCommandOutcome as Outcome, HookCommandRequest, HookCommandResult,
        HookCompletion, HookRunnerOptions, require_accepted_completion,
    };
    use orrery_model::hooks::{HookDecisionValue as Decision, HookShell};
    use orrery_model::{HookAssurance, HookEventName as Event};
    use orrery_testkit::local;
    use serde::Deserialize;

    use crate::support::{Bench, SIGKILL, fixture, node, node_hook, pinned, slots};

    /// It ends at its own pace after the program, so once is not enough to show it.
    #[test]
    fn the_console_host_is_never_taken_for_something_a_clean_hook_left_running() {
        local(async {
            let bench = Bench::new().await;
            let eight = slots(8);
            let runs = (0..80).map(|_| async {
                let request = HookCommandRequest {
                    timeout_seconds: 30,
                    ..node_hook(Event::ToolPre, &["empty"]).await
                };
                let options = HookRunnerOptions {
                    slots: eight.clone(),
                    ..bench.options()
                };
                let result = bench.run_with(request, options).await.unwrap();
                (result.outcome, result.failure)
            });
            for ran in futures_util::future::join_all(runs).await {
                assert_eq!(ran, (Outcome::Ok, None));
            }
        });
    }

    #[derive(Debug, Deserialize, PartialEq, Eq)]
    struct Said {
        error: u32,
        pid: i32,
    }

    fn running(pid: i32) -> bool {
        orrery_sys::process::kill(pid, 0).is_ok()
    }

    /// Run the fixture that tries to get a process out of its job, as a hook; what it says it started.
    async fn leave(bench: &Bench, how: &str) -> (HookCommandResult, Said) {
        let file = bench.file("said");
        let own = std::process::id().to_string();
        let mut args = vec![how, &file, node()];
        let hook = fixture("hook.mjs");
        args.push(&hook);
        if how == "parent" {
            args.push(&own);
        }
        let system = std::env::var("SystemRoot").unwrap();
        let powershell = Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let request = HookCommandRequest {
            program: pinned(&fixture("leave-job.ps1")).await,
            interpreter: Some(powershell.to_str().unwrap().to_owned()),
            shell: Some(HookShell::Powershell),
            // It compiles its Win32 calls first, which takes half a minute on a hosted runner.
            timeout_seconds: 120,
            ..node_hook(Event::StepCompleting, &args).await
        };
        let result = bench.run(request).await.unwrap();
        assert!(bench.exists("said"), "{result:?}");
        let said = bench.read("said");
        (result, said)
    }

    #[test]
    fn asking_to_break_away_does_not_leave_the_job() {
        local(async {
            let bench = Bench::new().await;
            let (result, said) = leave(&bench, "breakaway").await;
            assert_eq!(
                (result.completion, result.assurance),
                (HookCompletion::Observed, Some(HookAssurance::Job))
            );
            // Windows either refuses the start (ERROR_ACCESS_DENIED) or keeps the child in the job.
            if said.error == 0 {
                assert_eq!(
                    (result.outcome, result.failure),
                    (Outcome::Failed, Some(Failure::LeftRunning))
                );
                assert!(!running(said.pid));
            } else {
                assert_eq!(said, Said { error: 5, pid: 0 });
                assert_eq!(result.outcome, Outcome::Ok);
            }
        });
    }

    /// The documented limit (docs/hooks.md "Containment"), accepted for programs the owner trusts. A
    /// release of Windows or Orrery that closes it fails this case, so the documentation follows.
    #[test]
    fn a_program_that_names_another_process_as_the_parent_does_leave_it_unseen() {
        local(async {
            let bench = Bench::new().await;
            let (result, said) = leave(&bench, "parent").await;
            assert_eq!(said.error, 0);
            let left = running(said.pid);
            let _ = orrery_sys::process::kill(said.pid, SIGKILL);
            assert!(left);
            assert_eq!((result.outcome, result.decision), (Outcome::Ok, Decision::Continue));
            assert_eq!(
                (result.completion, result.assurance),
                (HookCompletion::Observed, Some(HookAssurance::Job))
            );
            assert!(require_accepted_completion(result).is_ok());
        });
    }
}
