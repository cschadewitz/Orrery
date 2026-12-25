//! An orchestrator for the suites that need runs to have happened, and what those of checkpoint
//! attempts ask of one: a custom node that fails as often as a test wants, and a creation that stops
//! where a test wants, as in a process that went away.

use std::cell::Cell;
use std::ops::Deref;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::checkpoint_attempts::checkpoint_attempts;
use orrery_base::{Json, JsonObject, OrreryError, Result, json, system_clock};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{WorkflowRegistry, parse_workflow};
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::from_value;
use orrery_model::*;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::AgentRegistry;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_run::step::{NodeExecutor, StepContext, StepEffect, StepOutcome};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::Stores;

use super::admission::{Call, NoAgents, Tap, hook, stores_in_memory};

/// Where the next run that is created stops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    /// Before anything of the run is written.
    Start,
    /// After its private inputs and before `run.created`.
    Append,
    /// After `run.created` and before anyone was told its id.
    Answer,
}

/// `custom:flaky`: fails until it has failed as often as it should, stating that it did nothing outside
/// Orrery.
struct Flaky(Cell<usize>);

#[async_trait(?Send)]
impl NodeExecutor for Flaky {
    fn node_type(&self) -> &str {
        "custom:flaky"
    }

    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let left = self.0.get();
        self.0.set(left.saturating_sub(1));
        if left == 0 {
            return Ok(StepOutcome::completed_data(JsonObject::new()));
        }
        Ok(StepOutcome::failed("FLAKY", "not yet").with_effect(StepEffect::None))
    }
}

pub struct Runs {
    pub orchestrator: Rc<Orchestrator>,
    tap: Rc<Tap>,
}

impl Deref for Runs {
    type Target = Orchestrator;

    fn deref(&self) -> &Orchestrator {
        &self.orchestrator
    }
}

pub fn object(value: Json) -> JsonObject {
    value.as_object().expect("an object").clone()
}

/// A run's steps, in the order they were scheduled.
pub fn steps(state: &RunState) -> Vec<&StepRun> {
    state.step_order.iter().map(|id| &state.steps[id]).collect()
}

pub fn step<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    let found = steps(state).into_iter().find(|step| step.node_id == node_id);
    found.expect("a step of this node")
}

/// Each step's node, and whether it was reused.
pub fn reuse(state: &RunState) -> Vec<(&str, bool)> {
    let steps = steps(state).into_iter();
    steps
        .map(|step| (step.node_id.as_str(), step.reused_from.is_some()))
        .collect()
}

impl Runs {
    /// Over stores in memory, with a `custom:flaky` that fails `failures` times.
    pub fn new(workflows: impl IntoIterator<Item = &'static str>, failures: usize) -> Self {
        let tap = Rc::default();
        let stores = stores_in_memory(&tap);
        Runs {
            tap,
            ..Self::over(stores, workflows, Rc::new(Flaky(Cell::new(failures))))
        }
    }

    pub fn over(
        stores: Stores,
        workflows: impl IntoIterator<Item = &'static str>,
        custom: Rc<dyn NodeExecutor>,
    ) -> Self {
        let mut registry = WorkflowRegistry::default();
        for text in workflows {
            registry.register(parse_workflow(text, "<inline>").expect("a workflow"));
        }
        let executors = builtin_executors();
        executors.register(custom);
        let cwd = std::env::temp_dir();
        let cwd = cwd.to_str().expect("a path in UTF-8");
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            executors: Some(Rc::new(executors)),
            human_input: Some(Rc::new(PausingHumanInput)),
            workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new(cwd))),
            ..OrchestratorOptions::new(
                stores,
                Rc::new(AgentRegistry::new(system_clock())),
                Rc::new(registry),
                Rc::new(TemplateRegistry::default()),
                Rc::new(NoAgents),
            )
        });
        Runs {
            orchestrator,
            tap: Rc::default(),
        }
    }

    pub async fn start_and_run(&self, options: StartRunOptions) -> RunState {
        let run_id = self.start_run(options, None).await.expect("a run");
        self.run(&run_id).await.expect("its state")
    }

    pub async fn events(&self, run_id: &str) -> Vec<OrreryEvent> {
        self.stores().events.read(run_id).await.expect("a log")
    }

    pub async fn attempts(&self, source_run_id: &str) -> Vec<String> {
        let attempts = checkpoint_attempts(&*self.stores().execution, source_run_id).await;
        let attempts = attempts.expect("the attempts").into_iter();
        attempts.map(|attempt| attempt.run_id).collect()
    }

    pub async fn append(&self, run_id: &str, kind: &str, payload: Json) {
        let event = from_value(json!({ "type": kind, "runId": run_id, "payload": payload }));
        let written = self.stores().events.append(event.expect("an event")).await;
        written.expect("an appended event");
    }

    /// The next run that is created stops at `at`, once.
    pub fn interrupt(&self, at: Interrupt) {
        let call = match at {
            Interrupt::Start => Call::PutDefinition,
            Interrupt::Append | Interrupt::Answer => Call::Append(OrreryEventType::RunCreated),
        };
        let done = Cell::new(false);
        let stop = hook(move |made| {
            if *made != call || done.replace(true) {
                return Ok(());
            }
            Err(OrreryError::plain("interrupted"))
        });
        match at {
            Interrupt::Answer => self.tap.after(stop),
            Interrupt::Start | Interrupt::Append => self.tap.before(stop),
        }
    }
}
