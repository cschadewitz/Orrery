//! A run's expressions see its artifacts and its child runs at every render, condition, route and input.
//! These tests hold the two caches that keep that cheap: a terminal child run is not folded from its log
//! again, and an artifact's body is read from the blob store once per run context (#17). They also hold
//! what the body cache does when a read *fails*: it fails the step and is not cached (#270). From
//! packages/engine/test/context-caching.test.ts.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, FakeClock, OrreryError, Result, Subscription, json};
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_js::json::to_value;
use orrery_model::{
    Artifact, ArtifactSpec, OrreryEvent, OrreryEventInput, RunStarted, RunState, RunStatus, StepStatus,
};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::run_context::{RunContext, RunContextDeps};
use orrery_run::step::RecordArtifact;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_store::{ArtifactQuery, ArtifactStore, EventFilter, EventListener, EventStore, EventSync};
use orrery_testkit::{Lines, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::assert_completed;
use crate::support::{Custom, Engine, completed, executors, step, workflow};

/// Counts the reads that the event cache is there to avoid.
struct CountingEvents {
    inner: Rc<dyn EventStore>,
    reads: Rc<Cell<usize>>,
}

#[async_trait(?Send)]
impl EventStore for CountingEvents {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.reads.set(self.reads.get() + 1);
        self.inner.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

/// Counts the reads of artifact bodies, and fails those of the artifact names in `broken`: a lost blob,
/// a permissions error, a store restored from a backup that predates the run. Clearing the set is the
/// store recovering.
struct WatchedArtifacts {
    inner: Rc<dyn ArtifactStore>,
    contents: Rc<Cell<usize>>,
    broken: Rc<RefCell<HashSet<String>>>,
}

#[async_trait(?Send)]
impl ArtifactStore for WatchedArtifacts {
    async fn put(&self, artifact: Artifact, content: Vec<u8>) -> Result<()> {
        self.inner.put(artifact, content).await
    }
    async fn get(&self, id: &str) -> Result<Option<Artifact>> {
        self.inner.get(id).await
    }
    async fn content(&self, id: &str) -> Result<String> {
        self.contents.set(self.contents.get() + 1);
        if let Some(artifact) = self.inner.get(id).await?
            && self.broken.borrow().contains(&artifact.name)
        {
            let hash = artifact.content_hash;
            return Err(OrreryError::plain(format!("blob {hash} could not be opened")));
        }
        self.inner.content(id).await
    }
    async fn bytes(&self, id: &str) -> Result<Vec<u8>> {
        self.inner.bytes(id).await
    }
    async fn body_identity(&self, artifact: &Artifact) -> Result<Option<String>> {
        self.inner.body_identity(artifact).await
    }
    async fn list(&self, query: ArtifactQuery) -> Result<Vec<Artifact>> {
        self.inner.list(query).await
    }
}

const BRANCHES: usize = 5;

const PRODUCER: &str = r#"
id: producer
name: producer
start: s
nodes:
  s: { type: start }
  prod: { type: "custom:produce" }
  e: { type: end }
edges: [{ from: s, to: prod }, { from: prod, to: e }]
"#;

/// One artifact, then a decision whose source expression reads that artifact's body.
const READER: &str = r#"
id: reader
name: reader
vars: { index: 0 }
start: s
nodes:
  s: { type: start }
  prod: { type: "custom:produce" }
  d:
    type: decision
    source: { kind: expression, expr: "artifacts['spec-0'].content == 'body-0' ? 'ok' : 'bad'" }
    options: [ok, bad]
  e: { type: end }
edges:
  - { from: s, to: prod }
  - { from: prod, to: d }
  - { from: d, to: e }
"#;

/// Fans out to `BRANCHES` children that each produce an artifact, then walks four more nodes.
const FANOUT: &str = r#"
id: fanout
name: fanout
vars: { items: [0, 1, 2, 3, 4] }
start: s
nodes:
  s: { type: start }
  par:
    type: parallel
    forEach: { items: "vars.items", body: { workflow: producer } }
    concurrency: 5
  a: { type: set, vars: { seen: "=len(vars.items)" } }
  b: { type: set, vars: { again: "=len(vars.items)" } }
  c: { type: set, vars: { third: "=len(vars.items)" } }
  e: { type: end }
edges:
  - { from: s, to: par }
  - { from: par, to: a }
  - { from: a, to: b, when: "artifacts['spec-0'].content == 'body-0'" }
  - { from: b, to: c, when: "artifacts['spec-4'].content == 'body-4'" }
  - { from: c, to: e }
"#;

struct Lab {
    engine: Engine,
    reads: Rc<Cell<usize>>,
    contents: Rc<Cell<usize>>,
    broken: Rc<RefCell<HashSet<String>>>,
}

fn make() -> Lab {
    let (reads, contents, broken) = (
        Rc::<Cell<usize>>::default(),
        Rc::<Cell<usize>>::default(),
        Rc::default(),
    );
    let produce = Custom::new("custom:produce", |ctx| async move {
        let index = ctx.run().public_state().run.vars["index"].clone();
        let spec = json!({
            "kind": "spec",
            "name": format!("spec-{index}"),
            "path": format!("spec-{index}.md"),
            "required": true,
        });
        let spec: ArtifactSpec = orrery_js::json::from_value(spec).unwrap();
        ctx.record_artifact(&spec, &format!("body-{index}"), RecordArtifact::default())
            .await?;
        Ok(completed())
    });
    let workflows = [workflow(PRODUCER), workflow(READER), workflow(FANOUT)];
    let engine = Engine::with(workflows, |options: &mut OrchestratorOptions| {
        options.executors = Some(executors([produce]));
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        options.stores.events = Rc::new(CountingEvents {
            inner: options.stores.events.clone(),
            reads: reads.clone(),
        });
        options.stores.artifacts = Rc::new(WatchedArtifacts {
            inner: options.stores.artifacts.clone(),
            contents: contents.clone(),
            broken: Rc::clone(&broken),
        });
    });
    Lab {
        engine,
        reads,
        contents,
        broken,
    }
}

impl Lab {
    async fn run(&self, workflow_id: &str) -> RunState {
        self.engine.start_and_run(workflow_id, json!({})).await
    }

    async fn status(&self, run_id: &str) -> RunStatus {
        self.engine.orchestrator.get_state(run_id).await.unwrap().run.status
    }
}

/// The parent's expressions run for two edge conditions and three `set` nodes at least. Without the
/// cache by content hash that alone was five reads for every artifact.
#[test]
fn reads_each_artifact_body_once_for_a_run_context() {
    local(async {
        let lab = make();
        assert_completed(&lab.run("fanout").await);
        let stores = lab.engine.orchestrator.stores();
        let artifacts = stores.artifacts.list(ArtifactQuery::default()).await.unwrap();
        assert_eq!(artifacts.len(), BRANCHES);
        assert!(lab.contents.get() <= 2 * BRANCHES, "{} reads", lab.contents.get());
    });
}

#[test]
fn serves_a_terminal_run_from_the_cache_instead_of_folding_its_log_again() {
    local(async {
        let lab = make();
        let state = lab.run("fanout").await;
        let child = &step(&state, "par").child_run_ids[0];
        lab.reads.set(0);
        for _ in 0..5 {
            assert_eq!(lab.status(child).await, RunStatus::Completed);
        }
        assert!(lab.reads.get() <= 1, "{} reads", lab.reads.get());
    });
}

#[test]
fn reads_a_cached_run_again_once_it_goes_on() {
    local(async {
        let lab = make();
        let run_id = lab.engine.open("fanout").await;
        lab.engine.orchestrator.cancel(&run_id, None, None, None).await.unwrap();
        assert_eq!(lab.status(&run_id).await, RunStatus::Cancelled);
        // The log goes on; the terminal state in the cache must not win.
        lab.engine.record(&run_id, RunStarted {}).await;
        assert_eq!(lab.status(&run_id).await, RunStatus::Running);
    });
}

#[test]
fn a_body_that_cannot_be_read_fails_the_step_by_name_and_is_read_again_later() {
    local(async {
        let lab = make();
        lab.broken.borrow_mut().insert("spec-0".to_owned());
        let state = lab.run("reader").await;
        assert_eq!(state.run.status, RunStatus::Failed);
        let error = state.run.error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::ArtifactMissing.as_str());
        assert!(error.message.contains("spec-0"), "{}", error.message);
        let decision = step(&state, "d");
        assert_eq!(decision.status, StepStatus::Failed);
        let error = to_value(decision.error.as_ref().unwrap());
        assert_includes(
            &error,
            json!({ "code": "ARTIFACT_MISSING", "details": { "name": "spec-0", "version": 1 } }),
        );
        // The decision never got to route on a body it could not read.
        assert_eq!(decision.result.as_ref().and_then(|result| result.choice.clone()), None);

        // The failed read is not cached: the same context reads the body once the store recovers.
        let orchestrator = lab.engine.orchestrator.clone();
        let deps = RunContextDeps {
            stores: orchestrator.stores().clone(),
            clock: Rc::new(FakeClock::new()),
            logger: Lines::new(),
            work_items: Rc::new(orchestrator.plan.clone()),
            load_state: Rc::new(move |id| {
                let orchestrator = orchestrator.clone();
                Box::pin(async move { orchestrator.get_state(&id).await })
            }),
        };
        let context = RunContext::load(&state.run.id, Arc::new(workflow(READER)), deps)
            .await
            .unwrap();
        let failed = context.eval_context(None).await.unwrap_err();
        assert!(failed.is(ErrorCode::ArtifactMissing), "{failed:?}");
        lab.broken.borrow_mut().clear();
        let scope = context.eval_context(None).await.unwrap();
        assert_eq!(scope["artifacts"]["spec-0"]["content"], "body-0");
    });
}
