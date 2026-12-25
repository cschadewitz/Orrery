//! What several of these tests need.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, Principal};
use orrery_auth::resources::{ResourceResolver, RunFacts, RunRoot};
use orrery_auth::secret_use::{CredentialAuthority, RunOwnerAuthority};
use orrery_base::{Clock, Json, OrreryError, Result, json};
use orrery_js::json::to_value;

/// Runs a test the way the daemon runs everything: on one thread, inside a `LocalSet`.
pub fn run<T>(test: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, test)
}

/// Nothing to find.
pub struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _run_id: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        false
    }
}

/// The wire code of a refusal.
pub fn code(error: &OrreryError) -> String {
    match orrery_protocol::ProtocolFault::of(error) {
        Some(fault) => fault.code.as_str().to_owned(),
        None => error.code().as_str().to_owned(),
    }
}

/// Why each record of the audit log was written.
pub fn reasons(audit: &Rc<MemoryAuditSink>) -> Vec<String> {
    let records = audit.records.borrow();
    records
        .iter()
        .map(|record| record.reason.clone().unwrap_or_default())
        .collect()
}

/// The audit log's records in full, but for when each was made.
pub fn records(audit: &MemoryAuditSink) -> Vec<Json> {
    let records = audit.records.borrow();
    let without_time = |record| {
        let mut record = to_value(record);
        let at = record.as_object_mut().unwrap().shift_remove("at");
        assert!(orrery_js::date::parse(at.unwrap().as_str().unwrap()).is_some());
        record
    };
    records.iter().map(without_time).collect()
}

/// An Orrery error in full: its code, its message and its details.
#[track_caller]
pub fn refusal<T>(refused: Result<T>) -> Json {
    let Err(error) = refused else {
        panic!("this was not refused")
    };
    assert!(error.is_orrery(), "{error:?}");
    json!({ "code": error.code().as_str(), "message": error.message(), "details": error.details() })
}

/// The runs `root`, `child` under it, and `orphan`, all of this workflow.
pub struct Runs(pub &'static str);

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let (workflow_id, parent_run_id) = match run_id {
            "root" | "orphan" => (self.0.to_owned(), None),
            "child" => (format!("{}::n", self.0), Some("root".to_owned())),
            _ => return Ok(None),
        };
        Ok(Some(RunFacts {
            workflow_id,
            parent_run_id,
            ..RunFacts::default()
        }))
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _artifact_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _workflow_id: &str) -> bool {
        true
    }
}

/// What the daemon decides from in token mode, over [`Runs`]: credentials and ownership, and the log.
pub struct TokenMode {
    pub credentials: Rc<CredentialStore>,
    pub ownership: OwnershipStore,
    pub audit: Rc<MemoryAuditSink>,
    pub authority: Rc<CredentialAuthority>,
}

impl TokenMode {
    pub fn new(workflow: &'static str, clock: Rc<dyn Clock>) -> Self {
        Self::owned_in(OwnershipStore::in_memory(), workflow, clock)
    }

    pub fn owned_in(ownership: OwnershipStore, workflow: &'static str, clock: Rc<dyn Clock>) -> Self {
        let credentials = Rc::new(CredentialStore::with(None, clock).unwrap());
        TokenMode {
            authority: CredentialAuthority::new(Rc::new(Runs(workflow)), ownership.clone(), credentials.clone()),
            credentials,
            ownership,
            audit: Rc::default(),
        }
    }

    /// Issues a preset's credential.
    pub async fn preset(&self, principal: &str, preset: PresetName) -> String {
        let options = IssueOptions {
            principal: principal.to_owned(),
            preset: Some(preset),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap().credential.id
    }
}

/// `ci-bot` with a client's grants and scope, and one permission more.
pub fn ci_bot(permission: Permission) -> IssueOptions {
    let mut permissions = PresetName::Client.permissions();
    permissions.push(permission);
    IssueOptions {
        principal: "ci-bot".to_owned(),
        permissions: Some(permissions),
        scope: Some(PresetName::Client.scope()),
        ..IssueOptions::default()
    }
}

/// An authority that the test answers for: every run is its own root.
pub struct Told {
    /// The workflow of every root. `None`: no root can be found.
    pub workflow_id: Option<&'static str>,
    pub owner: Option<&'static str>,
    /// Whether that ownership can be verified as durable.
    pub verified: bool,
    /// Whether the record names the owner durably at this moment.
    pub durable_now: Cell<bool>,
    pub principals: Box<dyn Fn(&str) -> Vec<Principal>>,
}

impl Told {
    /// Every run is of the workflow `w` and durably owned by `owner`.
    pub fn owned_by(owner: &'static str, principals: impl Fn(&str) -> Vec<Principal> + 'static) -> Self {
        Told {
            workflow_id: Some("w"),
            owner: Some(owner),
            verified: true,
            durable_now: Cell::new(true),
            principals: Box::new(principals),
        }
    }
}

#[async_trait(?Send)]
impl RunOwnerAuthority for Told {
    async fn root(&self, run_id: &str) -> Result<Option<RunRoot>> {
        Ok(self.workflow_id.map(|workflow_id| RunRoot {
            root_run_id: run_id.to_owned(),
            workflow_id: workflow_id.to_owned(),
            started_by: None,
            audience_run_id: None,
        }))
    }
    fn owner(&self, _root_run_id: &str) -> Result<Option<String>> {
        Ok(self.owner.map(str::to_owned))
    }
    async fn verify_owner(&self, _root_run_id: &str, _principal_id: &str) -> Result<()> {
        match self.verified {
            true => Ok(()),
            false => Err(OrreryError::plain("pending")),
        }
    }
    fn principals(&self, principal_id: &str) -> Vec<Principal> {
        (self.principals)(principal_id)
    }
    fn owner_now(&self, _root_run_id: &str, principal_id: &str) -> bool {
        self.durable_now.get() && self.owner == Some(principal_id)
    }
}
