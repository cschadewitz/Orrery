//! Going on with a paused root under an admitted continuation. From
//! packages/engine/test/continuation-admission-attachment.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::configuration_generation::{ConfigurationGenerations, GenerationAssets, GenerationOptions};
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, OrreryError, Promise, Resolver, Result, Subscription, json,
};
use orrery_core::config::parse_orrery_config;
use orrery_js::json::from_value;
use orrery_model::{
    HumanRequested, MutationActor, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, RunStatus,
    WorkflowDefinition,
};
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::{LiveExecution, LiveHumanInput};
use orrery_run::orchestrator::{
    BeforeExecute, ContinuationAttachment, ContinuationRuns as _, Orchestrator as OrchestratorSurface,
    OrchestratorControl as _, StartRunOptions, run_lease_resource,
};
use orrery_run::run_context::RunContext;
use orrery_store::{EventFilter, EventListener, EventRange, EventStore, Lease, Stores, memory_stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Custom, Engine, completed, executors, starting, workflow};

fn definition(version: &str) -> WorkflowDefinition {
    workflow(&format!(
        "
id: continuation
name: Continuation
version: '{version}'
start: start
nodes:
  start: {{type: start}}
  gate: {{type: gate, question: Go?, options: [go]}}
  work: {{type: 'custom:work'}}
  end: {{type: end}}
edges:
  - {{from: start, to: gate}}
  - {{from: gate, to: work}}
  - {{from: work, to: end}}
"
    ))
}

/// Something that happens once.
#[derive(Clone)]
struct Latch {
    wait: Promise<()>,
    release: Resolver<()>,
}

impl Latch {
    fn new() -> Self {
        let (wait, release) = Promise::with_resolver();
        Latch { wait, release }
    }

    async fn wait(&self) {
        self.wait.clone().await;
    }

    fn release(&self) {
        self.release.resolve(());
    }
}

struct App {
    engine: Engine,
    stores: Stores,
    generations: Rc<ConfigurationGenerations>,
    /// The step after the gate was reached.
    entered: Latch,
    /// Lets that step end.
    finish: Latch,
    /// The workflow version that each execution of that step saw.
    seen: Rc<RefCell<Vec<String>>>,
}

impl App {
    async fn new() -> Self {
        Self::over(memory_stores(None), "1").await
    }

    async fn over(stores: Stores, version: &str) -> Self {
        let (entered, finish) = (Latch::new(), Latch::new());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let work = Custom::new("custom:work", {
            let (entered, finish, seen) = (entered.clone(), finish.clone(), seen.clone());
            move |ctx| {
                seen.borrow_mut().push(ctx.run().definition.version.clone());
                entered.release();
                let finish = finish.clone();
                async move {
                    finish.wait().await;
                    Ok(completed())
                }
            }
        });
        let executors = executors([work]);
        let engine = Engine::with([definition(version)], |options| {
            options.clock = stores.leases.clock();
            options.stores = stores.clone();
            options.executors = Some(executors.clone());
            options.human_input = Some(Rc::new(PausingHumanInput));
        });
        let orchestrator: Rc<dyn OrchestratorSurface> = engine.orchestrator.clone();
        let assets = GenerationAssets {
            workflows: vec![definition(version)],
            ..GenerationAssets::default()
        };
        let options = GenerationOptions {
            store: Rc::new(stores.execution.clone()),
            workflows: stores.workflows.clone(),
            load_assets: Rc::new(move |_| {
                let assets = assets.clone();
                Box::pin(async move { Ok(assets) })
            }),
            admission: Rc::new(Rc::downgrade(&orchestrator)),
            validate_custom_node: Some(Rc::new(move |node| executors.validate_node(node))),
            node_types: None,
            restore_plugin_executors: None,
        };
        let config = parse_orrery_config(&json!({ "agents": [] })).unwrap();
        let generations = ConfigurationGenerations::boot(options, &config, version, None);
        let generations = Rc::new(generations.await.unwrap());
        engine.orchestrator.generations.set(Some(generations.clone()));
        App {
            engine,
            stores,
            generations,
            entered,
            finish,
            seen,
        }
    }

    /// A run under this configuration, waiting at the gate.
    async fn park(&self, parent_run_id: Option<&str>) -> String {
        let selection = LaunchSelection::workflow("continuation");
        let launch = self.generations.capture_launch(selection).await.unwrap();
        let options = StartRunOptions {
            actor: Some(MutationActor {
                credential_id: Some("credential".to_owned()),
                ..owner()
            }),
            parent_run_id: parent_run_id.map(str::to_owned),
            ..StartRunOptions::default()
        };
        let run_id = launch.start_run(options).await.unwrap();
        let parked = self.engine.orchestrator.run(&run_id).await.unwrap();
        assert_eq!(parked.run.status, RunStatus::Paused);
        run_id
    }

    async fn attach(&self, run_id: &str, before_execute: BeforeExecute) -> Result<ContinuationAttachment> {
        self.engine
            .orchestrator
            .attach_continuation(run_id, before_execute)
            .await
    }

    /// `attach`, called and not waited for.
    fn attaching(&self, run_id: &str, before_execute: BeforeExecute) -> Promise<Result<ContinuationAttachment>> {
        let (orchestrator, run_id) = (self.engine.orchestrator.clone(), run_id.to_owned());
        Promise::start(async move { orchestrator.attach_continuation(&run_id, before_execute).await })
    }

    async fn refusal(&self, run_id: &str, before_execute: BeforeExecute) -> ErrorCode {
        self.attach(run_id, before_execute).await.unwrap_err().code().clone()
    }

    async fn status(&self, run_id: &str) -> RunStatus {
        self.engine.orchestrator.get_state(run_id).await.unwrap().run.status
    }

    async fn resumed(&self, run_id: &str) -> bool {
        self.engine.types(run_id).await.contains(&"run.resumed")
    }

    async fn lease(&self, run_id: &str) -> Option<Lease> {
        self.stores.leases.get(&run_lease_resource(run_id)).await.unwrap()
    }
}

fn owner() -> MutationActor {
    MutationActor::new("owner".to_owned())
}

fn accepted(continuation_id: &str, dispatch: &str, request: Option<(&str, &str)>) -> OrreryEventPayload {
    let mut recorded = json!({
        "continuationId": continuation_id,
        "state": "accepted",
        "entry": { "dispatch": dispatch },
    });
    if let Some((request_id, step_run_id)) = request {
        recorded["decision"] =
            json!({ "requestId": request_id, "stepRunId": step_run_id, "answer": "go", "actor": owner() });
    }
    OrreryEventPayload::ContinuationRecorded(from_value(recorded).unwrap())
}

/// Record the attached continuation, with the decision if the gate has none yet.
async fn mark(rc: &RunContext) -> Result<()> {
    let input = rc.state.borrow().human_inputs.values().last().cloned().unwrap();
    let undecided = input.answer.is_none();
    let request = undecided.then_some((input.id.as_str(), input.step_run_id.as_str()));
    rc.emit_owned(accepted("continuation-test", "attached", request))
        .await?;
    Ok(())
}

/// A continuation's own work, done before the run goes on.
fn before<F>(work: impl Fn(Rc<RunContext>) -> F + 'static) -> BeforeExecute
where
    F: Future<Output = Result<()>> + 'static,
{
    Rc::new(move |rc| Box::pin(work(rc)))
}

fn marker() -> BeforeExecute {
    before(async |rc| mark(&rc).await)
}

/// `marker`, and how often it was asked.
fn counted() -> (BeforeExecute, Rc<Cell<usize>>) {
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let marker = before(move |rc| {
        count.set(count.get() + 1);
        async move { mark(&rc).await }
    });
    (marker, asked)
}

/// Whether a run may execute now, for a test to say.
struct Authority {
    port: Rc<LiveHumanInput>,
    asked: Latch,
    answer: Promise<Result<()>>,
    released: RefCell<Vec<String>>,
}

impl Authority {
    fn new(answer: Promise<Result<()>>) -> Rc<Self> {
        Rc::new(Authority {
            port: Rc::new(LiveHumanInput::new("test").unwrap()),
            asked: Latch::new(),
            answer,
            released: RefCell::default(),
        })
    }
}

#[async_trait(?Send)]
impl LiveExecution for Authority {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }

    fn execution_signal(&self, _run_id: &str) -> AbortSignal {
        AbortController::new().signal()
    }

    async fn prepare_execution(&self, _run_id: &str) -> Result<()> {
        self.asked.release();
        self.answer.clone().await
    }

    fn release_execution(&self, run_id: &str) {
        self.released.borrow_mut().push(run_id.to_owned());
    }
}

/// An event store that takes no event while it is `full`.
struct FillingEvents {
    inner: Rc<dyn EventStore>,
    full: Rc<Cell<bool>>,
}

const FULL: &str = "execution persistence failed";

#[async_trait(?Send)]
impl EventStore for FillingEvents {
    fn protects(&self) -> bool {
        self.inner.protects()
    }

    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if self.full.get() {
            return Err(OrreryError::plain(FULL));
        }
        self.inner.append(input).await
    }

    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }

    async fn read_types(&self, run_id: &str, types: &[OrreryEventType]) -> Result<Vec<OrreryEvent>> {
        self.inner.read_types(run_id, types).await
    }

    async fn read_range(&self, run_id: &str, range: EventRange) -> Result<Vec<OrreryEvent>> {
        self.inner.read_range(run_id, range).await
    }

    async fn last_seq(&self, run_id: &str) -> Result<Option<i64>> {
        self.inner.last_seq(run_id).await
    }

    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }

    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

#[test]
fn acknowledges_durable_attachment_before_blocked_execution_finishes_and_retains_the_run_lease() {
    local(async {
        let app = App::new().await;
        let run_id = app.park(None).await;
        let ack = app.attach(&run_id, marker()).await.unwrap();
        assert_eq!(ack.run_id, run_id);
        app.entered.wait().await;
        assert!(!ack.completion.is_settled());
        // An ordinary `run` joins this attachment.
        let orchestrator = app.engine.orchestrator.clone();
        let id = run_id.clone();
        let joined = Promise::start(async move { orchestrator.run(&id).await });
        assert!(app.lease(&run_id).await.is_some());
        let types = app.engine.types(&run_id).await;
        let at = |wanted: &str| types.iter().position(|event| *event == wanted).unwrap();
        assert!(at("continuation.recorded") < at("run.resumed"));
        app.finish.release();
        let ended = ack.completion.await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Completed);
        assert_eq!(joined.await.unwrap(), ended);
        assert_eq!(*app.seen.borrow(), ["1"]);
        assert!(app.lease(&run_id).await.is_none());
    });
}

#[test]
fn does_not_resume_or_execute_before_current_authority_and_durable_marker_both_finish() {
    local(async {
        let app = App::new().await;
        let run_id = app.park(None).await;
        let (answer, authorized) = Promise::with_resolver();
        let authority = Authority::new(answer);
        app.engine.orchestrator.live_input.set(Some(authority.clone()));
        let (marking, marked) = (Latch::new(), Latch::new());
        let attaching = app.attaching(
            &run_id,
            before({
                let (marking, marked) = (marking.clone(), marked.clone());
                move |rc| {
                    let (marking, marked) = (marking.clone(), marked.clone());
                    async move {
                        marking.release();
                        marked.wait().await;
                        mark(&rc).await
                    }
                }
            }),
        );
        authority.asked.wait().await;
        assert!(!app.resumed(&run_id).await);
        assert!(app.seen.borrow().is_empty());
        authorized.resolve(Ok(()));
        marking.wait().await;
        assert!(!app.resumed(&run_id).await);
        assert!(app.seen.borrow().is_empty());
        marked.release();
        let ack = attaching.await.unwrap();
        app.entered.wait().await;
        assert!(authority.released.borrow().is_empty());
        app.finish.release();
        ack.completion.await.unwrap();
        assert_eq!(*authority.released.borrow(), [run_id]);
    });
}

#[test]
fn concurrent_same_instance_and_separate_instance_callers_have_one_attachment_winner() {
    local(async {
        let app = App::new().await;
        let other = App::over(app.stores.clone(), "1").await;
        let run_id = app.park(None).await;
        let (entered, unblock) = (Latch::new(), Latch::new());
        let asked = Rc::new(Cell::new(0));
        let before_execute = before({
            let (entered, unblock, asked) = (entered.clone(), unblock.clone(), asked.clone());
            move |rc| {
                asked.set(asked.get() + 1);
                let (entered, unblock) = (entered.clone(), unblock.clone());
                async move {
                    entered.release();
                    unblock.wait().await;
                    mark(&rc).await
                }
            }
        });
        let first = app.attaching(&run_id, before_execute.clone());
        assert_eq!(app.refusal(&run_id, before_execute.clone()).await, ErrorCode::RunLeased);
        entered.wait().await;
        // A lease acquisition waits for the current mutation mutex, then sees its owner.
        let contender = other.attaching(&run_id, before_execute);
        unblock.release();
        let ack = first.await.unwrap();
        assert!(contender.await.unwrap_err().is(ErrorCode::RunLeased));
        assert_eq!(asked.get(), 1);
        app.finish.release();
        ack.completion.await.unwrap();
    });
}

/// `phase`, authority or marker, fails.
async fn failure_cleans_up_and_permits_a_fresh_attachment_without_execution_effects(phase: &'static str) {
    let app = App::new().await;
    let run_id = app.park(None).await;
    let authorized = match phase {
        "authority" => Err(OrreryError::plain(phase)),
        _ => Ok(()),
    };
    let authority = Authority::new(Promise::resolved(authorized));
    app.engine.orchestrator.live_input.set(Some(authority.clone()));
    let asked = Rc::new(Cell::new(0));
    let count = asked.clone();
    let failing = before(move |_| {
        count.set(count.get() + 1);
        async move { Err(OrreryError::plain(phase)) }
    });
    assert_eq!(app.attach(&run_id, failing).await.unwrap_err().message(), phase);
    assert!(app.lease(&run_id).await.is_none());
    assert_eq!(*authority.released.borrow(), std::slice::from_ref(&run_id));
    assert!(!app.resumed(&run_id).await);
    assert!(app.seen.borrow().is_empty());
    assert_eq!(asked.get(), usize::from(phase == "marker"));
    app.engine.orchestrator.live_input.set(None);
    let ack = app.attach(&run_id, marker()).await.unwrap();
    app.finish.release();
    ack.completion.await.unwrap();
}

#[test]
fn authority_failure_cleans_up_and_permits_a_fresh_attachment_without_execution_effects() {
    local(failure_cleans_up_and_permits_a_fresh_attachment_without_execution_effects("authority"));
}

#[test]
fn marker_failure_cleans_up_and_permits_a_fresh_attachment_without_execution_effects() {
    local(failure_cleans_up_and_permits_a_fresh_attachment_without_execution_effects("marker"));
}

#[test]
fn restores_the_original_workflow_and_generation_after_a_newer_configuration_is_published() {
    local(async {
        let first = App::new().await;
        let run_id = first.park(None).await;
        let generation =
            |state: &orrery_model::RunState| state.run.provenance.as_ref().unwrap().config_generation.clone();
        let original = generation(&first.engine.orchestrator.get_state(&run_id).await.unwrap());
        let second = App::over(first.stores.clone(), "2").await;
        let before_execute = before(move |rc| {
            assert_eq!(generation(&rc.state.borrow()), original);
            assert_eq!(rc.definition.version, "1");
            async move { mark(&rc).await }
        });
        let ack = second.attach(&run_id, before_execute).await.unwrap();
        second.entered.wait().await;
        assert_eq!(*second.seen.borrow(), ["1"]);
        second.finish.release();
        ack.completion.await.unwrap();
    });
}

#[test]
fn refuses_child_and_terminal_runs_without_climbing_ancestors_or_calling_the_marker() {
    local(async {
        let app = App::new().await;
        let root = app.park(None).await;
        let child = app.park(Some(&root)).await;
        let (before_execute, asked) = counted();
        assert_eq!(app.refusal(&child, before_execute.clone()).await, ErrorCode::RunState);
        assert_eq!(app.status(&root).await, RunStatus::Paused);
        assert_eq!(asked.get(), 0);
        let ack = app.attach(&root, before_execute.clone()).await.unwrap();
        app.finish.release();
        ack.completion.await.unwrap();
        assert_eq!(asked.take(), 1);
        assert_eq!(app.refusal(&root, before_execute).await, ErrorCode::RunState);
        assert_eq!(asked.get(), 0);
        assert!(app.stores.leases.list().await.unwrap().is_empty());
    });
}

#[test]
fn accepts_a_decision_already_committed_atomically_by_admission_without_answering_it_again() {
    local(async {
        let app = App::new().await;
        let run_id = app.park(None).await;
        let request = app
            .engine
            .orchestrator
            .pending_inputs(Some(&run_id), None)
            .await
            .unwrap();
        let request = (request[0].id.as_str(), request[0].step_run_id.as_str());
        app.engine
            .record(&run_id, accepted("prior", "needed", Some(request)))
            .await;
        let ack = app.attach(&run_id, marker()).await.unwrap();
        app.finish.release();
        assert_eq!(ack.completion.await.unwrap().run.status, RunStatus::Completed);
        let events = app.stores.events.read(&run_id).await.unwrap();
        let decided = events.iter().filter(|event| {
            matches!(&event.payload, OrreryEventPayload::ContinuationRecorded(recorded) if recorded.decision.is_some())
        });
        assert_eq!(decided.count(), 1);
        assert!(!app.engine.types(&run_id).await.contains(&"human.answered"));
    });
}

#[test]
fn refuses_unsealed_legacy_boundaries_and_live_callback_identities() {
    local(async {
        let app = App::new().await;
        let orchestrator = &app.engine.orchestrator;
        orchestrator.generations.set(None);
        let legacy = orchestrator.start_run(starting("continuation", json!({})), None).await;
        let legacy = legacy.unwrap();
        orchestrator.generations.set(Some(app.generations.clone()));
        orchestrator.run(&legacy).await.unwrap();
        let (before_execute, asked) = counted();
        assert_eq!(app.refusal(&legacy, before_execute.clone()).await, ErrorCode::RunState);
        let run_id = app.park(None).await;
        let request = &orchestrator.pending_inputs(Some(&run_id), None).await.unwrap()[0];
        let live: HumanRequested = from_value(json!({
            "requestId": request.id,
            "stepRunId": request.step_run_id,
            "kind": "decision",
            "question": "Live",
            "options": [{ "id": "go", "label": "Go" }],
            "context": {},
            "liveDecision": {
                "instanceId": "test",
                "sessionId": "session",
                "turnId": "turn",
                "invocationId": "invocation",
            },
        }))
        .unwrap();
        app.engine.record(&run_id, live).await;
        assert_eq!(app.refusal(&run_id, before_execute).await, ErrorCode::RunState);
        assert_eq!(asked.get(), 0);
        assert!(app.seen.borrow().is_empty());
        assert!(app.stores.leases.list().await.unwrap().is_empty());
    });
}

#[test]
fn releases_the_lease_and_the_reservation_if_execution_rejects_after_acknowledgement() {
    local(async {
        let stores = memory_stores(None);
        let full = Rc::new(Cell::new(false));
        let events = FillingEvents {
            inner: stores.events.clone(),
            full: full.clone(),
        };
        let stores = Stores {
            events: Rc::new(events),
            ..stores
        };
        let app = App::over(stores, "1").await;
        let run_id = app.park(None).await;
        let filling = full.clone();
        let before_execute = before(move |rc| {
            let filling = filling.clone();
            async move {
                mark(&rc).await?;
                filling.set(true);
                Ok(())
            }
        });
        let ack = app.attach(&run_id, before_execute).await.unwrap();
        assert_eq!(ack.completion.await.unwrap_err().message(), FULL);
        assert!(app.lease(&run_id).await.is_none());
        full.set(false);
        let next = app.attach(&run_id, marker()).await.unwrap();
        app.finish.release();
        assert_eq!(next.completion.await.unwrap().run.status, RunStatus::Completed);
    });
}

/// Not in the TypeScript: there, nobody can drop a call that was made.
#[test]
fn an_attachment_whose_caller_has_gone_goes_on() {
    local(async {
        let app = App::new().await;
        let run_id = app.park(None).await;
        let mut attaching = Box::pin(app.engine.orchestrator.attach_continuation(&run_id, marker()));
        assert!(futures_util::poll!(attaching.as_mut()).is_pending());
        drop(attaching);
        app.entered.wait().await;
        app.finish.release();
        let ended = app.engine.orchestrator.run(&run_id).await.unwrap();
        assert_eq!(ended.run.status, RunStatus::Completed);
        assert_eq!(*app.seen.borrow(), ["1"]);
        assert!(app.lease(&run_id).await.is_none());
    });
}
