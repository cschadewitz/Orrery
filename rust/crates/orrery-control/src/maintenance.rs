//! Who may start work here while an updater waits to replace this daemon: the one admission boundary
//! that calls over HTTP and over the socket share. From packages/daemon/src/maintenance.ts.

use std::cell::{Cell, RefCell};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::method::{Method, MethodTable};
use orrery_base::{LocalBoxFuture, OrreryError, Promise, Result, Subscription};
use orrery_protocol::{
    MAINTENANCE_PARAMS_SCHEMA, MAINTENANCE_RUNTIME_METHOD, MaintenanceParams, MaintenanceParamsAction,
    MaintenanceResult, RUNTIME_MAINTENANCE_REQUEST_SCHEMA, RuntimeActivityReason, RuntimeDrainParams,
    RuntimeDrainParamsAction, RuntimeDrainResult, RuntimeDrainResultOutcome, RuntimeDrainResultUnfinished,
    RuntimeMaintenanceParams, RuntimeMaintenanceRequest, RuntimeMaintenanceResult, RuntimeMaintenanceResultOutcome,
    RuntimeMaintenanceTarget,
};

use crate::faults::refused;
use crate::params::params;
use crate::runtime_activity::RuntimeActivity;

/// How long a drain waits for the list of unfinished runs before it says that it does not know.
const INVENTORY_WAIT: Duration = Duration::from_millis(1000);

/// The methods that make a run. The others may still go on while a drain finishes existing work.
const NEW_ADMISSIONS: [&str; 6] = [
    "runs.start",
    "runs.admit",
    "runs.recover",
    "requests.submit",
    "operator.admitRun",
    "operator.submitRequest",
];

/// The runs that have not ended, by status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnfinishedWork {
    pub unfinished: Vec<RuntimeDrainResultUnfinished>,
    pub truncated: bool,
}

impl UnfinishedWork {
    fn unknown() -> Self {
        UnfinishedWork {
            unfinished: Vec::new(),
            truncated: true,
        }
    }
}

pub type ReadUnfinished = Rc<dyn Fn() -> LocalBoxFuture<'static, Result<UnfinishedWork>>>;
/// Whether something outside this process still lets work in. An error is a no.
pub type AdmissionOpen = Rc<dyn Fn() -> Result<bool>>;

/// What lets an updater prove that this very process is idle.
#[derive(Clone)]
pub struct RuntimeProof {
    pub activity: RuntimeActivity,
    pub target: RuntimeMaintenanceTarget,
    pub unfinished: Option<ReadUnfinished>,
}

#[derive(Clone, Default)]
pub struct MaintenanceOptions {
    /// The daemon starts closed, held by this token.
    pub token: Option<String>,
    /// While this file is there, nothing is let in, whoever holds the token.
    pub admission_file: Option<PathBuf>,
    pub runtime: Option<RuntimeProof>,
    pub new_admission_open: Option<AdmissionOpen>,
    pub existing_work_open: Option<AdmissionOpen>,
}

/// One reading of the unfinished runs. A drain that gave up on it lets the next one find it.
struct Inventory {
    revision: u64,
    handlers: u64,
    work: Promise<UnfinishedWork>,
}

struct State {
    options: MaintenanceOptions,
    token: RefCell<Option<String>>,
    runtime_owner: Cell<bool>,
    draining: Cell<bool>,
    drain_verified: Cell<bool>,
    drain_generation: Cell<u64>,
    handler_revision: Cell<u64>,
    drain: RefCell<Option<Promise<Result<RuntimeDrainResult>>>>,
    inventory: RefCell<Option<Rc<Inventory>>>,
    active: RefCell<Vec<(u64, String)>>,
    next: Cell<u64>,
}

/// Every clone is the same boundary.
#[derive(Clone)]
pub struct Maintenance(Rc<State>);

fn bump(counter: &Cell<u64>) -> u64 {
    counter.replace(counter.get() + 1)
}

fn open(source: Option<&AdmissionOpen>) -> bool {
    source.is_none_or(|open| open().unwrap_or(false))
}

impl Maintenance {
    pub fn new(options: MaintenanceOptions) -> Self {
        let token = options.token.clone().filter(|token| !token.is_empty());
        Maintenance(Rc::new(State {
            options,
            token: RefCell::new(token),
            runtime_owner: Cell::default(),
            draining: Cell::default(),
            drain_verified: Cell::default(),
            drain_generation: Cell::default(),
            handler_revision: Cell::default(),
            drain: RefCell::default(),
            inventory: RefCell::default(),
            active: RefCell::default(),
            next: Cell::default(),
        }))
    }

    fn held(&self) -> bool {
        self.0.token.borrow().is_some()
    }

    fn holds(&self, token: &str) -> bool {
        self.0.token.borrow().as_deref() == Some(token)
    }

    fn hold(&self, token: Option<&str>) {
        self.0.token.replace(token.map(str::to_owned));
    }

    fn check_owner(&self, token: &str) -> Result<()> {
        if self.held() && !self.holds(token) {
            return Err(refused("Another updater owns admission"));
        }
        Ok(())
    }

    /// `maintenance`: the older boundary, which only counts the calls it let in.
    pub fn change(&self, params: &MaintenanceParams) -> Result<MaintenanceResult> {
        let own = &self.0;
        if own.runtime_owner.get() {
            return Err(refused("Runtime admission requires its proof method"));
        }
        self.check_owner(&params.token)?;
        let active: Vec<String> = own.active.borrow().iter().map(|(_, name)| name.clone()).collect();
        match params.action {
            MaintenanceParamsAction::Resume => self.hold(None),
            MaintenanceParamsAction::Prepare if active.is_empty() => self.hold(Some(&params.token)),
            MaintenanceParamsAction::Prepare => {}
        }
        Ok(MaintenanceResult {
            ready: self.holds(&params.token),
            active,
        })
    }

    /// Whether a new run is refused.
    pub fn admission_closed(&self) -> Result<bool> {
        Ok(self.held() || self.externally_closed()? || !open(self.0.options.new_admission_open.as_ref()))
    }

    /// Whether all work is refused. A drain refuses new admissions only, and keeps what is needed to
    /// finish the work that exists.
    pub fn existing_work_closed(&self) -> Result<bool> {
        let held = self.held() && !self.0.draining.get();
        Ok(held || self.externally_closed()? || !open(self.0.options.existing_work_open.as_ref()))
    }

    fn externally_closed(&self) -> Result<bool> {
        let Some(file) = &self.0.options.admission_file else {
            return Ok(false);
        };
        match std::fs::metadata(file) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(OrreryError::foreign(error)),
        }
    }

    fn runtime_for(&self, target: &RuntimeMaintenanceTarget, token: &str) -> Result<&RuntimeProof> {
        let runtime = self
            .0
            .options
            .runtime
            .as_ref()
            .filter(|runtime| runtime.target == *target);
        let runtime = runtime.ok_or_else(|| refused("Runtime target changed"))?;
        self.check_owner(token)?;
        Ok(runtime)
    }

    /// `maintenance.runtime` with `prepare` or `resume`.
    pub fn runtime_change(&self, params: &RuntimeMaintenanceParams) -> Result<RuntimeMaintenanceResult> {
        use RuntimeMaintenanceResultOutcome::{Blocked, Held, Released};
        let own = &self.0;
        let runtime = self.runtime_for(&params.target, &params.token)?;
        let proof = |outcome, active: &[RuntimeActivityReason]| {
            Ok(RuntimeMaintenanceResult {
                target: runtime.target.clone(),
                outcome,
                active: active.to_vec(),
            })
        };
        if self.externally_closed()? {
            return proof(Blocked, &[RuntimeActivityReason::Unavailable]);
        }
        if params.action == MaintenanceParamsAction::Resume {
            if own.draining.get() {
                return Err(refused("Use defer to release a drain"));
            }
            if !own.runtime_owner.get() {
                return Err(refused("Runtime admission owner changed"));
            }
            runtime.activity.resume(&params.token)?;
            self.release();
            return proof(Released, &[]);
        }
        if own.draining.get() {
            return Err(refused("Drain must prove quiescence before idle preparation"));
        }
        if self.held() && !own.runtime_owner.get() {
            return proof(Blocked, &[RuntimeActivityReason::Unavailable]);
        }
        if !own.active.borrow().is_empty() {
            return proof(Blocked, &[RuntimeActivityReason::Rpc]);
        }
        let prepared = runtime.activity.prepare(&params.token, None)?;
        if !prepared.held {
            return proof(Blocked, &prepared.active);
        }
        self.hold(Some(&params.token));
        own.runtime_owner.set(true);
        proof(Held, &[])
    }

    fn release(&self) {
        self.0.runtime_owner.set(false);
        self.0.drain_verified.set(false);
        self.hold(None);
    }

    /// `maintenance.runtime` with `drain` or `defer`: refuse new runs while the ones that exist end,
    /// and hold everything once none is left.
    pub async fn drain_change(&self, params: &RuntimeDrainParams) -> Result<RuntimeDrainResult> {
        use RuntimeDrainResultOutcome::{Blocked, Draining, Held, Released};
        let own = &self.0;
        let runtime = self.runtime_for(&params.target, &params.token)?;
        let proof = |outcome, active| Ok(drain_proof(runtime, outcome, active));
        let unavailable = || vec![RuntimeActivityReason::Unavailable];
        if self.externally_closed()? {
            return proof(Blocked, unavailable());
        }
        if params.action == RuntimeDrainParamsAction::Defer {
            if !own.runtime_owner.get() || !own.draining.get() {
                return Err(refused("Only a draining owner can defer; idle admission uses resume"));
            }
            runtime.activity.resume(&params.token)?;
            bump(&own.drain_generation);
            own.drain.replace(None);
            own.draining.set(false);
            self.release();
            return proof(Released, runtime.activity.snapshot().active);
        }
        let already_held = own.runtime_owner.get() && !own.draining.get();
        // An older idle-only hold did not look for parked work, and cannot become a drain's proof.
        if already_held && !own.drain_verified.get() {
            return proof(Blocked, unavailable());
        }
        let Some(read) = &runtime.unfinished else {
            return proof(Blocked, unavailable());
        };
        if (self.held() && !own.runtime_owner.get()) || !runtime.activity.begin_drain(&params.token)? {
            return proof(Blocked, unavailable());
        }
        self.hold(Some(&params.token));
        own.runtime_owner.set(true);
        if already_held {
            let prepared = runtime.activity.prepare(&params.token, None)?;
            return proof(if prepared.held { Held } else { Blocked }, prepared.active);
        }
        own.draining.set(true);
        let running = own.drain.borrow().clone();
        if let Some(running) = running {
            return running.await;
        }
        let snapshot = runtime.activity.snapshot();
        if !snapshot.available {
            return proof(Draining, unavailable());
        }
        let mut active = snapshot.active;
        if !own.active.borrow().is_empty() && !active.contains(&RuntimeActivityReason::Rpc) {
            active.push(RuntimeActivityReason::Rpc);
        }
        if !active.is_empty() {
            return proof(Draining, active);
        }
        let inventory = self.inventory(runtime, read);
        let (this, runtime, token) = (self.clone(), runtime.clone(), params.token.clone());
        let generation = own.drain_generation.get();
        let drain = Promise::spawn(async move {
            let proved = this.prove_drained(&runtime, &token, generation, &inventory).await;
            // A later drain has its own operation.
            if this.0.drain_generation.get() == generation {
                this.0.drain.replace(None);
            }
            proved
        });
        own.drain.replace(Some(drain.clone()));
        drain.await
    }

    /// The reading of the unfinished runs that is under way, or a new one. It is never cancelled, and
    /// a stuck one is not started twice.
    fn inventory(&self, runtime: &RuntimeProof, read: &ReadUnfinished) -> Rc<Inventory> {
        if let Some(inventory) = &*self.0.inventory.borrow() {
            return inventory.clone();
        }
        let (this, read) = (self.clone(), read.clone());
        let inventory = Rc::new(Inventory {
            revision: runtime.activity.revision(),
            handlers: self.0.handler_revision.get(),
            work: Promise::spawn(async move {
                let work = read().await.unwrap_or_else(|_| UnfinishedWork::unknown());
                this.0.inventory.replace(None);
                work
            }),
        });
        self.0.inventory.replace(Some(inventory.clone()));
        inventory
    }

    async fn prove_drained(
        &self,
        runtime: &RuntimeProof,
        token: &str,
        generation: u64,
        inventory: &Inventory,
    ) -> Result<RuntimeDrainResult> {
        use RuntimeDrainResultOutcome::{Draining, Held};
        let own = &self.0;
        let read = tokio::time::timeout(INVENTORY_WAIT, inventory.work.clone()).await;
        let work = read.unwrap_or_else(|_| UnfinishedWork::unknown());
        if own.drain_generation.get() != generation || !self.holds(token) || !own.draining.get() {
            return Err(refused("Drain changed while observing unfinished work"));
        }
        let proof = |outcome, active| Ok(drain_proof(runtime, outcome, active));
        if !work.unfinished.is_empty() || work.truncated {
            let active = if work.truncated {
                vec![RuntimeActivityReason::Unavailable]
            } else {
                Vec::new()
            };
            return Ok(RuntimeDrainResult {
                unfinished: work.unfinished,
                truncated: work.truncated,
                ..drain_proof(runtime, Draining, active)
            });
        }
        if self.externally_closed()? {
            return proof(Draining, vec![RuntimeActivityReason::Unavailable]);
        }
        if inventory.handlers != own.handler_revision.get() || !own.active.borrow().is_empty() {
            return proof(Draining, vec![RuntimeActivityReason::Rpc]);
        }
        let prepared = runtime.activity.prepare(token, Some(inventory.revision))?;
        if !prepared.held {
            return proof(Draining, prepared.active);
        }
        own.draining.set(false);
        own.drain_verified.set(true);
        proof(Held, Vec::new())
    }

    fn refuses(&self, new_admission: bool) -> Result<bool> {
        let own = &self.0;
        Ok((self.held() && (!own.draining.get() || new_admission))
            || self.externally_closed()?
            || !open(own.options.existing_work_open.as_ref())
            || (new_admission && !open(own.options.new_admission_open.as_ref())))
    }

    /// Counts a call until the subscription is dropped.
    fn enter(&self, name: &str) -> Subscription {
        let id = bump(&self.0.next);
        self.0.active.borrow_mut().push((id, name.to_owned()));
        bump(&self.0.handler_revision);
        let this = self.clone();
        Subscription::new(move || {
            this.0.active.borrow_mut().retain(|(other, _)| *other != id);
            bump(&this.0.handler_revision);
        })
    }

    /// The table with every method behind this boundary, and the methods that move it.
    pub fn wrap(&self, table: &MethodTable) -> MethodTable {
        let guarded = |(name, method): (&String, &Method)| {
            if matches!(name.as_str(), "hello" | "subscribe" | "unsubscribe") {
                return (name.clone(), method.clone());
            }
            let new_admission = NEW_ADMISSIONS.contains(&name.as_str());
            let (this, called, inner) = (self.clone(), name.clone(), method.handle.clone());
            let handle = Rc::new(move |params, ctx| -> LocalBoxFuture<'static, _> {
                let (this, name, inner) = (this.clone(), called.clone(), inner.clone());
                Box::pin(async move {
                    if this.refuses(new_admission)? {
                        return Err(refused("Update admission is closed; retry later"));
                    }
                    let _counted = this.enter(&name);
                    inner(params, ctx).await
                })
            });
            let params = method.params.clone();
            (name.clone(), Method { params, handle })
        };
        let mut result: MethodTable = table.iter().map(guarded).collect();
        let this = self.clone();
        let change = Method::new(params(&MAINTENANCE_PARAMS_SCHEMA), move |params, _| {
            let changed = this.change(&params);
            async move { changed }
        });
        result.insert("maintenance".to_owned(), change);
        let runtime = self.0.options.runtime.as_ref();
        if runtime.is_some_and(|runtime| runtime.activity.snapshot().available) {
            let this = self.clone();
            let runtime_change = Method::json(params(&RUNTIME_MAINTENANCE_REQUEST_SCHEMA), move |params, _| {
                let this = this.clone();
                async move {
                    Ok(
                        match orrery_js::json::from_value(params).map_err(OrreryError::foreign)? {
                            RuntimeMaintenanceRequest::RuntimeMaintenanceParams(params) => {
                                orrery_js::json::to_value(&this.runtime_change(&params)?)
                            }
                            RuntimeMaintenanceRequest::RuntimeDrainParams(params) => {
                                orrery_js::json::to_value(&this.drain_change(&params).await?)
                            }
                        },
                    )
                }
            });
            result.insert(MAINTENANCE_RUNTIME_METHOD.to_owned(), runtime_change);
        }
        result
    }
}

fn drain_proof(
    runtime: &RuntimeProof,
    outcome: RuntimeDrainResultOutcome,
    active: Vec<RuntimeActivityReason>,
) -> RuntimeDrainResult {
    RuntimeDrainResult {
        target: runtime.target.clone(),
        outcome,
        active,
        unfinished: Vec::new(),
        truncated: false,
    }
}
