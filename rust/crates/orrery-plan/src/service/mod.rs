//! PlanService: the API over the long-term plan.
//!
//! It owns every mutation of plans, work items (plan-side fields), dependencies, risks and decisions,
//! writes each to the plan journal, and answers the two questions the orchestrator asks: "what may run
//! now, and why?" ([`PlanService::schedule`]) and "what did this artifact change?"
//! ([`PlanService::on_artifact_recorded`]).
//!
//! The orchestrator awaits the `on_*` hooks while it records artifacts and finishes runs, so a node that
//! runs *after* an agent step always sees the plan updated with that step's signals. Nothing here talks to
//! agents.

mod decisions;
mod dependencies;
mod intake;
#[cfg(test)]
mod intake_tests;
mod items;
mod risks;
mod schedule;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::rc::Rc;

use orrery_base::{Clock, ErrorCode, Logger, OrreryError, Result, finish, silent_logger, system_clock};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_core::plan::SchedulingPolicyOverrides;
use orrery_js::json::{Map, Value, json, to_value};
use orrery_js::string::locale_compare;
use orrery_model::{
    Decision, Dependency, Plan, PlanEvent, PlanEventInput, PlanEventPayload, PlanEventPlanCreated,
    PlanEventPlanUpdated, PlanEventRequestLinked, PlanOrigin, PlanOriginKind, PlanStatus, RISK_MATRIX_CONFIG_SCHEMA,
    Risk, RiskMatrixInput, Run, SCHEDULING_POLICY_SCHEMA, SchedulingPolicy, WorkItem,
};
use orrery_schema::Parse as _;
use orrery_store::Stores;
use serde::Serialize;

pub use decisions::{DecisionChoice, EvaluatedDecision};
pub use dependencies::{DependencyStanding, Reconciled};
pub use intake::{IngestedSignals, SignalExtractor, SignalSource};
pub(crate) use items::new_work_item;
pub use items::{RegisterInput, RegisterResult, WorkItemChanges};
pub use risks::RiskChanges;
pub use schedule::{ScheduleOptions, UpstreamArtifact, UpstreamContext, explain_item};

/// What a plan gets where a request does not say.
#[derive(Clone, Debug)]
pub struct PlanDefaults {
    /// Plan used when a request does not name one.
    pub plan_key: String,
    pub plan_name: String,
    pub policy: SchedulingPolicyOverrides,
    /// Thresholds left out follow `scale` (see `RiskMatrixConfigSchema`).
    pub risk_matrix: RiskMatrixInput,
}

impl Default for PlanDefaults {
    fn default() -> Self {
        PlanDefaults {
            plan_key: "default".to_owned(),
            plan_name: "Default plan".to_owned(),
            policy: SchedulingPolicyOverrides::default(),
            risk_matrix: RiskMatrixInput::default(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct EnsurePlanInput {
    pub key: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub policy: Option<SchedulingPolicyOverrides>,
    pub risk_matrix: Option<RiskMatrixInput>,
    pub request_id: Option<String>,
}

/// Fields that [`PlanService::update_plan`] accepts. A partial `risk_matrix` replaces the plan's matrix;
/// missing thresholds follow its scale.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<PlanStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<SchedulingPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meta: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk_matrix: Option<RiskMatrixInput>,
}

pub struct PlanServiceOptions {
    pub stores: Rc<Stores>,
    pub clock: Option<Rc<dyn Clock>>,
    pub logger: Option<Rc<dyn Logger>>,
    pub defaults: PlanDefaults,
    /// Additional front-matter extractors (plugins). The default extractor always runs.
    pub signal_extractors: Vec<SignalExtractor>,
}

impl PlanServiceOptions {
    pub fn new(stores: Rc<Stores>) -> Self {
        PlanServiceOptions {
            stores,
            clock: None,
            logger: None,
            defaults: PlanDefaults::default(),
            signal_extractors: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlanSnapshot {
    pub plan: Plan,
    pub items: Vec<WorkItem>,
    pub dependencies: Vec<Dependency>,
    pub risks: Vec<Risk>,
    pub decisions: Vec<Decision>,
}

/// The origin of a change that nobody in particular made.
pub fn system_origin() -> PlanOrigin {
    PlanOrigin::new(PlanOriginKind::System)
}

fn system_origin_of(run_id: Option<&str>) -> PlanOrigin {
    let mut origin = system_origin();
    origin.run_id = run_id.filter(|id| !id.is_empty()).map(str::to_owned);
    origin
}

fn invalid(message: String) -> OrreryError {
    OrreryError::new(ErrorCode::PlanInvalid, message)
}

/// `Some` where JavaScript's `if (text)` holds.
fn filled(text: &Option<String>) -> Option<&String> {
    text.as_ref().filter(|text| !text.is_empty())
}

/// `{ ...first, ...second }`
fn spread(first: &impl Serialize, second: &impl Serialize) -> Value {
    let mut out = to_value(first);
    if let (Value::Object(out), Value::Object(second)) = (&mut out, to_value(second)) {
        out.extend(second);
    }
    out
}

struct Inner {
    clock: Rc<dyn Clock>,
    logger: Rc<dyn Logger>,
    defaults: PlanDefaults,
    stores: Rc<Stores>,
    extractors: RefCell<Vec<SignalExtractor>>,
    /// One turn at a time per plan; see [`PlanService::with_plan`].
    locks: RefCell<HashMap<String, Rc<tokio::sync::Mutex<()>>>>,
    /// Outstanding dependency passes must be retried even if the next intake changes nothing.
    pending_reconciliations: RefCell<HashSet<String>>,
    #[cfg(test)]
    probes: intake_tests::Probes,
}

/// A handle: clones are the same service.
#[derive(Clone)]
pub struct PlanService(Rc<Inner>);

impl PlanService {
    pub fn new(options: PlanServiceOptions) -> Self {
        PlanService(Rc::new(Inner {
            clock: options.clock.unwrap_or_else(system_clock),
            logger: options.logger.unwrap_or_else(silent_logger),
            defaults: options.defaults,
            stores: options.stores,
            extractors: RefCell::new(options.signal_extractors),
            locks: RefCell::default(),
            pending_reconciliations: RefCell::default(),
            #[cfg(test)]
            probes: intake_tests::Probes::default(),
        }))
    }

    pub fn clock(&self) -> &Rc<dyn Clock> {
        &self.0.clock
    }

    pub fn logger(&self) -> &Rc<dyn Logger> {
        &self.0.logger
    }

    pub fn defaults(&self) -> &PlanDefaults {
        &self.0.defaults
    }

    fn stores(&self) -> &Stores {
        &self.0.stores
    }

    pub fn add_signal_extractor(&self, extractor: SignalExtractor) {
        self.0.extractors.borrow_mut().push(extractor);
    }

    /// Serialise every mutation of one plan, the way the journal already serialises appends.
    ///
    /// Sibling child runs record artifacts concurrently and each mutation here is list-then-put: without
    /// this, two runs whose specs declare the same risk key both find nothing and both create a record, and
    /// two `reconcile` passes journal `dependency.resolved` twice for one dependency.
    ///
    /// Not reentrant. A method that already has the plan to itself calls the `*_locked` methods, never the
    /// public ones. `work` runs to its end even if the caller goes away, so a mutation and its journal entry
    /// are never cut apart.
    async fn with_plan<T: 'static>(&self, plan_id: &str, work: impl Future<Output = Result<T>> + 'static) -> Result<T> {
        let lock = self.0.locks.borrow_mut().entry(plan_id.to_owned()).or_default().clone();
        // An intake is a large future, and every task it is handed to would copy it over the stack.
        let work = Box::pin(work);
        finish(async move {
            let _turn = lock.lock().await;
            work.await
        })
        .await
    }

    // ------------------------------------------------------------------ plans

    pub async fn ensure_plan(&self, input: EnsurePlanInput, origin: &PlanOrigin) -> Result<Plan> {
        let key = input.key.clone().unwrap_or_else(|| self.0.defaults.plan_key.clone());
        // Locked on the key, not the id: the id does not exist yet, and two callers racing to create the
        // same plan is exactly what has to be serialised.
        let lock = format!("key:{key}");
        let (this, origin) = (self.clone(), origin.clone());
        self.with_plan(
            &lock,
            async move { this.ensure_plan_locked(&key, &input, &origin).await },
        )
        .await
    }

    async fn ensure_plan_locked(&self, key: &str, input: &EnsurePlanInput, origin: &PlanOrigin) -> Result<Plan> {
        let defaults = &self.0.defaults;
        let plan = match self.get_plan(key).await? {
            Some(plan) => plan,
            None => {
                let now = self.0.clock.iso_now();
                let name = match &input.name {
                    Some(name) => name.clone(),
                    None if key == defaults.plan_key => defaults.plan_name.clone(),
                    None => key.to_owned(),
                };
                let policy = spread(&defaults.policy, &input.policy.clone().unwrap_or_default());
                let risk_matrix = spread(&defaults.risk_matrix, &input.risk_matrix.clone().unwrap_or_default());
                let plan = Plan::parse(&json!({
                    "id": self.new_id(IdPrefix::Plan),
                    "key": key,
                    "name": name,
                    "description": input.description.as_deref().unwrap_or(""),
                    "policy": SCHEDULING_POLICY_SCHEMA.parse(&policy)?,
                    "riskMatrix": RISK_MATRIX_CONFIG_SCHEMA.parse(&risk_matrix)?,
                    "createdAt": &now,
                    "updatedAt": &now,
                }))?;
                self.stores().plan.plans.put(plan.clone()).await?;
                let created = PlanEventPlanCreated { plan: plan.clone() };
                self.journal(&plan.id, origin, created).await?;
                plan
            }
        };
        match filled(&input.request_id) {
            // Its own lock: another plan's writer may hold this one's id already.
            Some(request) => self.link_request(&plan.id, request, origin).await,
            None => Ok(plan),
        }
    }

    pub async fn get_plan(&self, id_or_key: &str) -> Result<Option<Plan>> {
        let plans = &self.stores().plan.plans;
        if let Some(plan) = plans.get(id_or_key).await? {
            return Ok(Some(plan));
        }
        Ok(plans.list().await?.into_iter().find(|plan| plan.key == id_or_key))
    }

    pub async fn require_plan(&self, id_or_key: &str) -> Result<Plan> {
        self.get_plan(id_or_key)
            .await?
            .ok_or_else(|| OrreryError::new(ErrorCode::PlanNotFound, format!("plan '{id_or_key}' not found")))
    }

    pub async fn list_plans(&self) -> Result<Vec<Plan>> {
        self.stores().plan.plans.list().await
    }

    pub async fn update_plan(&self, plan_id: &str, changes: PlanChanges, origin: &PlanOrigin) -> Result<Plan> {
        let (this, id, origin) = (self.clone(), plan_id.to_owned(), origin.clone());
        self.with_plan(
            plan_id,
            async move { this.update_plan_locked(&id, &changes, &origin).await },
        )
        .await
    }

    async fn update_plan_locked(&self, plan_id: &str, changes: &PlanChanges, origin: &PlanOrigin) -> Result<Plan> {
        let plan = self.require_plan(plan_id).await?;
        let mut next = spread(&plan, changes);
        next["updatedAt"] = self.0.clock.iso_now().into();
        let next = Plan::parse(&next)?;
        self.stores().plan.plans.put(next.clone()).await?;
        let updated = PlanEventPlanUpdated {
            changes: patch(changes),
        };
        self.journal(&plan.id, origin, updated).await?;
        Ok(next)
    }

    pub async fn link_request(&self, plan_id: &str, request_id: &str, origin: &PlanOrigin) -> Result<Plan> {
        let (this, id) = (self.clone(), plan_id.to_owned());
        let (request_id, origin) = (request_id.to_owned(), origin.clone());
        self.with_plan(plan_id, async move {
            this.link_request_locked(&id, &request_id, &origin).await
        })
        .await
    }

    async fn link_request_locked(&self, plan_id: &str, request_id: &str, origin: &PlanOrigin) -> Result<Plan> {
        let mut plan = self.require_plan(plan_id).await?;
        if plan.request_ids.iter().any(|id| id == request_id) {
            return Ok(plan);
        }
        plan.request_ids.push(request_id.to_owned());
        plan.updated_at = self.0.clock.iso_now();
        self.stores().plan.plans.put(plan.clone()).await?;
        let linked = PlanEventRequestLinked {
            request_id: request_id.to_owned(),
        };
        self.journal(&plan.id, origin, linked).await?;
        Ok(plan)
    }

    /// The plan a run belongs to: through its work item, else through its request.
    pub async fn plan_for_run(&self, run: &Run) -> Result<Option<Plan>> {
        if let Some(item) = filled(&run.work_item_id)
            && let Some(item) = self.stores().work_items.get(item).await?
            && let Some(plan_id) = filled(&item.plan_id)
        {
            return self.stores().plan.plans.get(plan_id).await;
        }
        let Some(request_id) = filled(&run.request_id) else {
            return Ok(None);
        };
        let plans = self.list_plans().await?;
        Ok(plans.into_iter().find(|plan| plan.request_ids.contains(request_id)))
    }

    pub async fn snapshot(&self, plan_id: &str) -> Result<PlanSnapshot> {
        #[cfg(test)]
        self.0.probes.snapshot()?;
        let plan = self.require_plan(plan_id).await?;
        let stores = self.stores();
        // The items first: an item is written after what it waits for, so one that is seen here has all of it
        // in the lists read next.
        let mut items = stores.work_items.list().await?;
        let (mut dependencies, mut risks, mut decisions) = futures_util::try_join!(
            stores.plan.dependencies.list(),
            stores.plan.risks.list(),
            stores.plan.decisions.list(),
        )?;
        items.retain(|item| item.plan_id.as_ref() == Some(&plan.id));
        dependencies.retain(|dependency| dependency.plan_id == plan.id);
        risks.retain(|risk| risk.plan_id == plan.id);
        decisions.retain(|decision| decision.plan_id == plan.id);
        // Stable sort: ties keep insertion order, so registration order is preserved.
        items.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at));
        dependencies.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at));
        risks.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at));
        decisions.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at));
        Ok(PlanSnapshot {
            plan,
            items,
            dependencies,
            risks,
            decisions,
        })
    }

    pub async fn journal_of(&self, plan_id: &str) -> Result<Vec<PlanEvent>> {
        self.stores().plan.journal.read(plan_id).await
    }

    // ---------------------------------------------------------------- journal

    async fn journal(
        &self,
        plan_id: &str,
        origin: &PlanOrigin,
        payload: impl Into<PlanEventPayload>,
    ) -> Result<PlanEvent> {
        let input = PlanEventInput::new(plan_id.to_owned(), origin.clone(), payload);
        #[cfg(test)]
        self.0.probes.append()?;
        self.stores().plan.journal.append(input).await
    }

    fn new_id(&self, prefix: IdPrefix) -> String {
        new_id_at(prefix, self.0.clock.now().try_into().unwrap_or(0))
    }
}

/// The fields of a struct of changes that are set, as the journal writes them.
fn patch(changes: &impl Serialize) -> indexmap::IndexMap<String, Value> {
    match to_value(changes) {
        Value::Object(changes) => changes.into_iter().collect(),
        _ => indexmap::IndexMap::new(),
    }
}
