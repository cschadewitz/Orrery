//! What several of these tests need.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_base::{OrreryError, Result};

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
