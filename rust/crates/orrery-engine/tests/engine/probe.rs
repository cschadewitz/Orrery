//! An orchestrator whose `custom:probe` steps do what a test gives them.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, LocalBoxFuture, Logger, Result, json};
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::from_value;
use orrery_model::{HumanInputRequest, OrreryEventInput, WorkflowDefinition, Workspace};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{AnswerInput, OrchestratorControl as _};
use orrery_run::step::StepContext;
use orrery_run::workspace::{ProvisionInput, WorkspaceProvider};
use orrery_store::{Stores, file_stores};
use orrery_testkit::TempWorkspace;

use crate::agents::failing_loudly;
use crate::support::{Custom, Engine, completed, executors};

/// What a `custom:probe` step does.
pub type Probe = Box<dyn Fn(Rc<dyn StepContext>) -> LocalBoxFuture<'static, Result<()>>>;

pub fn probe<F>(run: impl Fn(Rc<dyn StepContext>) -> F + 'static) -> Probe
where
    F: Future<Output = Result<()>> + 'static,
{
    Box::new(move |ctx| Box::pin(run(ctx)))
}

/// `async () => {}`.
pub fn idle() -> Probe {
    probe(async |_| Ok(()))
}

/// Gives every run the same workspace.
struct Fake;

#[async_trait(?Send)]
impl WorkspaceProvider for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }

    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        Ok(Workspace::new("local".to_owned(), "/tmp".to_owned()))
    }
}

/// An orchestrator as another process would open one over the same stores, on the real clock.
pub fn make(
    stores: Stores,
    workflows: impl IntoIterator<Item = WorkflowDefinition>,
    probe: Probe,
    logger: Option<Rc<dyn Logger>>,
) -> Engine {
    let custom = Custom::new("custom:probe", move |ctx| {
        let probed = probe(ctx);
        async move {
            probed.await?;
            Ok(completed())
        }
    });
    Engine::with(workflows, |options| {
        options.stores = stores;
        options.clock = None;
        options.executors = Some(failing_loudly(executors([custom]), "custom:probe"));
        options.workspace_provider = Some(Rc::new(Fake));
        options.human_input = Some(Rc::new(PausingHumanInput));
        options.logger = logger;
    })
}

/// `fileStores(dir)`.
pub fn stores_in(dir: &TempWorkspace) -> Stores {
    file_stores(dir.path().to_str().unwrap(), None, None).unwrap()
}

/// The one file of `private-execution` that keeps what this run took over from a child.
pub fn overlay_of(dir: &TempWorkspace, run_id: &str) -> std::path::PathBuf {
    let private = dir.list("private-execution");
    let prefix = format!("{run_id}.sensitivity.");
    let name = private.iter().find(|name| name.starts_with(&prefix));
    dir.join("private-execution").join(name.expect("an overlay"))
}

/// `answer(requestId, answer, runId)`.
pub async fn answer(
    orchestrator: &Orchestrator,
    request_id: &str,
    answer: &str,
    run_id: &str,
) -> Result<HumanInputRequest> {
    let input = AnswerInput {
        request_id: request_id.to_owned(),
        answer: answer.to_owned(),
        run_id: Some(run_id.to_owned()),
        ..AnswerInput::default()
    };
    orchestrator.answer(input).await
}

/// An event as someone hands it to a store.
pub fn event(r#type: &str, run_id: &str, payload: Json) -> OrreryEventInput {
    from_value(json!({ "type": r#type, "runId": run_id, "payload": payload })).unwrap()
}

/// `rejects.toMatchObject({ code: "RUN_STATE" })`.
#[track_caller]
pub fn assert_run_state<T>(result: Result<T>) {
    let refused = result.err().expect("a refusal");
    assert_eq!(*refused.code(), ErrorCode::RunState, "{refused}");
}
