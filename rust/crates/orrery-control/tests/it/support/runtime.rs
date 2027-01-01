//! The daemon's execution runtime around an orchestrator that a test drives.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, Result};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::execution_runtime::{DaemonExecutionRuntime, ExecutionRuntimeOptions};
use orrery_model::RunState;
use orrery_reads::ReadModel;
use orrery_run::live_input::{Execute, ExecutionResumeAuthority, LiveExecution, LiveHumanInput};
use orrery_run::orchestrator::OrchestratorControl;

use super::people::People;
use super::seam::Seam;

/// `daemonExecutionRuntime` for the instance `boot` of `workspace`.
pub fn runtime(orchestrator: Rc<dyn OrchestratorControl>, people: &People) -> Rc<DaemonExecutionRuntime> {
    runtime_in("workspace", "boot", orchestrator, people)
}

pub fn runtime_in(
    workspace: &str,
    instance: &str,
    orchestrator: Rc<dyn OrchestratorControl>,
    people: &People,
) -> Rc<DaemonExecutionRuntime> {
    runtime_checking(60_000.0, workspace, instance, orchestrator, people)
}

/// One that looks every `revalidate_ms` whether its runs may still execute.
pub fn runtime_checking(
    revalidate_ms: f64,
    workspace: &str,
    instance: &str,
    orchestrator: Rc<dyn OrchestratorControl>,
    people: &People,
) -> Rc<DaemonExecutionRuntime> {
    let options = ExecutionRuntimeOptions {
        instance_id: instance.to_owned(),
        workspace_id: Some(workspace.to_owned()),
        orchestrator,
        credentials: people.credentials.clone(),
        ownership: (*people.ownership).clone(),
        revalidate_ms: Some(revalidate_ms),
    };
    Rc::new(DaemonExecutionRuntime::new(options).unwrap())
}

/// `new ControlModel({ orchestrator, reads: new ReadModel({ orchestrator }) })`.
pub fn control(orchestrator: Rc<dyn OrchestratorControl>) -> ControlModel {
    ControlModel::new(control_options(orchestrator))
}

pub fn control_options(orchestrator: Rc<dyn OrchestratorControl>) -> ControlModelOptions {
    ControlModelOptions {
        reads: Rc::new(ReadModel::new(orchestrator.clone(), None)),
        orchestrator,
        generations: None,
        permissions_file: None,
        config: None,
        clock: None,
    }
}

/// `{ ...runtime, prepareExecution, releaseExecution }`: the runtime, with a look at its attachments.
pub struct Attachments {
    pub runtime: Rc<DaemonExecutionRuntime>,
    pub prepare: Seam<String, ()>,
    pub released: RefCell<Vec<String>>,
}

impl Attachments {
    pub fn of(runtime: &Rc<DaemonExecutionRuntime>) -> Rc<Self> {
        Rc::new(Attachments {
            runtime: runtime.clone(),
            prepare: Seam::default(),
            released: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl LiveExecution for Attachments {
    fn port(&self) -> &Rc<LiveHumanInput> {
        self.runtime.port()
    }
    fn execution_signal(&self, run_id: &str) -> AbortSignal {
        self.runtime.execution_signal(run_id)
    }
    async fn prepare_execution(&self, run_id: &str) -> Result<()> {
        let (runtime, id) = (self.runtime.clone(), run_id.to_owned());
        let prepare = async move { runtime.prepare_execution(&id).await };
        self.prepare.call(run_id.to_owned(), prepare).await
    }
    fn release_execution(&self, run_id: &str) {
        self.released.borrow_mut().push(run_id.to_owned());
        self.runtime.release_execution(run_id);
    }
    async fn with_resume_authority(
        &self,
        run_id: &str,
        authority: Option<Rc<dyn ExecutionResumeAuthority>>,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        self.runtime.with_resume_authority(run_id, authority, operation).await
    }
}
