//! Retry claims in memory, for tests of what is built on them. It answers as the file store does,
//! without its sealing and recovery.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{CompactedRetryClaim, ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, Work};
use orrery_model::admission_retry::{
    FreshValidation, RetryClaim, RetryClaimFinder, RetryClaimStore, RetryContext, RetryFaults, RetryOperation,
    RetryOperationKind, RetryPhase, RetryRecord, RetryScope, RetryTombstone, RetryTombstoneGrants,
    RetryTombstoneReceipt, RetryTombstones,
};
use tokio::sync::{Mutex, OwnedMutexGuard};

type Key = (RetryScope, String);

/// Runs in place of a store call's acknowledgement: an error here is a lost answer to a write that
/// did happen.
pub type Acknowledge = Box<dyn FnMut(&RetryRecord) -> Result<()>>;

#[derive(Default)]
pub struct MemoryRetryClaims {
    records: RefCell<BTreeMap<String, RetryRecord>>,
    tombstones: RefCell<BTreeMap<String, (RetryTombstone, String)>>,
    keys: RefCell<Vec<(Key, String)>>,
    /// Operation ids in the order they were claimed.
    order: RefCell<Vec<String>>,
    catalog: Mutex<()>,
    locks: RefCell<BTreeMap<String, Arc<Mutex<()>>>>,
    pub limit: Option<usize>,
    faults: Option<Rc<dyn RetryFaults>>,
    pub claimed: RefCell<Option<Acknowledge>>,
    /// Runs before a write: an error here is a process that stopped just short of it.
    pub writing: RefCell<Option<Acknowledge>>,
    pub written: RefCell<Option<Acknowledge>>,
}

impl MemoryRetryClaims {
    pub fn new(faults: Rc<dyn RetryFaults>) -> Self {
        MemoryRetryClaims {
            faults: Some(faults),
            ..Default::default()
        }
    }

    fn acknowledge(hook: &RefCell<Option<Acknowledge>>, record: &RetryRecord) -> Result<()> {
        match hook.borrow_mut().as_mut() {
            Some(hook) => hook(record),
            None => Ok(()),
        }
    }

    fn held(&self, operation_id: &str) -> Result<OwnedMutexGuard<()>> {
        let lock = self
            .locks
            .borrow_mut()
            .entry(operation_id.to_owned())
            .or_default()
            .clone();
        lock.try_lock_owned()
            .map_err(|_| OrreryError::new(ErrorCode::StoreLockTimeout, "retry claim is held"))
    }

    fn lookup(&self, scope: &RetryScope, key: &str, canonical: Option<&str>) -> Result<Option<RetryRecord>> {
        let keys = self.keys.borrow();
        let Some((_, id)) = keys.iter().find(|((s, k), _)| s == scope && k == key) else {
            return Ok(None);
        };
        if let Some((tomb, sealed)) = self.tombstones.borrow().get(id) {
            return Err(OrreryError::foreign(CompactedRetryClaim {
                operation_id: tomb.operation_id.clone(),
                matches: canonical.map(|canonical| canonical == sealed),
            }));
        }
        Ok(self.records.borrow().get(id).cloned())
    }

    /// Replace an accepted claim by its tombstone.
    pub fn compact(&self, operation_id: &str) {
        let record = self
            .records
            .borrow_mut()
            .remove(operation_id)
            .expect("a retained claim");
        assert_eq!(record.phase, RetryPhase::Accepted);
        let text = |value: Option<&Json>, name: &str| Some(value?.get(name)?.as_str()?.to_owned());
        let result = record.result.as_ref();
        let command = Some(&record.command);
        let tomb = RetryTombstone {
            operation_id: record.operation_id.clone(),
            scope: record.scope.clone(),
            receipt: RetryTombstoneReceipt {
                admission_id: text(result, "admissionId"),
                run_id: text(result, "runId"),
                request_id: text(result, "requestId"),
            },
            grants: RetryTombstoneGrants {
                workflow_id: text(command, "workflowId"),
                request_id: text(command, "requestId"),
                work_item_id: text(command, "workItemId"),
            },
            binding: record
                .binding
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, value)| value.is_string())
                .collect(),
        };
        self.tombstones
            .borrow_mut()
            .insert(operation_id.to_owned(), (tomb, record.canonical));
    }
}

#[async_trait(?Send)]
impl RetryClaimStore for MemoryRetryClaims {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        let _catalog = self.catalog.lock().await;
        if let Some(key) = key
            && let Some(record) = self.lookup(scope, key, Some(canonical))?
        {
            return Ok(RetryClaim { record, fresh: false });
        }
        let owned = |record: &&RetryRecord| {
            record.scope.workspace_id == scope.workspace_id && record.scope.principal_id == scope.principal_id
        };
        let used = self.records.borrow().values().filter(owned).count();
        if let (Some(limit), Some(faults)) = (self.limit, &self.faults)
            && used >= limit
        {
            return Err(faults.limit());
        }
        if let Some(validate) = validate_fresh {
            validate().await?;
        }
        let operation_id = format!("retry_{}", self.order.borrow().len() + 1);
        let record = RetryRecord {
            operation_id: operation_id.clone(),
            scope: scope.clone(),
            command,
            canonical: canonical.to_owned(),
            binding: None,
            result: None,
            phase: RetryPhase::Claimed,
        };
        if let Some(key) = key {
            let key = (scope.clone(), key.to_owned());
            self.keys.borrow_mut().push((key, operation_id.clone()));
        }
        self.order.borrow_mut().push(operation_id.clone());
        self.records.borrow_mut().insert(operation_id, record.clone());
        Self::acknowledge(&self.claimed, &record)?;
        Ok(RetryClaim { record, fresh: true })
    }

    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        Ok(self.records.borrow().get(operation_id).cloned())
    }

    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        let _held = self.held(operation_id)?;
        action().await
    }

    async fn write(&self, record: &RetryRecord) -> Result<()> {
        Self::acknowledge(&self.writing, record)?;
        self.records
            .borrow_mut()
            .insert(record.operation_id.clone(), record.clone());
        Self::acknowledge(&self.written, record)
    }

    async fn batch(&self) -> Result<Vec<String>> {
        Ok(self.order.borrow().clone())
    }

    fn finder(&self) -> Option<&dyn RetryClaimFinder> {
        Some(self)
    }

    fn tombstones(&self) -> Option<&dyn RetryTombstones> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl RetryClaimFinder for MemoryRetryClaims {
    async fn find(&self, scope: &RetryScope, key: &str) -> Result<Option<RetryRecord>> {
        self.lookup(scope, key, None)
    }
}

#[async_trait(?Send)]
impl RetryTombstones for MemoryRetryClaims {
    async fn tombstone(&self, operation_id: &str) -> Result<Option<RetryTombstone>> {
        Ok(self.tombstones.borrow().get(operation_id).map(|(tomb, _)| tomb.clone()))
    }
}

type Step = Box<dyn Fn(Json, Rc<dyn RetryContext>) -> LocalBoxFuture<'static, Result<Json>>>;

/// A retry operation made of closures. It takes every command as it is.
pub struct ScriptedOperation {
    pub kind: RetryOperationKind,
    pub prepare: Step,
    pub recover: Step,
    #[expect(clippy::type_complexity)]
    pub validate: Option<Box<dyn Fn(Json) -> LocalBoxFuture<'static, Result<()>>>>,
}

#[async_trait(?Send)]
impl RetryOperation for ScriptedOperation {
    fn kind(&self) -> RetryOperationKind {
        self.kind
    }

    fn canonicalize(&self, command: &Json) -> Result<Json> {
        Ok(command.clone())
    }

    fn validates_fresh(&self) -> bool {
        self.validate.is_some()
    }

    async fn validate_fresh(&self, command: Json) -> Result<()> {
        match &self.validate {
            Some(validate) => validate(command).await,
            None => Ok(()),
        }
    }

    async fn prepare(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        (self.prepare)(command, context).await
    }

    async fn recover(&self, command: Json, context: Rc<dyn RetryContext>) -> Result<Json> {
        (self.recover)(command, context).await
    }
}

/// `{ admissionId: … }` as a binding.
pub fn binding(name: &str, value: &str) -> JsonObject {
    JsonObject::from_iter([(name.to_owned(), Json::from(value))])
}
