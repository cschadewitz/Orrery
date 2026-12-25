//! Who a run in this daemon executes for, from packages/daemon/src/execution-runtime.ts. The callbacks
//! belong to the run's owner and keep the original run's current execution authority.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_admission::admission_execution::{
    AdmissionExecutionBinding, AdmissionExecutionBindingKind, AdmissionExecutionPolicy, AdmissionExecutionRuntime,
};
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, Principal, holds, workflow_allowed};
use orrery_base::{AbortSignal, ErrorCode, OrreryError, Result, Subscription, json};
use orrery_engine::orchestrator::Orchestrator;
use orrery_model::{MutationActor, OrreryEventPayload};
use orrery_protocol::RuntimeActivityReason;
use orrery_run::live_input::{
    Execute, ExecutionActivity, ExecutionResumeAuthority, ExecutionResumeOrigin, LiveExecution, LiveHumanInput,
};
use orrery_run::model::RunState;
use orrery_run::orchestrator::OrchestratorControl;
use orrery_store::{EventRange, Stores, execution_events};

use crate::control::is_finished;
use crate::live_input_authority::LiveExecutionAuthorities;
use crate::request_submission::ResumeAuthority;
use crate::runtime_activity::RuntimeActivity;

fn unavailable(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

fn resume_required() -> OrreryError {
    unavailable("execution authority expired; resume explicitly with the original principal's current launch authority")
        .with_details(json!({ "executionResumeRequired": true }))
}

fn same_actor(a: &MutationActor, principal_id: &str, credential_id: Option<&str>) -> bool {
    a.principal_id == principal_id && a.credential_id.as_deref() == credential_id
}

fn same_origin(a: &ExecutionResumeOrigin, b: &ExecutionResumeOrigin) -> bool {
    a.root_id == b.root_id
        && a.workflow_id == b.workflow_id
        && a.request == b.request
        && same_actor(&a.actor, &b.actor.principal_id, b.actor.credential_id.as_deref())
}

/// The runs that are attached here, and what says whether each may still execute.
struct Attached {
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    origins: RefCell<IndexMap<String, Rc<ExecutionResumeOrigin>>>,
}

impl Attached {
    fn origin(&self, run_id: &str) -> Option<Rc<ExecutionResumeOrigin>> {
        self.origins.borrow().get(run_id).cloned()
    }

    /// The actor's principal as it is now, while it may still execute what `origin` started.
    fn current_principal(&self, origin: &ExecutionResumeOrigin, actor: &MutationActor) -> Result<Option<Principal>> {
        let Some(credential_id) = actor.credential_id.as_deref().filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        if self.ownership.owner(&origin.root_id)?.as_deref() != Some(&*actor.principal_id) {
            return Ok(None);
        }
        Ok(self.credentials.current(credential_id).ok().filter(|principal| {
            principal.id == actor.principal_id
                && holds(principal, Permission::RunsStart)
                && (!origin.request || holds(principal, Permission::PlanWrite))
                && workflow_allowed(&principal.scope, &origin.workflow_id)
        }))
    }

    fn is_current(&self, origin: &ExecutionResumeOrigin, actor: &MutationActor) -> Result<bool> {
        Ok(self.current_principal(origin, actor)?.is_some())
    }
}

/// The authority a person resumed a root with.
struct Renewal {
    origin: Rc<ExecutionResumeOrigin>,
    authority: Rc<dyn ExecutionResumeAuthority>,
}

/// Holds a root for one resume, until it is dropped.
struct Renewing<'a> {
    roots: &'a RefCell<HashSet<String>>,
    root_id: &'a str,
}

impl<'a> Renewing<'a> {
    fn hold(roots: &'a RefCell<HashSet<String>>, root_id: &'a str) -> Self {
        roots.borrow_mut().insert(root_id.to_owned());
        Renewing { roots, root_id }
    }
}

impl Drop for Renewing<'_> {
    fn drop(&mut self) {
        self.roots.borrow_mut().remove(self.root_id);
    }
}

/// The orchestrator whose runs a runtime executes. It alone knows what it still drives.
pub trait RuntimeOrchestrator: OrchestratorControl {
    /// The runs that are driven here.
    fn attached_execution_count(&self) -> usize;
    /// The leases that are renewed here. One whose keeper gave up on a renewal counts until that
    /// renewal has settled.
    fn lease_activity_count(&self) -> usize;
}

impl RuntimeOrchestrator for Orchestrator {
    fn attached_execution_count(&self) -> usize {
        Orchestrator::attached_execution_count(self)
    }

    fn lease_activity_count(&self) -> usize {
        Orchestrator::lease_activity_count(self)
    }
}

#[derive(Clone)]
pub struct ExecutionRuntimeOptions {
    pub instance_id: String,
    pub workspace_id: Option<String>,
    pub orchestrator: Rc<dyn RuntimeOrchestrator>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub revalidate_ms: Option<f64>,
}

/// `daemonExecutionRuntime`: the orchestrator's live input in a daemon that authenticates its callers.
pub struct DaemonExecutionRuntime {
    port: Rc<LiveHumanInput>,
    activity: RuntimeActivity,
    /// `activity`, as the orchestrator and the port hold it.
    execution_activity: Rc<dyn ExecutionActivity>,
    /// The orchestrator holds this runtime as its live input, so the runtime does not hold it.
    orchestrator: Weak<dyn RuntimeOrchestrator>,
    stores: Rc<Stores>,
    workspace_id: Option<String>,
    attached: Rc<Attached>,
    authorities: LiveExecutionAuthorities,
    renewed: RefCell<HashMap<String, Rc<Renewal>>>,
    renewing: RefCell<HashSet<String>>,
    closed: Cell<bool>,
}

impl DaemonExecutionRuntime {
    pub fn new(options: ExecutionRuntimeOptions) -> Result<Self> {
        let port = LiveHumanInput::new(&options.instance_id)?;
        let activity = RuntimeActivity::new();
        let execution_activity: Rc<dyn ExecutionActivity> = Rc::new(activity.clone());
        port.set_runtime_activity(execution_activity.clone());
        let attached = Rc::new(Attached {
            credentials: options.credentials,
            ownership: options.ownership,
            origins: RefCell::default(),
        });
        let bound = attached.clone();
        let is_current = move |actor: &MutationActor, run_id: &str| match bound.origin(run_id) {
            Some(origin) => bound.is_current(&origin, actor),
            None => Ok(false),
        };
        Ok(DaemonExecutionRuntime {
            port: Rc::new(port),
            activity,
            execution_activity,
            stores: options.orchestrator.stores().clone(),
            orchestrator: Rc::downgrade(&options.orchestrator),
            workspace_id: options.workspace_id,
            attached,
            authorities: LiveExecutionAuthorities::new(is_current, options.revalidate_ms)?,
            renewed: RefCell::default(),
            renewing: RefCell::default(),
            closed: Cell::new(false),
        })
    }

    pub fn activity(&self) -> &RuntimeActivity {
        &self.activity
    }

    /// What the orchestrator's own `runtime_activity` has to be: the proof that the daemon is idle asks
    /// for this very object.
    pub fn execution_activity(&self) -> &Rc<dyn ExecutionActivity> {
        &self.execution_activity
    }

    pub fn orchestrator(&self) -> Option<Rc<dyn RuntimeOrchestrator>> {
        self.orchestrator.upgrade()
    }

    pub fn workspace_id(&self) -> Option<&str> {
        self.workspace_id.as_deref()
    }

    pub fn matches_authentication(&self, credentials: &Rc<CredentialStore>, ownership: &OwnershipStore) -> bool {
        Rc::ptr_eq(credentials, &self.attached.credentials) && ownership.is_same(&self.attached.ownership)
    }

    pub fn available(&self) -> bool {
        !self.closed.get() && self.port.available()
    }

    pub fn origin_count(&self) -> usize {
        self.attached.origins.borrow().len() + self.renewing.borrow().len()
    }

    fn enter(&self) -> Result<Subscription> {
        self.activity.enter(RuntimeActivityReason::Renewal, false)
    }

    /// The authenticated root this run descends from, or none for work that no credential started.
    async fn origin_of(&self, run_id: &str) -> Result<Option<Rc<ExecutionResumeOrigin>>> {
        let mut seen = HashSet::new();
        let mut id = run_id.to_owned();
        loop {
            if !seen.insert(id.clone()) {
                return Err(unavailable("execution lineage is unavailable"));
            }
            let first = EventRange {
                limit: Some(1),
                ..EventRange::default()
            };
            let public = self.stores.events.read_range(&id, first).await?;
            let Some(OrreryEventPayload::RunCreated(created)) = public.first().map(|event| &event.payload) else {
                return Err(unavailable("execution origin is unavailable"));
            };
            if public.first().is_none_or(|event| event.execution_payload_ref.is_none()) {
                // Unsealed public metadata is never execution authority, even if a marker was
                // removed. Legacy actorless work remains recoverable without a live callback.
                let protected = self.stores.execution.get_inputs(&id).await?;
                if protected.is_some() || created.execution_inputs_stored {
                    return Err(unavailable("authenticated execution origin is unavailable"));
                }
                return Ok(None);
            }
            let restored = execution_events(public, &*self.stores.execution).await?;
            let Some(OrreryEventPayload::RunCreated(created)) = restored.into_iter().next().map(|event| event.payload)
            else {
                return Err(unavailable("execution origin is unavailable"));
            };
            if let Some(parent) = created.parent_run_id.filter(|parent| !parent.is_empty()) {
                id = parent;
                continue;
            }
            let authenticated = |actor: &MutationActor| actor.credential_id.as_ref().is_some_and(|id| !id.is_empty());
            return Ok(created.actor.filter(authenticated).map(|actor| {
                Rc::new(ExecutionResumeOrigin {
                    root_id: id,
                    actor,
                    workflow_id: created.workflow_id,
                    request: created.request_admission_id.is_some(),
                })
            }));
        }
    }

    /// Never replace the authority of an attached interpreter or its old callbacks.
    fn refuse_if_attached(&self, root_id: &str) -> Result<()> {
        let origins = self.attached.origins.borrow();
        if self.renewing.borrow().contains(root_id) || origins.values().any(|origin| origin.root_id == root_id) {
            return Err(OrreryError::new(ErrorCode::RunLeased, "execution is already attached"));
        }
        Ok(())
    }

    fn renewal(&self, root_id: &str) -> Option<Rc<Renewal>> {
        self.renewed.borrow().get(root_id).cloned()
    }

    /// What a resume must bind before it executes: nothing while the run's own authority is current.
    async fn resume_binding(&self, run_id: &str, authority: ResumeAuthority) -> Result<Option<Rc<Renewal>>> {
        let Some(origin) = self.origin_of(run_id).await? else {
            return Ok(None);
        };
        let prior = self.renewal(&origin.root_id);
        if prior.as_ref().is_some_and(|prior| !same_origin(&origin, &prior.origin)) {
            return Err(resume_required());
        }
        let actor = prior.as_ref().map_or(&origin.actor, |prior| prior.authority.actor());
        if self.attached.is_current(&origin, actor)? {
            return Ok(None);
        }
        let authority = authority
            .filter(|authority| authority.actor().principal_id == origin.actor.principal_id)
            .ok_or_else(resume_required)?;
        self.refuse_if_attached(&origin.root_id)?;
        authority.authorize(&origin).await?;
        let current = self.attached.current_principal(&origin, authority.actor())?;
        if !current.is_some_and(|principal| holds(&principal, Permission::RunsControl)) {
            return Err(resume_required());
        }
        self.refuse_if_attached(&origin.root_id)?;
        Ok(Some(Rc::new(Renewal { origin, authority })))
    }

    /// Whether the admitted actor is the one attached to this run, and may still execute it.
    fn may_attach(&self, binding: &AdmissionExecutionBinding, origin: Option<&ExecutionResumeOrigin>) -> bool {
        let Some(origin) = origin else { return false };
        let actor = &binding.actor;
        let exact = self.workspace_id.as_ref() == Some(&binding.workspace_id)
            && origin.root_id == binding.run_id
            && origin.workflow_id == binding.workflow.id
            && origin.request == (binding.kind == AdmissionExecutionBindingKind::Request)
            && same_actor(&origin.actor, &actor.principal_id, actor.credential_id.as_deref());
        exact
            && self.authorities.allows_current(&binding.run_id, |bound| {
                bound.principal_id == actor.principal_id && self.attached.is_current(origin, bound).unwrap_or(false)
            })
    }

    /// Protected revision delivery rechecks the attached execution actor at every boundary.
    pub async fn authorize_execution(&self, run_id: &str) -> Result<()> {
        if self.closed.get() {
            return Err(resume_required());
        }
        let _activity = self.enter()?;
        let needed = [Permission::RunsRead, Permission::InputsAnswer, Permission::RunsControl];
        let allowed = self.attached.origin(run_id).is_some_and(|origin| {
            self.authorities.allows_current(run_id, |actor| {
                let current = self.attached.current_principal(&origin, actor).ok().flatten();
                current.is_some_and(|principal| needed.into_iter().all(|permission| holds(&principal, permission)))
            })
        });
        if allowed { Ok(()) } else { Err(resume_required()) }
    }

    /// Read-only preflight for asynchronous recovery; attachment rechecks before execution.
    pub async fn check_resume_authority(&self, run_id: &str, authority: ResumeAuthority) -> Result<()> {
        let _activity = self.enter()?;
        self.resume_binding(run_id, authority).await.map(drop)
    }

    pub fn close(&self) {
        self.closed.set(true);
        self.activity.close();
        self.authorities.close();
        self.port.close();
        self.attached.origins.borrow_mut().clear();
        self.renewed.borrow_mut().clear();
        self.renewing.borrow_mut().clear();
    }
}

#[async_trait(?Send)]
impl AdmissionExecutionRuntime for DaemonExecutionRuntime {
    /// First attachment is checked with the actor actually bound under the run lease.
    async fn authorize(&self, policy: &AdmissionExecutionPolicy) -> Result<()> {
        if self.closed.get() {
            return Err(resume_required());
        }
        let _activity = self.enter()?;
        let binding = &policy.binding;
        let origin = self.attached.origin(&binding.run_id);
        if !self.may_attach(binding, origin.as_deref()) {
            return Err(resume_required());
        }
        let ownership = &self.attached.ownership;
        ownership.verify(&binding.run_id, &binding.actor.principal_id).await?;
        if !self.may_attach(binding, origin.as_deref()) {
            return Err(resume_required());
        }
        Ok(())
    }
}

#[async_trait(?Send)]
impl LiveExecution for DaemonExecutionRuntime {
    fn port(&self) -> &Rc<LiveHumanInput> {
        &self.port
    }

    fn execution_signal(&self, run_id: &str) -> AbortSignal {
        if self.attached.origin(run_id).is_none() {
            return AbortSignal::aborted_with("no verified execution authority");
        }
        self.authorities
            .signal_for(run_id)
            .unwrap_or_else(AbortSignal::aborted_with)
    }

    async fn prepare_execution(&self, run_id: &str) -> Result<()> {
        let _activity = self.enter()?;
        let Some(origin) = self.origin_of(run_id).await? else {
            return Ok(());
        };
        let renewal = self.renewal(&origin.root_id);
        let actor = renewal
            .as_ref()
            .map_or(&origin.actor, |renewal| renewal.authority.actor());
        // Revocation while awaiting the lease still means explicit execution recovery,
        // including when a durable gate answer has already been recorded.
        let check = || match self.attached.is_current(&origin, actor)? {
            true => Ok(()),
            false => Err(resume_required()),
        };
        check()?;
        if let Some(renewal) = &renewal {
            if !same_origin(&origin, &renewal.origin) {
                return Err(resume_required());
            }
            if let Err(error) = renewal.authority.authorize(&origin).await {
                check()?;
                return Err(error);
            }
        }
        check()?;
        let mut origins = self.attached.origins.borrow_mut();
        origins.insert(run_id.to_owned(), origin.clone());
        drop(origins);
        self.authorities.bind(run_id, actor)
    }

    fn release_execution(&self, run_id: &str) {
        self.authorities.forget(run_id);
        self.attached.origins.borrow_mut().shift_remove(run_id);
    }

    async fn with_resume_authority(
        &self,
        run_id: &str,
        authority: ResumeAuthority,
        operation: Execute<'_>,
    ) -> Result<RunState> {
        let _activity = self.enter()?;
        let Some(binding) = self.resume_binding(run_id, authority).await? else {
            return operation().await;
        };
        let root_id = &binding.origin.root_id;
        // Preflight does not reserve anything. Recheck after its asynchronous return so
        // concurrent attachments cannot replace each other's verified authority.
        self.refuse_if_attached(root_id)?;
        let prior = self.renewal(root_id);
        let _renewing = Renewing::hold(&self.renewing, root_id);
        self.renewed.borrow_mut().insert(root_id.clone(), binding.clone());
        let result = operation().await;
        let mut renewed = self.renewed.borrow_mut();
        match &result {
            Ok(state) if is_finished(state) => {
                renewed.remove(root_id);
            }
            Ok(_) => {}
            Err(_) if renewed.get(root_id).is_some_and(|own| Rc::ptr_eq(own, &binding)) => {
                match prior {
                    Some(prior) => renewed.insert(root_id.clone(), prior),
                    None => renewed.remove(root_id),
                };
            }
            Err(_) => {}
        }
        result
    }
}
