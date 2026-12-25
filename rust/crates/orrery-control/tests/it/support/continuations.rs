//! Continuations of a paused run: a workflow whose only work waits behind a gate, the model over the
//! stores of a directory, and what those stores hold on disk.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_base::{Json, JsonObject, Result, json};
use orrery_control::continuation_admission::*;
use orrery_control::request_submission::ResumeAuthority;
use orrery_control::runtime_activity::RuntimeActivity;
use orrery_engine::executors::builtin_executors;
use orrery_model::admission_retry::*;
use orrery_model::*;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::live_input::Execute;
use orrery_run::step::{NodeExecutor, NodeExecutorRegistry, StepContext, StepOutcome};
use orrery_store::*;
use orrery_testkit::TempWorkspace;

use super::runs::{Runs, of_type, options};
use super::seam::{Latch, Seam};

pub const WORKFLOW: &str = "
id: continuation
name: Continuation
version: '1'
start: start
nodes:
  start: {type: start}
  gate: {type: gate, question: Go?, options: [go]}
  work: {type: 'custom:work'}
  end: {type: end}
edges:
  - {from: start, to: gate}
  - {from: gate, to: work}
  - {from: work, to: end}
";

/// The work behind the gate. It goes on until `finish`.
pub struct Work {
    /// One for each time it was executed: whether the caller's execution authority was held then.
    pub effects: RefCell<Vec<bool>>,
    pub entered: Latch,
    pub finish: Latch,
    held: Rc<Cell<usize>>,
}

impl Work {
    pub fn new(held: Rc<Cell<usize>>) -> Rc<Self> {
        Rc::new(Work {
            effects: RefCell::default(),
            entered: Latch::new(),
            finish: Latch::new(),
            held,
        })
    }

    pub fn count(&self) -> usize {
        self.effects.borrow().len()
    }

    pub fn executors(self: &Rc<Self>) -> Rc<NodeExecutorRegistry> {
        let executors = builtin_executors();
        executors.register(self.clone());
        Rc::new(executors)
    }
}

#[async_trait(?Send)]
impl NodeExecutor for Work {
    fn node_type(&self) -> &str {
        "custom:work"
    }
    async fn execute(&self, _: Rc<dyn StepContext>) -> Result<StepOutcome> {
        self.effects.borrow_mut().push(self.held.get() > 0);
        self.entered.release();
        self.finish.wait().await;
        Ok(StepOutcome::completed_data(JsonObject::new()))
    }
}

/// An orchestrator that stops at gates.
pub fn orchestrator(stores: &Stores, workflow: &str, executors: Rc<NodeExecutorRegistry>) -> Rc<Runs> {
    let mut options = options(stores.clone(), [super::runs::workflow(workflow)]);
    options.executors = Some(executors);
    options.human_input = Some(Rc::new(PausingHumanInput));
    Runs::new(options)
}

/// The lifetime of the execution authority alone. What a credential may do, and its revocation, are
/// tested over the daemon's own runtime.
#[derive(Default)]
pub struct Wrapper {
    pub held: Rc<Cell<usize>>,
    pub check: Seam<String, ()>,
    /// Every use, with what came of the execution before its caller is told.
    pub after: Seam<String, RunState>,
}

#[async_trait(?Send)]
impl ContinuationExecution for Wrapper {
    async fn check_resume_authority(&self, run_id: &str, _: ResumeAuthority) -> Result<()> {
        self.check.call(run_id.to_owned(), async { Ok(()) }).await
    }
    async fn with_resume_authority(
        &self,
        run_id: &str,
        _: ResumeAuthority,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        self.held.set(self.held.get() + 1);
        let state = operation().await;
        self.held.set(self.held.get() - 1);
        self.after.call(run_id.to_owned(), async move { state }).await
    }
}

/// What a model takes besides its orchestrator.
pub struct Parts {
    pub dir: String,
    pub execution: Rc<dyn ExecutionStore>,
    pub execution_runtime: Rc<dyn ContinuationExecution>,
    pub runtime_activity: Option<RuntimeActivity>,
    pub schedule: Option<Schedule>,
}

pub fn directory(dir: &TempWorkspace) -> String {
    dir.path().to_string_lossy().into_owned()
}

fn retries(dir: &str, execution: Rc<dyn ExecutionStore>) -> Rc<FileRetryClaimStore> {
    let options = RetryClaimStoreOptions {
        store_dir: dir.to_owned(),
        execution,
        faults: Rc::new(AdmissionRetryFaults),
        limits: None,
        lock_timeout_ms: None,
    };
    Rc::new(FileRetryClaimStore::new(options).unwrap())
}

pub fn model(orchestrator: Rc<Runs>, parts: Parts) -> Rc<ContinuationAdmissionModel> {
    let retries = retries(&parts.dir, parts.execution.clone());
    let locators = ContinuationLocatorStoreOptions {
        store_dir: parts.dir,
        execution: parts.execution,
        retries: retries.clone(),
        lock_timeout_ms: None,
    };
    let options = ContinuationAdmissionOptions {
        runtime_activity: parts.runtime_activity,
        claims: Rc::new(RegisteredRetryClaims::new(retries, Rc::new(AdmissionRetryFaults))),
        orchestrator,
        locators: Rc::new(FileContinuationLocatorStore::new(locators)),
        schedule: parts.schedule,
        execution_runtime: parts.execution_runtime,
    };
    ContinuationAdmissionModel::new(options).unwrap()
}

/// Independent disk oracle: include sealed retry material, lookup/quota records and run markers.
pub struct IntentFiles(BTreeMap<String, Vec<u8>>);

impl IntentFiles {
    pub fn of(dir: &TempWorkspace) -> Self {
        let mut files = BTreeMap::new();
        for area in ["admission-retries", "private-execution", "runs"] {
            if !dir.join(area).exists() {
                continue;
            }
            for name in dir.list(area) {
                let path = dir.join(area).join(&name);
                if path.is_file() {
                    files.insert(format!("{area}/{name}"), std::fs::read(path).unwrap());
                }
            }
        }
        IntentFiles(files)
    }

    #[track_caller]
    pub fn assert_kept(&self, dir: &TempWorkspace) {
        let now = IntentFiles::of(dir).0;
        let names = self.0.keys().chain(now.keys());
        let changed: Vec<_> = names.filter(|name| self.0.get(*name) != now.get(*name)).collect();
        assert!(changed.is_empty(), "changed on disk: {changed:?}");
    }
}

pub fn entries(dir: &Path) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap();
    let mut names: Vec<_> = names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Read sealed operations through an independent store; never use a refused client projection.
pub async fn reservations(dir: &TempWorkspace) -> Vec<Json> {
    let stores = file_stores(&directory(dir), None, None).unwrap();
    let records = retries(&directory(dir), stores.execution);
    let mut found = Vec::new();
    for name in entries(&dir.join("admission-retries")) {
        let Some(id) = name.strip_suffix(".json").filter(|id| id.starts_with("retry_")) else {
            continue;
        };
        let record = records.read(id).await.unwrap().unwrap();
        let binding = record.binding.as_ref();
        found.push(json!({
            "operationId": record.operation_id,
            "phase": record.phase,
            "continuationId": binding.and_then(|binding| binding.get("continuationId")),
        }));
    }
    found
}

/// The continuation markers of a run, with what is kept from a reader.
pub async fn sealed_markers(stores: &Stores, run_id: &str) -> Vec<Json> {
    let events = stores.events.read(run_id).await.unwrap();
    of_type(
        &execution_events(events, &*stores.execution).await.unwrap(),
        "continuation.recorded",
    )
}

/// The continuation markers of a run, as anyone reads them.
pub async fn markers(stores: &Stores, run_id: &str, limit: i64) -> Vec<Json> {
    let range = EventRange {
        types: Some(vec!["continuation.recorded".to_owned()]),
        limit: Some(limit),
        ..EventRange::default()
    };
    let events = stores.events.read_range(run_id, range).await.unwrap();
    of_type(&events, "continuation.recorded")
}

pub fn decided(markers: &[Json]) -> usize {
    markers
        .iter()
        .filter(|marker| !marker["payload"]["decision"].is_null())
        .count()
}

pub fn states(markers: &[Json]) -> Vec<&str> {
    markers
        .iter()
        .map(|marker| marker["payload"]["state"].as_str().unwrap())
        .collect()
}
