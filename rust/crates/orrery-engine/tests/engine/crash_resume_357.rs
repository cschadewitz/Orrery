//! #357 acceptance: a real interpreter process that stops (a restart, or a SIGKILL in the middle of
//! a step) leaves a run that Resume continues from where it was, in a new process, without running a
//! completed step again. The recovery preview says beforehand exactly which step runs again, and a
//! step that may have acted is only run again after an operator's review. From
//! packages/engine/test/crash-resume-357.test.ts.
//!
//! The interpreter process is this test program itself, started on `interpreter` below.

use std::fs;
use std::io::Write as _;
use std::process::{Command, ExitStatus, Stdio};
use std::rc::Rc;

use orrery_admission::recovery_preview::{RecoveryPreviewOptions, preview_recovery};
use orrery_base::{ErrorCode, json};
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::{
    EffectReviewDecision, OrreryEventPayload, RecoveryBlocker, RecoveryEffect, RecoveryOption, RecoveryReadiness,
    RunState, RunStatus, StepStatus,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{
    AnswerInput, Orchestrator as _, OrchestratorControl as _, ReviewOptions, run_lease_resource,
};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{Stores, file_stores};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::recovery::{resume_option, watched};
use crate::support::{Custom, Engine, completed, executors, workflow};

/// A workflow with two side-effecting steps before a gate.
const WORKFLOW: &str = "
id: crash-resume
name: Crash and resume
version: '1'
start: s
nodes:
  s: {type: start}
  provision: {type: 'custom:effect'}
  deploy: {type: 'custom:effect'}
  approve: {type: gate, question: Ship?, options: [ship]}
  done: {type: end}
edges:
  - {from: s, to: provision}
  - {from: provision, to: deploy}
  - {from: deploy, to: approve}
  - {from: approve, to: done}
";

/// The run a process of its own drives: `[dir, runId, mode]`, a line each.
const ROLE: &str = "ORRERY_TEST_INTERPRETER";

/// The exit code of an interpreter that killed itself on Windows.
const KILLED: i32 = 87;

fn open_stores(dir: &str) -> Stores {
    file_stores(dir, None, None).unwrap()
}

/// Each effect appends its node id to a file that no store reads, so the test counts real executions
/// across processes.
fn effects_file(dir: &str) -> String {
    format!("{dir}/effects.log")
}

/// The runtime both processes build over one store directory.
fn crash_runtime(stores: &Stores, dir: &str, on_effect: impl Fn(&str) + 'static) -> Engine {
    let effects = effects_file(dir);
    let effect = Custom::new("custom:effect", move |ctx| {
        let mut file = fs::OpenOptions::new().append(true).create(true).open(&effects).unwrap();
        writeln!(file, "{}", ctx.node_id()).unwrap();
        on_effect(ctx.node_id());
        async { Ok(completed()) }
    });
    Engine::with([workflow(WORKFLOW)], |options| {
        options.clock = None;
        options.stores = stores.clone();
        options.executors = Some(executors([effect]));
        options.human_input = Some(Rc::new(PausingHumanInput));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
    })
}

/// SIGKILL runs no destructor and releases no lease, so the store holds exactly what a crash there
/// leaves behind.
fn die() -> ! {
    #[cfg(unix)]
    {
        let own = std::process::id().try_into().unwrap();
        let killed = orrery_base::Signal::KILL.number().unwrap();
        orrery_sys::process::kill(own, killed).unwrap();
        unreachable!("a killed process goes no further");
    }
    // Windows has no signals to send oneself: exit there, which runs no destructor either.
    #[cfg(not(unix))]
    std::process::exit(KILLED);
}

/// The interpreter process, whose mode is one of:
/// - `park`: drive the run until it parks at its gate, then exit normally (a daemon restart);
/// - `kill-in-deploy`: SIGKILL itself inside `deploy`'s side effect, after it acted;
/// - `kill-before-deploy`: SIGKILL itself just after `deploy` was scheduled, before it started.
///
/// It does nothing in the test run itself.
#[test]
fn interpreter() {
    let Ok(role) = std::env::var(ROLE) else { return };
    let role: Vec<_> = role.lines().map(str::to_owned).collect();
    let [dir, run_id, mode] = role.try_into().unwrap();
    local(async {
        let mut stores = open_stores(&dir);
        if mode == "kill-before-deploy" {
            stores = watched(&stores, |event| match &event.payload {
                OrreryEventPayload::StepScheduled(step) if step.node_id == "deploy" => die(),
                _ => {}
            });
        }
        let engine = crash_runtime(&stores, &dir, move |node_id| {
            if mode == "kill-in-deploy" && node_id == "deploy" {
                die();
            }
        });
        let state = engine.orchestrator.run(&run_id).await.unwrap();
        // The test harness writes to standard output itself.
        eprint!("{}", state.run.status.as_str());
    });
}

struct Fixture {
    dir: TempWorkspace,
    run_id: String,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempWorkspace::new();
        let path = dir.path().to_str().unwrap();
        let engine = crash_runtime(&open_stores(path), path, |_| {});
        let run_id = engine.open("crash-resume").await;
        Fixture { dir, run_id }
    }

    fn path(&self) -> &str {
        self.dir.path().to_str().unwrap()
    }

    /// Run the interpreter process to its end: how it exited and what it printed.
    fn interpret(&self, mode: &str) -> (ExitStatus, String) {
        let name = format!("{}::interpreter", module_path!().split_once("::").unwrap().1);
        let ended = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(ROLE, format!("{}\n{}\n{mode}", self.path(), self.run_id))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let output = String::from_utf8(ended.stderr).unwrap();
        let code = ended.status.code();
        assert!(matches!(code, None | Some(0 | KILLED)), "{}: {output}", ended.status);
        (ended.status, output)
    }

    fn interpret_killed(&self, mode: &str) {
        let (status, _) = self.interpret(mode);
        #[cfg(unix)]
        let killed = std::os::unix::process::ExitStatusExt::signal(&status) == orrery_base::Signal::KILL.number();
        #[cfg(not(unix))]
        let killed = status.code() == Some(KILLED);
        assert!(killed, "{status}");
    }

    /// What the effects file says ran, in order.
    fn executions(&self) -> Vec<String> {
        let ran = fs::read_to_string(effects_file(self.path())).unwrap_or_default();
        ran.lines().map(str::to_owned).collect()
    }

    /// A fresh interpreter over the same store, as a restarted daemon would build.
    fn reopen(&self) -> Reopened<'_> {
        let stores = open_stores(self.path());
        Reopened {
            orchestrator: crash_runtime(&stores, self.path(), |_| {}).orchestrator,
            stores,
            run_id: &self.run_id,
        }
    }
}

struct Reopened<'a> {
    orchestrator: Rc<Orchestrator>,
    stores: Stores,
    run_id: &'a str,
}

impl Reopened<'_> {
    /// What the recovery preview says of resuming.
    async fn preview(&self) -> RecoveryOption {
        let options = RecoveryPreviewOptions::default();
        resume_option(preview_recovery(&self.stores, self.run_id, options).await.unwrap())
    }

    async fn resume(&self) -> RunState {
        self.orchestrator.resume(self.run_id).await.unwrap()
    }

    async fn ship_and_finish(&self) -> RunState {
        let requests = self.orchestrator.pending_inputs(Some(self.run_id), None).await.unwrap();
        let answer = AnswerInput {
            request_id: requests[0].id.clone(),
            answer: "ship".to_owned(),
            run_id: Some(self.run_id.to_owned()),
            ..AnswerInput::default()
        };
        self.orchestrator.answer(answer).await.unwrap();
        self.resume().await
    }
}

#[track_caller]
fn assert_available(option: &RecoveryOption) {
    assert_eq!(
        (option.readiness, &*option.blockers),
        (RecoveryReadiness::Available, &[][..])
    );
}

fn nodes(option: &RecoveryOption) -> Vec<&str> {
    option.runs_again.iter().map(|step| &*step.node_id).collect()
}

#[test]
fn a_run_parked_by_a_process_that_has_since_exited_resumes_in_a_new_process_without_repeating_any_step() {
    local(async {
        let f = Fixture::new().await;
        let (status, output) = f.interpret("park");
        assert_eq!((status.code(), &*output), (Some(0), "paused"));
        assert_eq!(f.executions(), ["provision", "deploy"]);

        let reopened = f.reopen();
        let resume = reopened.preview().await;
        assert_available(&resume);
        assert_eq!(nodes(&resume), ["approve"]);
        let done = reopened.ship_and_finish().await;
        assert_eq!(done.run.status, RunStatus::Completed);
        assert_eq!(f.executions(), ["provision", "deploy"]);
    });
}

#[test]
fn a_run_killed_between_steps_resumes_at_the_step_it_had_not_started_and_reruns_nothing_completed() {
    local(async {
        let f = Fixture::new().await;
        f.interpret_killed("kill-before-deploy");
        assert_eq!(f.executions(), ["provision"]);

        let reopened = f.reopen();
        // The dead process's lease is still on file; the next interpreter on this host takes it over.
        let lease = reopened.stores.leases.get(&run_lease_resource(&f.run_id)).await;
        assert!(lease.unwrap().is_some());
        let resume = reopened.preview().await;
        assert_available(&resume);
        let again: Vec<_> = resume
            .runs_again
            .iter()
            .map(|step| (&*step.node_id, step.effect))
            .collect();
        assert_eq!(again, [("deploy", RecoveryEffect::NotStarted)]);

        assert_eq!(reopened.resume().await.run.status, RunStatus::Paused);
        assert_eq!(f.executions(), ["provision", "deploy"]);
        assert_eq!(reopened.ship_and_finish().await.run.status, RunStatus::Completed);
        assert_eq!(f.executions(), ["provision", "deploy"]);
    });
}

#[test]
fn a_run_killed_inside_a_side_effect_is_held_for_review_then_resumes_running_only_that_step_once_more() {
    local(async {
        let f = Fixture::new().await;
        f.interpret_killed("kill-in-deploy");
        assert_eq!(f.executions(), ["provision", "deploy"]);

        let reopened = f.reopen();
        let (orchestrator, events) = (&reopened.orchestrator, &reopened.stores.events);
        let before = events.read(&f.run_id).await.unwrap();
        let held = reopened.preview().await;
        assert_eq!(held.readiness, RecoveryReadiness::Blocked);
        assert_eq!(held.blockers, [RecoveryBlocker::EffectUnreviewed]);
        assert_eq!(nodes(&held), ["deploy"]);
        // Resume refuses without writing anything or running anything.
        let refused = orchestrator.resume(&f.run_id).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::EffectReviewRequired);
        assert_eq!(events.read(&f.run_id).await.unwrap(), before);
        assert_eq!(f.executions(), ["provision", "deploy"]);

        let attempts = |state: &RunState| -> Vec<String> {
            let steps = state.step_order.iter();
            steps
                .filter(|id| state.steps[*id].node_id == "deploy")
                .cloned()
                .collect()
        };
        let deploy = attempts(&orchestrator.get_state(&f.run_id).await.unwrap()).remove(0);
        let options = ReviewOptions {
            note: Some("the deploy never reached the target".to_owned()),
            ..ReviewOptions::default()
        };
        let decision = EffectReviewDecision::RunAgain;
        let reviewed = orchestrator.review_effect(&f.run_id, &deploy, decision, options);
        reviewed.await.unwrap();
        assert_eq!(reopened.resume().await.run.status, RunStatus::Paused);
        assert_eq!(f.executions(), ["provision", "deploy", "deploy"]);
        assert_eq!(reopened.ship_and_finish().await.run.status, RunStatus::Completed);
        // Provision ran once in all; history keeps the interrupted attempt beside the one that finished.
        assert_eq!(f.executions(), ["provision", "deploy", "deploy"]);
        let last = orchestrator.get_state(&f.run_id).await.unwrap();
        let statuses: Vec<_> = attempts(&last).iter().map(|id| last.steps[id].status).collect();
        assert_eq!(statuses, [StepStatus::Cancelled, StepStatus::Completed]);
        assert_includes(&last.steps[&deploy].effect_review, json!({ "decision": "run-again" }));
    });
}
