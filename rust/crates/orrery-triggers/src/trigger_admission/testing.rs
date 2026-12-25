//! A daemon's admissions that a test scripts, and a binding enrolled in real stores to ask them as.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::guard::{Authorizer, AuthorizerOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{Json, Result, json};
use orrery_control::admission_retry::AdmissionAuthorities;
use orrery_model::FeedbackDispatchIntent;
use orrery_model::admission_retry::{RetryLookup, RetryOptions, RetryResult};
use orrery_model::submission::{DirectAdmissionAuthority, DirectAdmissionCommand, DirectAdmissionResult};

use super::{NewAdmission, TriggerAdmissions, TriggerAuthorities};
use crate::testing::lanes::{batch_for, intent_for, key_of};
use crate::trigger_principal::testing::Enrolled;

struct NoResources;

#[async_trait(?Send)]
impl ResourceResolver for NoResources {
    async fn run(&self, _: &str) -> Result<Option<RunFacts>> {
        Ok(None)
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        true
    }
}

/// The receipt of operation `op_1`, replayed.
pub fn resolved(result: Json) -> RetryResult<Json> {
    RetryResult::Resolved {
        operation_id: "op_1".to_owned(),
        replayed: true,
        result,
    }
}

pub fn accepted() -> Json {
    json!({ "state": "accepted", "admissionId": "adm_1", "runId": "run_1" })
}

/// An admission that was asked for.
pub struct Admitted {
    pub command: DirectAdmissionCommand,
    pub key: Option<String>,
    pub authority: Rc<dyn DirectAdmissionAuthority>,
}

/// Each call is recorded, and answered by the next scripted answer or else like this: an admission
/// authorizes its command and is accepted, nothing is under a key, a receipt that is reconciled is
/// accepted, and a fence holds. A lookup checks its authority first, as the real one does.
#[derive(Default)]
pub struct FakeAdmissions {
    pub admitted: RefCell<Vec<Admitted>>,
    pub admits: RefCell<VecDeque<Result<RetryResult<DirectAdmissionResult>>>>,
    /// Runs once, after an admission began and before it authorizes.
    pub admitting: RefCell<Option<Box<dyn FnOnce()>>>,
    pub found: RefCell<Vec<(String, Rc<dyn AdmissionAuthorities>)>>,
    pub finds: RefCell<VecDeque<Result<RetryLookup<Json>>>>,
    pub reconciled: RefCell<Vec<(String, Rc<dyn AdmissionAuthorities>)>>,
    /// Whether the last receipt was reconciled within a maintenance fence.
    pub guarded: Cell<bool>,
    pub fenced: RefCell<Vec<(String, String, Rc<dyn AdmissionAuthorities>)>>,
    pub fences: RefCell<VecDeque<RetryResult<Json>>>,
}

impl FakeAdmissions {
    /// The next lookup finds the receipt `result`.
    pub fn finds_once(&self, result: Json) {
        let receipt = RetryLookup::Found(resolved(result));
        self.finds.borrow_mut().push_back(Ok(receipt));
    }
}

#[async_trait(?Send)]
impl TriggerAdmissions for FakeAdmissions {
    async fn admit_retry(
        &self,
        command: &DirectAdmissionCommand,
        retry: RetryOptions,
        authority: Rc<dyn DirectAdmissionAuthority>,
    ) -> Result<RetryResult<DirectAdmissionResult>> {
        self.admitted.borrow_mut().push(Admitted {
            command: command.clone(),
            key: retry.idempotency_key,
            authority: authority.clone(),
        });
        let scripted = self.admits.borrow_mut().pop_front();
        if let Some(scripted) = scripted {
            return scripted;
        }
        let admitting = self.admitting.take();
        if let Some(admitting) = admitting {
            admitting();
        }
        authority.authorize(command).await?;
        Ok(RetryResult::Resolved {
            operation_id: "op_1".to_owned(),
            replayed: false,
            result: DirectAdmissionResult::Accepted {
                admission_id: "adm_1".to_owned(),
                run_id: "run_1".to_owned(),
            },
        })
    }

    async fn find(
        &self,
        idempotency_key: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>> {
        let call = (idempotency_key.to_owned(), authorities.clone());
        self.found.borrow_mut().push(call);
        authorities.check().await?;
        let scripted = self.finds.borrow_mut().pop_front();
        scripted.unwrap_or(Ok(RetryLookup::Absent))
    }

    async fn reconcile(
        &self,
        operation_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
        new_admission: NewAdmission,
    ) -> Result<RetryResult<Json>> {
        self.guarded.set(new_admission().is_err());
        let call = (operation_id.to_owned(), authorities);
        self.reconciled.borrow_mut().push(call);
        Ok(resolved(accepted()))
    }

    async fn fence(
        &self,
        idempotency_key: &str,
        workflow_id: &str,
        authorities: Rc<dyn AdmissionAuthorities>,
    ) -> Result<RetryLookup<Json>> {
        let call = (idempotency_key.to_owned(), workflow_id.to_owned(), authorities);
        self.fenced.borrow_mut().push(call);
        let scripted = self.fences.borrow_mut().pop_front();
        let fenced = || resolved(json!({ "state": "fenced", "admissionId": "fence_op_1" }));
        Ok(RetryLookup::Found(scripted.unwrap_or_else(fenced)))
    }
}

/// `enrolled`'s authority, in the workspace `ws_1`.
pub fn authorities(enrolled: &Enrolled) -> TriggerAuthorities {
    let options = AuthorizerOptions::new(Rc::new(NoResources), OwnershipStore::in_memory());
    TriggerAuthorities {
        workspace_id: "ws_1".to_owned(),
        credentials: enrolled.credentials.clone(),
        bindings: enrolled.bindings.clone(),
        authorizer: Authorizer::new(options),
    }
}

/// The intent of pull request 42's first batch.
pub fn intent() -> FeedbackDispatchIntent {
    intent_for(&batch_for(&key_of(42)))
}
