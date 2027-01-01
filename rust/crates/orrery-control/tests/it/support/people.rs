//! Who acts: credentials and run ownership on disk, and the authorities a server makes of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, Expiry, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{
    Grant, Permission, PresetName, Principal, PrincipalKind, ResourceScope, RunScope, local_principal,
};
use orrery_base::clock::{Clock, system_clock};
use orrery_base::{Json, OrreryError, Result, Work, json};
use orrery_model::{MutationActor, OrreryEvent};
use orrery_run::live_input::*;
use orrery_run::model::EventDraft;
use orrery_testkit::TempWorkspace;

use super::seam::Seam;

pub fn actor(principal: &str, credential: &str) -> MutationActor {
    MutationActor {
        credential_id: Some(credential.to_owned()),
        ..MutationActor::new(principal.to_owned())
    }
}

/// The actor a credential acts as.
pub fn actor_of(issued: &Issued) -> MutationActor {
    actor(&issued.credential.principal, &issued.credential.id)
}

/// `{ workflows, runs }`; `*` is every workflow.
pub fn scope(workflow: &str, runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: match workflow {
            "*" => Grant::All,
            named => Grant::Only(vec![named.to_owned()]),
        },
        runs,
        plans: None,
    }
}

pub fn preset(principal: &str, preset: PresetName) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        preset: Some(preset),
        ..IssueOptions::default()
    }
}

pub fn granted(principal: &str, permissions: &[Permission], scope: ResourceScope) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(scope),
        ..IssueOptions::default()
    }
}

/// A credential's principal, as far as a check of its permissions reads it.
pub fn principal(id: &str, credential: Option<&str>, permissions: &[Permission], scope: ResourceScope) -> Principal {
    Principal {
        id: id.to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: credential.map(str::to_owned),
        permissions: permissions.iter().copied().collect(),
        scope,
        secrets: None,
        capabilities: None,
        disclosures: None,
        ..local_principal()
    }
}

pub struct People {
    pub dir: Rc<TempWorkspace>,
    pub credentials: Rc<CredentialStore>,
    pub ownership: Rc<OwnershipStore>,
}

impl People {
    pub fn new() -> Self {
        Self::at(system_clock())
    }

    pub fn at(clock: Rc<dyn Clock>) -> Self {
        Self::of(Rc::new(TempWorkspace::new()), clock)
    }

    /// The same people as another daemon reads them from disk.
    pub fn again(&self) -> Self {
        Self::of(self.dir.clone(), system_clock())
    }

    fn of(dir: Rc<TempWorkspace>, clock: Rc<dyn Clock>) -> Self {
        People {
            credentials: Rc::new(CredentialStore::with(Some(dir.join("credentials.json")), clock).unwrap()),
            ownership: Rc::new(OwnershipStore::open(dir.join("ownership.json")).unwrap()),
            dir,
        }
    }

    pub async fn issue(&self, options: IssueOptions) -> Issued {
        self.credentials.issue(options).await.unwrap()
    }

    pub async fn revoke(&self, issued: &Issued) {
        assert!(self.credentials.revoke(&issued.credential.id).await.unwrap());
    }

    pub async fn rotate(&self, issued: &Issued) -> Issued {
        let id = &issued.credential.id;
        self.credentials.rotate(id, Expiry::default()).await.unwrap()
    }

    pub fn current(&self, credential_id: &str) -> Principal {
        self.credentials.current(credential_id).unwrap()
    }

    /// Write down who owns a run, and wait until it is on disk.
    pub async fn own(&self, run_id: &str, principal: &str) {
        self.ownership.record(run_id, principal).unwrap();
        self.ownership.flush(run_id).await.unwrap();
    }

    /// Change a credential's record as another process would: the next check reads the file again.
    pub fn amend(&self, credential_id: &str, changes: Json) {
        let mut file = orrery_js::json::parse(&self.dir.read("credentials.json")).unwrap();
        let records = file["credentials"].as_array_mut().unwrap();
        let record = records.iter_mut().find(|record| record["id"] == json!(credential_id));
        let record = record.expect("the credential's record").as_object_mut().unwrap();
        record.extend(changes.as_object().unwrap().clone());
        self.dir.write("credentials.json", &orrery_js::json::stringify(&file));
    }
}

/// Who resumes a run. `authorize` passes unless the seam says otherwise.
pub struct Resumer {
    pub actor: MutationActor,
    pub authorize: Seam<ExecutionResumeOrigin, ()>,
}

impl Resumer {
    pub fn new(actor: MutationActor) -> Rc<Self> {
        let authorize = Seam::default();
        Rc::new(Resumer { actor, authorize })
    }
}

#[async_trait(?Send)]
impl ExecutionResumeAuthority for Resumer {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, origin: &ExecutionResumeOrigin) -> Result<()> {
        self.authorize.call(origin.clone(), async { Ok(()) }).await
    }
}

/// Who answers a live question. `authorize` passes unless the seam says otherwise.
pub struct Responder {
    pub actor: MutationActor,
    pub authorize: Seam<(LiveDecisionTarget, bool), ()>,
}

impl Responder {
    pub fn new(actor: MutationActor) -> Rc<Self> {
        let authorize = Seam::default();
        Rc::new(Responder { actor, authorize })
    }
}

#[async_trait(?Send)]
impl LiveAnswerAuthority for Responder {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, target: &LiveDecisionTarget, standing: bool) -> Result<()> {
        self.authorize.call((target.clone(), standing), async { Ok(()) }).await
    }
}

/// The run that owns a live question: keeps what is emitted through it.
#[derive(Default)]
pub struct Owner {
    pub emitted: RefCell<Vec<EventDraft>>,
    pub entered: Cell<usize>,
    /// What an emit fails with.
    pub fails: RefCell<Option<OrreryError>>,
}

#[async_trait(?Send)]
impl LiveInputOwner for Owner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        self.entered.set(self.entered.get() + 1);
        operation().await
    }
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        if let Some(error) = self.fails.borrow().clone() {
            return Err(error);
        }
        self.emitted.borrow_mut().push(event.clone());
        let event = json!({
            "id": "event", "seq": 0, "runId": "run", "at": "2026-01-01T00:00:00.000Z",
            "type": "run.started", "payload": {},
        });
        Ok(orrery_js::json::from_value(event).unwrap())
    }
}
