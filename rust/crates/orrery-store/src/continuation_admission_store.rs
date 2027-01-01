//! Protected, immutable discovery hints. Only the run journal can establish acceptance.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{ErrorCode, Json, OrreryError, Result, finish, node_path};
use orrery_js::json as js;
use orrery_model::admission_retry::{RetryClaimStore, RetryOperationKind};
use orrery_sys::file_lock::{FileLockOptions, HeldLock, with_file_lock};
use orrery_sys::fs;

use crate::execution_store::ExecutionStore;
use crate::generated::continuation_admission_store::{
    BINDING_SCHEMA, Binding, COMMAND_SCHEMA, CONTINUATION_ID_SCHEMA, Command, ContinuationLocator, LOCATOR_SCHEMA,
    OPERATION_ID_SCHEMA,
};

#[async_trait(?Send)]
pub trait ContinuationLocatorStore {
    /// Must precede authoritative publication; replay is allowed only for identical material.
    async fn bind(&self, locator: &ContinuationLocator) -> Result<()>;
    async fn read(&self, continuation_id: &str) -> Result<Option<ContinuationLocator>>;
    /// Candidates only. An existing locator, retry phase or cached result is never acceptance.
    async fn batch(&self) -> Result<Vec<ContinuationLocator>>;
}

fn unavailable() -> OrreryError {
    OrreryError::new(ErrorCode::RunState, "Continuation locator is unavailable")
}

fn parse_locator(value: &Json) -> Result<ContinuationLocator> {
    LOCATOR_SCHEMA.read(value).map_err(|_| unavailable())
}

fn key(id: &str) -> String {
    format!("continuation-locator-{id}")
}

pub struct ContinuationLocatorStoreOptions {
    pub store_dir: String,
    pub execution: Rc<dyn ExecutionStore>,
    pub retries: Rc<dyn RetryClaimStore>,
    /// Default 100 ms.
    pub lock_timeout_ms: Option<i64>,
}

#[derive(Clone)]
pub struct FileContinuationLocatorStore {
    options: Rc<ContinuationLocatorStoreOptions>,
}

impl FileContinuationLocatorStore {
    pub fn new(options: ContinuationLocatorStoreOptions) -> Self {
        FileContinuationLocatorStore {
            options: Rc::new(options),
        }
    }

    async fn bind_locked(&self, expected: &ContinuationLocator) -> Result<()> {
        let id = &expected.continuation_id;
        if let Some(previous) = self.read(id).await? {
            return if previous == *expected {
                Ok(())
            } else {
                Err(unavailable())
            };
        }
        self.options
            .execution
            .put_generation(&key(id), js::to_value(expected))
            .await
    }
}

#[async_trait(?Send)]
impl ContinuationLocatorStore for FileContinuationLocatorStore {
    async fn bind(&self, locator: &ContinuationLocator) -> Result<()> {
        // Validate and snapshot before awaiting: caller mutation must not change the locked identity.
        let expected = parse_locator(&js::to_value(locator))?;
        let store = self.clone();
        finish(async move {
            let dir = node_path::join(&[&store.options.store_dir, "continuation-locators"]);
            fs::mkdir_all_mode(&dir, 0o700).await?;
            let lock = node_path::join(&[&dir, &format!("{}.lock", expected.continuation_id)]);
            let options = FileLockOptions {
                timeout_ms: Some(store.options.lock_timeout_ms.unwrap_or(100)),
                ..FileLockOptions::default()
            };
            with_file_lock(lock, &options, async |_: &HeldLock| store.bind_locked(&expected).await).await
        })
        .await
    }

    async fn read(&self, id: &str) -> Result<Option<ContinuationLocator>> {
        if !CONTINUATION_ID_SCHEMA.accepts(&id.into()) {
            return Err(unavailable());
        }
        let Some(value) = self.options.execution.get_generation(&key(id)).await? else {
            return Ok(None);
        };
        let locator = parse_locator(&value)?;
        if locator.continuation_id != id {
            return Err(unavailable());
        }
        Ok(Some(locator))
    }

    async fn batch(&self) -> Result<Vec<ContinuationLocator>> {
        // Reuse the retry journal's persisted cursor and bounded page, never scan runs or generations.
        let retries = &self.options.retries;
        let ids = retries.batch().await?;
        if ids.len() > 100 {
            return Err(unavailable());
        }
        let mut candidates = Vec::new();
        for id in ids {
            if !OPERATION_ID_SCHEMA.accepts(&id.as_str().into()) {
                return Err(unavailable());
            }
            let record = retries.read(&id).await?.ok_or_else(unavailable)?;
            if record.operation_id != id {
                return Err(unavailable());
            }
            let (RetryOperationKind::RunContinue, Some(binding)) = (record.scope.kind, &record.binding) else {
                continue;
            };
            let binding: Binding = BINDING_SCHEMA.read(&js::to_value(binding)).map_err(|_| unavailable())?;
            let command: Command = COMMAND_SCHEMA.read(&record.command).map_err(|_| unavailable())?;
            if binding.workspace_id != record.scope.workspace_id || binding.principal_id != record.scope.principal_id {
                return Err(unavailable());
            }
            let locator = self.read(&binding.continuation_id).await?;
            let expected = parse_locator(&js::to_value(&ContinuationLocator {
                continuation_id: binding.continuation_id,
                operation_id: id,
                run_id: command.run_id,
                workspace_id: binding.workspace_id,
                principal_id: binding.principal_id,
            }))?;
            if locator.is_some_and(|locator| locator != expected) {
                return Err(unavailable());
            }
            // The retry claim can locate a journal marker after an index rewind, but is
            // only a candidate. The caller must authenticate that authoritative marker
            // before rebuilding a missing locator; discovery itself never writes one.
            candidates.push(expected);
        }
        Ok(candidates)
    }
}
