//! Shared registered-operation retry facility, from packages/engine/src/admission-retry.ts. No
//! callback or operation name is accepted from the wire.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{
    CompactedRetryClaim, ErrorCode, Json, JsonObject, OrreryError, Result, RetryExpiredDetails, carry, finish,
    retry_expired,
};
use orrery_core::{canonical_json, canonical_json_unbounded};
use orrery_js::{json, string};
use orrery_model::admission_retry::{
    FreshValidation, RetryAuthority, RetryClaimStore, RetryClaims, RetryContext, RetryFaults, RetryLookup,
    RetryOperation, RetryOperationKind, RetryOptions, RetryPhase, RetryRecord, RetryResult, RetryScope, RetryTombstone,
};

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Retry operation is unavailable")
}

/// What an operation checks about its own claims beyond the caller's authority. Each check may be
/// left out.
#[async_trait(?Send)]
pub trait RetryClaimChecks {
    /// Rechecks a retained claim's authority. With `compacted` (#399) it is given a tombstone's
    /// command fields and binding ids instead of the claim, and must refuse when it cannot
    /// establish the claim's scope from them.
    async fn authorize_claim(&self, _command: Json, _binding: Option<JsonObject>, _compacted: bool) -> Result<()> {
        Ok(())
    }

    /// Checks an accepted receipt against the record it speaks for, before it is given out.
    async fn verify_accepted(
        &self,
        _command: Json,
        _binding: Option<JsonObject>,
        _result: Json,
        _operation_id: &str,
    ) -> Result<()> {
        Ok(())
    }
}

struct NoChecks;

impl RetryClaimChecks for NoChecks {}

#[derive(Clone)]
struct Registered {
    instance: Rc<dyn RetryOperation>,
    checks: Rc<dyn RetryClaimChecks>,
}

impl Registered {
    async fn verify(&self, record: &RetryRecord) -> Result<()> {
        self.checks
            .verify_accepted(
                record.command.clone(),
                record.binding.clone(),
                record.result.clone().unwrap_or_default(),
                &record.operation_id,
            )
            .await
    }
}

pub struct RegisteredRetryClaims {
    operations: RefCell<HashMap<RetryOperationKind, Registered>>,
    store: Rc<dyn RetryClaimStore>,
    faults: Rc<dyn RetryFaults>,
}

impl RegisteredRetryClaims {
    pub fn new(store: Rc<dyn RetryClaimStore>, faults: Rc<dyn RetryFaults>) -> Self {
        RegisteredRetryClaims {
            operations: RefCell::default(),
            store,
            faults,
        }
    }

    /// Register the one instance of an operation kind. `execute` takes only that instance.
    pub fn register(
        &self,
        operation: Rc<dyn RetryOperation>,
        checks: Option<Rc<dyn RetryClaimChecks>>,
    ) -> Result<Rc<dyn RetryOperation>> {
        let kind = operation.kind();
        let mut operations = self.operations.borrow_mut();
        if operations.contains_key(&kind) {
            return Err(OrreryError::new(
                ErrorCode::ConfigInvalid,
                "Retry operation is already registered",
            ));
        }
        let registered = Registered {
            instance: operation.clone(),
            checks: checks.unwrap_or_else(|| Rc::new(NoChecks)),
        };
        operations.insert(kind, registered);
        Ok(operation)
    }

    fn registered(&self, kind: RetryOperationKind) -> Option<Registered> {
        self.operations.borrow().get(&kind).cloned()
    }

    pub async fn operation_kind(
        &self,
        operation_id: &str,
        principal_id: &str,
        workspace_id: &str,
    ) -> Result<RetryOperationKind> {
        let scope = match self.store.read(operation_id).await? {
            Some(record) => Some(record.scope),
            None => self.tombstone(operation_id).await?.map(|tomb| tomb.scope),
        };
        match scope {
            Some(scope)
                if scope.principal_id == principal_id
                    && scope.workspace_id == workspace_id
                    && self.registered(scope.kind).is_some() =>
            {
                Ok(scope.kind)
            }
            _ => Err(unavailable()),
        }
    }

    async fn tombstone(&self, operation_id: &str) -> Result<Option<RetryTombstone>> {
        match self.store.tombstones() {
            Some(tombstones) => tombstones.tombstone(operation_id).await,
            None => Ok(None),
        }
    }

    /// Settle a store call that may reach a compacted claim (#399 part 3). The store signals the
    /// tombstone without answering; the caller is authorized for it as for a retained claim
    /// (`owned_tombstone`), and only then learns that the key expired, or, for a different command,
    /// that it conflicts.
    async fn compacted_for<T>(&self, authority: &dyn RetryAuthority, answer: Result<T>) -> Result<T> {
        let error = match answer {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let Some(compacted) = error.downcast_ref::<CompactedRetryClaim>() else {
            return Err(error);
        };
        let tomb = self.owned_tombstone(&compacted.operation_id, authority).await?;
        if compacted.matches == Some(false) {
            return Err(self.faults.conflict());
        }
        Err(expired(tomb))
    }

    /// A compacted claim's tombstone, after the scope and grant checks a retained claim gets: the
    /// caller's authority on the command fields the tombstone kept, then the operation's own
    /// authorizer on those and the binding's ids (which must establish the claim's scope).
    async fn owned_tombstone(&self, operation_id: &str, authority: &dyn RetryAuthority) -> Result<RetryTombstone> {
        let tomb = self.tombstone(operation_id).await?.ok_or_else(unavailable)?;
        if !owns(authority, &tomb.scope) {
            return Err(unavailable());
        }
        let registered = self.registered(tomb.scope.kind).ok_or_else(unavailable)?;
        let grants = json::to_value(&tomb.grants);
        authority.authorize(&grants).await?;
        registered
            .checks
            .authorize_claim(grants, Some(tomb.binding.clone()), true)
            .await?;
        Ok(tomb)
    }

    /// The receipt an idempotency key already has for this principal, or `Absent`, without
    /// claiming anything (#883). `Absent` is a fact about this moment only: a submission still in
    /// flight may claim the key after it.
    pub async fn find(
        &self,
        kind: RetryOperationKind,
        key: &str,
        authority: &dyn RetryAuthority,
    ) -> Result<RetryLookup<Json>> {
        let (Some(_), Some(finder)) = (self.registered(kind), self.store.finder()) else {
            return Err(unavailable());
        };
        let scope = scope_of(authority, kind);
        let found = finder.find(&scope, key).await;
        match self.compacted_for(authority, found).await? {
            None => Ok(RetryLookup::Absent),
            Some(record) => Ok(RetryLookup::Found(self.inspect(&record.operation_id, authority).await?)),
        }
    }

    /// Trusted dispatcher chooses authority by the sealed kind; IDs never select callbacks.
    pub async fn inspect(&self, operation_id: &str, authority: &dyn RetryAuthority) -> Result<RetryResult<Json>> {
        let (record, registered) = self.owned(operation_id, authority).await?;
        if record.phase != RetryPhase::Accepted {
            return Ok(RetryResult::in_progress(operation_id));
        }
        registered.verify(&record).await?;
        Ok(RetryResult::Resolved {
            operation_id: operation_id.to_owned(),
            replayed: true,
            result: record.result.unwrap_or_default(),
        })
    }

    pub async fn reconcile(&self, operation_id: &str, authority: Rc<dyn RetryAuthority>) -> Result<RetryResult<Json>> {
        let (record, registered) = self.owned(operation_id, &*authority).await?;
        self.run(record, registered, authority, false, true).await
    }

    async fn owned(&self, operation_id: &str, authority: &dyn RetryAuthority) -> Result<(RetryRecord, Registered)> {
        // Adapter checks operation grants before lookup; an unowned/missing ID has one refusal.
        let Some(record) = self.store.read(operation_id).await? else {
            // A compacted claim (#399 part 3): the same checks as a retained one, on what the
            // tombstone kept, before the caller learns the claim's ids.
            return Err(expired(self.owned_tombstone(operation_id, authority).await?));
        };
        if !owns(authority, &record.scope) {
            return Err(unavailable());
        }
        let registered = self.registered(record.scope.kind).ok_or_else(unavailable)?;
        authority.authorize(&record.command).await?;
        registered
            .checks
            .authorize_claim(record.command.clone(), record.binding.clone(), false)
            .await?;
        Ok((record, registered))
    }

    async fn run(
        &self,
        initial: RetryRecord,
        operation: Registered,
        authority: Rc<dyn RetryAuthority>,
        fresh: bool,
        reconcile: bool,
    ) -> Result<RetryResult<Json>> {
        let entered = Cell::new(false);
        let operation_id = &initial.operation_id;
        let locked = carry(
            async || {
                entered.set(true);
                self.run_locked(operation_id, &operation, authority, fresh, reconcile)
                    .await
            },
            async |work| self.store.lock(operation_id, work).await,
        )
        .await;
        match locked {
            Err(error) if !entered.get() && error.is(ErrorCode::StoreLockTimeout) => {
                Ok(RetryResult::in_progress(operation_id))
            }
            settled => settled,
        }
    }

    async fn run_locked(
        &self,
        operation_id: &str,
        operation: &Registered,
        authority: Rc<dyn RetryAuthority>,
        fresh: bool,
        reconcile: bool,
    ) -> Result<RetryResult<Json>> {
        let (record, _) = self.owned(operation_id, &*authority).await?;
        // A cached receipt is only a projection. Some operations must recheck their
        // authoritative marker, including before an explicit recovery can run.
        if record.phase == RetryPhase::Accepted {
            operation.verify(&record).await?;
            if !reconcile {
                return Ok(RetryResult::Resolved {
                    operation_id: record.operation_id,
                    replayed: true,
                    result: record.result.unwrap_or_default(),
                });
            }
        }
        // A crash before binding has no safe target to recover. Never recapture moving defaults.
        if !fresh && record.binding.is_none() {
            return Ok(RetryResult::in_progress(record.operation_id));
        }
        let command = record.command.clone();
        let claim = Rc::new(Claim {
            operation_id: record.operation_id.clone(),
            command: record.command.clone(),
            record: RefCell::new(record),
            active: Cell::new(true),
            writes: tokio::sync::Mutex::default(),
            authority,
            store: self.store.clone(),
            faults: self.faults.clone(),
        });
        let settled = self.settle(&operation.instance, command, &claim, fresh).await;
        claim.active.set(false);
        claim.drain().await;
        settled
    }

    async fn settle(
        &self,
        operation: &Rc<dyn RetryOperation>,
        command: Json,
        claim: &Rc<Claim>,
        fresh: bool,
    ) -> Result<RetryResult<Json>> {
        let context = Rc::new(Context(claim.clone()));
        let result = if fresh {
            operation.prepare(command, context).await?
        } else {
            operation.recover(command, context).await?
        };
        claim.drain().await;
        claim.check().await?;
        let mut record = claim.record.borrow().clone();
        if record.binding.is_none() {
            return Err(OrreryError::new(
                ErrorCode::RunState,
                "Retry operation did not bind its admission before returning",
            ));
        }
        let result = parsed(&canonical_json(&result)?)?;
        record.phase = RetryPhase::Accepted;
        record.result = Some(result.clone());
        claim.record.replace(record.clone());
        self.store.write(&record).await?;
        Ok(RetryResult::Resolved {
            operation_id: record.operation_id,
            replayed: !fresh,
            result,
        })
    }
}

#[async_trait(?Send)]
impl RetryClaims for RegisteredRetryClaims {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: Json,
        retry: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<Json>> {
        let kind = operation.kind();
        let registered = self
            .registered(kind)
            .filter(|own| std::ptr::addr_eq(Rc::as_ptr(&own.instance), Rc::as_ptr(&operation)))
            .ok_or_else(unavailable)?;
        authority.authorize(&command).await?;
        let key = retry.idempotency_key.as_deref();
        if let Some(key) = key {
            if !(1..=128).contains(&string::byte_len(key)) {
                return Err(OrreryError::new(
                    ErrorCode::WorkflowInputInvalid,
                    "Retry key must contain 1–128 UTF-8 bytes",
                ));
            }
            // Bound raw JSON traversal before an operation's schema/default normalization.
            if command.is_object() {
                canonical_json(&command)?;
            }
        }
        // Everything after this works on the sealed text of the caller's validated intent.
        let canonicalized = registered.instance.canonicalize(&command)?;
        let canonical = match key {
            Some(_) => canonical_json(&canonicalized)?,
            None => canonical_json_unbounded(&canonicalized),
        };
        let normalized = parsed(&canonical)?;
        if key.is_some()
            && matches!(
                kind,
                RetryOperationKind::RevisionSubmit | RetryOperationKind::RevisionReplace
            )
            && let Some(payload) = normalized.get("payload")
            && canonical_json(payload)?.len() > 64 * 1024
        {
            return Err(OrreryError::new(
                ErrorCode::WorkflowInputInvalid,
                "Revision payload exceeds 64 KiB",
            ));
        }
        let validate_fresh: Option<FreshValidation<'_>> = registered.instance.validates_fresh().then(|| {
            let (registered, normalized, authority) = (&registered, &normalized, &authority);
            let validate: FreshValidation<'_> = Box::new(move || {
                Box::pin(async move {
                    // Waiting for the catalog lock or validation must not preserve revoked
                    // authority. Every callback receives a copy of the sealed intent.
                    let check = async || {
                        authority.authorize(normalized).await?;
                        registered.checks.authorize_claim(normalized.clone(), None, false).await
                    };
                    check().await?;
                    registered.instance.validate_fresh(normalized.clone()).await?;
                    check().await
                })
            });
            validate
        });
        let scope = scope_of(&*authority, kind);
        let claimed = self
            .store
            .claim(&scope, key, normalized.clone(), &canonical, validate_fresh)
            .await;
        let claim = self.compacted_for(&*authority, claimed).await?;
        let record = claim.record;
        authority.authorize(&record.command).await?;
        registered
            .checks
            .authorize_claim(record.command.clone(), record.binding.clone(), false)
            .await?;
        if record.canonical != canonical {
            return Err(self.faults.conflict());
        }
        self.run(record, registered, authority, claim.fresh, false).await
    }
}

fn scope_of(authority: &dyn RetryAuthority, kind: RetryOperationKind) -> RetryScope {
    RetryScope {
        workspace_id: authority.workspace_id().to_owned(),
        principal_id: authority.principal_id().to_owned(),
        kind,
    }
}

fn owns(authority: &dyn RetryAuthority, scope: &RetryScope) -> bool {
    scope.principal_id == authority.principal_id() && scope.workspace_id == authority.workspace_id()
}

fn expired(tomb: RetryTombstone) -> OrreryError {
    retry_expired(RetryExpiredDetails {
        operation_id: tomb.operation_id,
        admission_id: tomb.receipt.admission_id,
        run_id: tomb.receipt.run_id,
        request_id: tomb.receipt.request_id,
    })
}

fn parsed(text: &str) -> Result<Json> {
    json::parse(text).map_err(OrreryError::foreign)
}

/// One claim while its lock is held.
struct Claim {
    operation_id: String,
    command: Json,
    record: RefCell<RetryRecord>,
    active: Cell<bool>,
    /// Held by one binding at a time, in the order they were asked for.
    writes: tokio::sync::Mutex<()>,
    authority: Rc<dyn RetryAuthority>,
    store: Rc<dyn RetryClaimStore>,
    faults: Rc<dyn RetryFaults>,
}

impl Claim {
    async fn check(&self) -> Result<()> {
        if !self.active.get() {
            return Err(unavailable());
        }
        self.authority.authorize(&self.command).await?;
        if !self.active.get() {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Wait for the bindings asked for so far. A refused one does not poison what follows.
    async fn drain(&self) {
        drop(self.writes.lock().await);
    }

    async fn write_binding(&self, binding: JsonObject) -> Result<()> {
        let _turn = self.writes.lock().await;
        self.check().await?;
        let next = {
            let mut record = self.record.borrow_mut();
            if let Some(bound) = &record.binding {
                return if *bound == binding {
                    Ok(())
                } else {
                    Err(self.faults.conflict())
                };
            }
            record.binding = Some(binding);
            record.phase = RetryPhase::Bound;
            record.clone()
        };
        self.store.write(&next).await
    }
}

struct Context(Rc<Claim>);

#[async_trait(?Send)]
impl RetryContext for Context {
    fn operation_id(&self) -> &str {
        &self.0.operation_id
    }

    async fn read_binding(&self) -> Result<Option<JsonObject>> {
        self.0.drain().await;
        self.0.check().await?;
        Ok(self.0.record.borrow().binding.clone())
    }

    async fn bind(&self, binding: JsonObject) -> Result<()> {
        let Json::Object(snapshot) = parsed(&canonical_json(&Json::Object(binding))?)? else {
            return Err(unavailable());
        };
        // Its own task: the lock is not released while a binding is still being written.
        let claim = self.0.clone();
        finish(async move { claim.write_binding(snapshot).await }).await
    }

    async fn reauthorize(&self) -> Result<()> {
        self.0.check().await
    }
}
