//! What starts consolidation runs, and what each may spend.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, Json, JsonObject, LocalBoxFuture, Logger, OrreryError, Promise, Result, json};
use orrery_js::{date, string};
use orrery_model::{Request, RunOverrides, RunOverridesModel};
use orrery_store::Stores;
use tokio::sync::Mutex;

use super::spend::{creation, launched_with};
use super::{
    AdmittedMemory, MEMORY_CONSOLIDATION_VAR, MEMORY_CONSOLIDATOR_ROLE, MemoryConsolidationSettings,
    MemoryConsolidationSource, consolidation_budget_left, ended,
};
use crate::consolidation::request_evidence;

/// A consolidation run to start.
#[derive(Clone, Debug)]
pub struct ConsolidationLaunch {
    pub workflow_id: String,
    pub vars: JsonObject,
    pub overrides: Option<RunOverrides>,
}

/// The run that was started, and the status it ended in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsolidationLaunched {
    pub run_id: String,
    pub status: String,
}

/// How the consolidator starts a run and drives it to its end (the daemon's admission path).
pub type MemoryConsolidationLaunch =
    Rc<dyn Fn(ConsolidationLaunch) -> LocalBoxFuture<'static, Result<ConsolidationLaunched>>>;

pub struct MemoryConsolidatorOptions {
    pub source: MemoryConsolidationSource,
    pub stores: Rc<Stores>,
    pub launch: MemoryConsolidationLaunch,
    pub logger: Rc<dyn Logger>,
    /// At most this many requests are caught up at one start. Default 5.
    pub catch_up_limit: Option<usize>,
    /// Only requests that ended this recently are caught up, in ms. Default 14 days.
    pub catch_up_window_ms: Option<i64>,
    pub clock: Rc<dyn Clock>,
}

const CATCH_UP_LIMIT: usize = 5;
const CATCH_UP_WINDOW_MS: i64 = 14 * 24 * 3_600_000;

struct Inner {
    options: MemoryConsolidatorOptions,
    queued: RefCell<HashSet<String>>,
    chain: RefCell<Promise<()>>,
    closed: Cell<bool>,
    /// Running steps' reservations, by request: step run id -> dollars.
    reserved: RefCell<HashMap<String, IndexMap<String, f64>>>,
    /// One reservation at a time per request.
    locks: RefCell<HashMap<String, Rc<Mutex<()>>>>,
}

/// Starts consolidation runs, one at a time: for each request that reaches a final state, and at
/// daemon start for recent ended requests whose record has no consolidation yet.
#[derive(Clone)]
pub struct MemoryConsolidator(Rc<Inner>);

/// The agent step of a consolidation that asks what it may spend.
#[derive(Clone, Debug)]
pub struct ConsolidationBudgetRequest {
    pub run_id: String,
    pub step_run_id: String,
    /// The consolidation's launch var, as the run was created with.
    pub launch: Json,
    pub admitted: Option<AdmittedMemory>,
}

/// What an agent step may spend, reserved for it until it is released.
pub struct ConsolidationBudgetHold {
    pub max_budget_usd: f64,
    release: Box<dyn Fn()>,
}

impl ConsolidationBudgetHold {
    pub fn new(max_budget_usd: f64, release: impl Fn() + 'static) -> Self {
        let released = Cell::new(false);
        let release = Box::new(move || {
            if !released.replace(true) {
                release();
            }
        });
        ConsolidationBudgetHold {
            max_budget_usd,
            release,
        }
    }

    /// Let go of the reservation. A second call does nothing.
    pub fn release(&self) {
        (self.release)();
    }
}

impl MemoryConsolidator {
    pub fn new(options: MemoryConsolidatorOptions) -> Self {
        let (chain, resolver) = Promise::with_resolver();
        resolver.resolve(());
        MemoryConsolidator(Rc::new(Inner {
            options,
            queued: RefCell::default(),
            chain: RefCell::new(chain),
            closed: Cell::new(false),
            reserved: RefCell::default(),
            locks: RefCell::default(),
        }))
    }

    /// What the workflow's nodes read, for `bind_memory_consolidation`.
    pub fn source(&self) -> &MemoryConsolidationSource {
        &self.0.options.source
    }

    fn settings(&self, admitted: Option<&AdmittedMemory>) -> Option<MemoryConsolidationSettings> {
        (self.source().settings)(admitted)
    }

    /// A request reached a state: consolidate it if it ended.
    pub fn settled(&self, request: &Request) {
        if ended(request.status) {
            self.enqueue(&request.id);
        }
    }

    /// At start: requests that ended while Orrery was down, or whose consolidation did not finish. At
    /// most `catch_up_limit` start, fairly across starts: requests never tried come first (newest
    /// first), then those tried longest ago, so requests that keep failing cannot keep an older one
    /// from its turn. The ones left for a later start are reported, by count.
    pub async fn catch_up(&self) -> Result<()> {
        let options = &self.0.options;
        let Some(settings) = self.settings(None) else {
            return Ok(());
        };
        let now = options.clock.now();
        let window = options.catch_up_window_ms.unwrap_or(CATCH_UP_WINDOW_MS);
        let limit = options.catch_up_limit.unwrap_or(CATCH_UP_LIMIT);
        let tried = self.last_attempts().await?;
        let requests = options.stores.requests.list().await?;
        let recent = |request: &Request| {
            let run = request.program_run_id.as_ref().is_some_and(|id| !id.is_empty());
            ended(request.status) && run && date::parse(&request.updated_at).is_some_and(|at| now - at <= window)
        };
        let mut requests: Vec<Request> = requests.into_iter().filter(recent).collect();
        let newest = |a: &Request, b: &Request| string::compare(&b.updated_at, &a.updated_at);
        requests.sort_by(|a, b| match (tried.get(&a.id), tried.get(&b.id)) {
            (None, None) => newest(a, b),
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(at), Some(bt)) => string::compare(at, bt).then_with(|| newest(a, b)),
        });
        let (mut started, mut deferred) = (0, 0);
        for request in requests {
            if self.done(&request, &settings).await? {
                continue;
            }
            if started < limit {
                self.enqueue(&request.id);
                started += 1;
            } else {
                deferred += 1;
            }
        }
        if deferred > 0 {
            options.logger.warn(
                "memory consolidation deferred requests to a later start",
                json!({ "started": started, "deferred": deferred }),
            );
        }
        Ok(())
    }

    /// When each request's consolidation was last started, from the consolidation runs Orrery started.
    async fn last_attempts(&self) -> Result<HashMap<String, String>> {
        let events = &*self.0.options.stores.events;
        let mut tried: HashMap<String, String> = HashMap::new();
        for run_id in events.list_runs().await? {
            // Any workflow: an attempt under a workflow configured earlier is still an attempt.
            let Some((at, created)) = creation(events, &run_id).await? else {
                continue;
            };
            let launch = launched_with(&created);
            let Some(request_id) = launch.and_then(|launch| launch.get("requestId")?.as_str()) else {
                continue;
            };
            let later = |before: &String| string::compare(&at, before).is_gt();
            if tried.get(request_id).is_none_or(later) {
                tried.insert(request_id.to_owned(), at);
            }
        }
        Ok(tried)
    }

    /// Wait for every queued consolidation to finish.
    pub async fn idle(&self) {
        let chain = self.0.chain.borrow().clone();
        chain.await;
    }

    pub fn close(&self) {
        self.0.closed.set(true);
    }

    /// What the consolidation run `run_id` may still spend (#1402), for the orchestrator's
    /// `consolidation_budget`: the request's per-request cap less what its consolidations have spent,
    /// this run's earlier sessions included, reserved for the step. `None` when no cap is
    /// configured; refused when consolidation is off or learning is paused, so a step admitted
    /// before that never runs uncapped.
    pub async fn budget(&self, asked: ConsolidationBudgetRequest) -> Result<Option<ConsolidationBudgetHold>> {
        // A consolidation that may no longer run (turned off, learning paused, or a launch that names
        // no request) gets no agent at all: never one without its cap.
        let Some(settings) = self.settings(asked.admitted.as_ref()) else {
            let message = "memory consolidation is off or learning is paused, so this consolidation starts no agent";
            return Err(OrreryError::new(ErrorCode::NotSupported, message)
                .with_details(json!({ "reason": "consolidation-off" })));
        };
        let Some(request_id) = asked.launch.get("requestId").and_then(Json::as_str) else {
            let message = "this consolidation names no request, so it starts no agent";
            return Err(OrreryError::new(ErrorCode::RunState, message));
        };
        // One reservation at a time per request: what is left is computed and taken under the lock,
        // so two steps never both get the same allowance.
        let lock = (self.0.locks.borrow_mut())
            .entry(request_id.to_owned())
            .or_default()
            .clone();
        let taken = lock.lock().await;
        let held = self.reserve(request_id, &asked.step_run_id, &settings).await;
        drop(taken);
        // This handle and the map's: no other step waits for it.
        let mut locks = self.0.locks.borrow_mut();
        if Rc::strong_count(&lock) == 2 {
            locks.remove(request_id);
        }
        held
    }

    async fn reserve(
        &self,
        request_id: &str,
        step_run_id: &str,
        settings: &MemoryConsolidationSettings,
    ) -> Result<Option<ConsolidationBudgetHold>> {
        // No cap configured: the step runs as any other.
        let Some(left) = self.left(request_id, settings).await? else {
            return Ok(None);
        };
        let key = (request_id.to_owned(), step_run_id.to_owned());
        let mut reserved = self.0.reserved.borrow_mut();
        reserved.entry(key.0.clone()).or_default().insert(key.1.clone(), left);
        let inner = self.0.clone();
        Ok(Some(ConsolidationBudgetHold::new(left, move || {
            let mut reserved = inner.reserved.borrow_mut();
            if let Some(held) = reserved.get_mut(&key.0) {
                held.shift_remove(&key.1);
                if held.is_empty() {
                    reserved.remove(&key.0);
                }
            }
        })))
    }

    /// What `request_id`'s consolidations may still spend beside the steps running now.
    async fn left(&self, request_id: &str, settings: &MemoryConsolidationSettings) -> Result<Option<f64>> {
        let held = self.0.reserved.borrow().get(request_id).cloned().unwrap_or_default();
        consolidation_budget_left(&*self.0.options.stores.events, settings, request_id, &held).await
    }

    /// Whether the request needs no consolidation: its current record already has one in the
    /// journal, it works for nobody, or it has spent its budget.
    async fn done(&self, request: &Request, settings: &MemoryConsolidationSettings) -> Result<bool> {
        let (options, source) = (&self.0.options, self.source());
        let run_id = request.program_run_id.as_deref().unwrap_or_default();
        let place = (source.place)(None);
        let Some(reader) = source.memory.consolidation_reader(run_id, &place).await? else {
            return Ok(true); // nobody's request: nothing to do, ever
        };
        let Some(record) = request_evidence(&options.stores, &request.id, None, Some(&reader.person)).await? else {
            return Ok(true);
        };
        if source.memory.consolidated(&record.evidence.key).await? {
            return Ok(true);
        }
        if self.left(&request.id, settings).await? != Some(0.0) {
            return Ok(false);
        }
        options.logger.info(
            "memory consolidation of this request spent its budget; it is not tried again",
            json!({ "requestId": request.id }),
        );
        Ok(true)
    }

    fn enqueue(&self, request_id: &str) {
        if self.0.closed.get() || !self.0.queued.borrow_mut().insert(request_id.to_owned()) {
            return;
        }
        let (this, request_id) = (self.clone(), request_id.to_owned());
        let before = self.0.chain.borrow().clone();
        *self.0.chain.borrow_mut() = Promise::spawn(async move {
            before.await;
            if let Err(error) = this.consolidate(&request_id).await {
                this.0.options.logger.warn(
                    "memory consolidation did not finish; it is tried again at the next start",
                    json!({ "requestId": request_id, "error": error.message() }),
                );
            }
            this.0.queued.borrow_mut().remove(&request_id);
        });
    }

    async fn consolidate(&self, request_id: &str) -> Result<()> {
        let options = &self.0.options;
        let Some(settings) = self.settings(None).filter(|_| !self.0.closed.get()) else {
            return Ok(());
        };
        let Some(request) = options.stores.requests.get(request_id).await? else {
            return Ok(());
        };
        if !ended(request.status) || self.done(&request, &settings).await? {
            return Ok(());
        }
        // The per-request spend cap: this attempt may spend what earlier ones left. Recorded with the
        // run, so a session of it that reports no spend counts as all of it.
        let left = self.left(request_id, &settings).await?;
        // `runId` names the audience the daemon shows this run to: whoever may read the request's run.
        let mut launch = json!({ "requestId": request_id });
        if let Some(run_id) = &request.program_run_id {
            launch["runId"] = json!(run_id);
        }
        if let Some(left) = left {
            launch["maxBudgetUsd"] = orrery_js::json::to_value(&left);
        }
        let launched = (options.launch)(ConsolidationLaunch {
            workflow_id: settings.workflow.clone(),
            vars: JsonObject::from_iter([(MEMORY_CONSOLIDATION_VAR.to_owned(), launch)]),
            overrides: overrides(&settings),
        });
        let ConsolidationLaunched { run_id, status } = launched.await?;
        if status != "completed" {
            options.logger.warn(
                "memory consolidation did not finish; it is tried again at the next start",
                json!({ "requestId": request_id, "runId": run_id, "status": status }),
            );
        }
        Ok(())
    }
}

/// The agent and the model the settings name for the consolidator's role.
fn overrides(settings: &MemoryConsolidationSettings) -> Option<RunOverrides> {
    let named = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let (agent, model) = (named(&settings.agent), named(&settings.model));
    if agent.is_none() && model.is_none() {
        return None;
    }
    Some(RunOverrides {
        model: model.map(|model| match &agent {
            Some(agent) => RunOverridesModel::Map(IndexMap::from([(agent.clone(), model)])),
            None => RunOverridesModel::String(model),
        }),
        roles: agent.map(|agent| IndexMap::from([(MEMORY_CONSOLIDATOR_ROLE.to_owned(), agent)])),
        ..RunOverrides::default()
    })
}
