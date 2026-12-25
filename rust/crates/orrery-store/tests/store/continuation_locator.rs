//! Where a continuation's run is: protected hints that never say that it was accepted.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::{join, join_all};
use orrery_base::{ErrorCode, Json, Result, Work, json};
use orrery_js::json as js;
use orrery_model::admission_retry::{
    AdmissionRetryFaults, FreshValidation, RetryClaim, RetryClaimStore, RetryLimits, RetryOperationKind, RetryPhase,
    RetryRecord, RetryScope,
};
use orrery_store::{
    ContinuationLocator, ContinuationLocatorStore as _, ContinuationLocatorStoreOptions, DEFAULT_RETRY_LIMITS,
    ExecutionStore as _, FileContinuationLocatorStore, FileRetryClaimStore, RetryClaimStoreOptions,
};
use orrery_sys::crypto::random_uuid;
use pretty_assertions::assert_eq;

use crate::admission_retry_store::Watched;
use crate::support::{TempDir, assert_code, names_in, read, typed};

/// A retry journal that counts its reads. It can answer a read or a batch itself.
struct Retries {
    own: FileRetryClaimStore,
    reads: Cell<usize>,
    record: RefCell<Option<RetryRecord>>,
    batch: RefCell<Option<Vec<String>>>,
}

#[async_trait(?Send)]
impl RetryClaimStore for Retries {
    async fn claim(
        &self,
        scope: &RetryScope,
        key: Option<&str>,
        command: Json,
        canonical: &str,
        validate_fresh: Option<FreshValidation<'_>>,
    ) -> Result<RetryClaim> {
        self.own.claim(scope, key, command, canonical, validate_fresh).await
    }

    async fn read(&self, operation_id: &str) -> Result<Option<RetryRecord>> {
        self.reads.set(self.reads.get() + 1);
        let given = self.record.borrow().clone();
        match given {
            Some(record) => Ok(Some(record)),
            None => self.own.read(operation_id).await,
        }
    }

    async fn lock(&self, operation_id: &str, action: Work<'_>) -> Result<()> {
        self.own.lock(operation_id, action).await
    }

    async fn write(&self, record: &RetryRecord) -> Result<()> {
        self.own.write(record).await
    }

    async fn batch(&self) -> Result<Vec<String>> {
        let given = self.batch.borrow().clone();
        match given {
            Some(ids) => Ok(ids),
            None => self.own.batch().await,
        }
    }
}

struct Opened {
    execution: Rc<Watched>,
    retries: Rc<Retries>,
    locator: FileContinuationLocatorStore,
}

fn retries_of(dir: &TempDir, execution: &Rc<Watched>, limits: RetryLimits) -> FileRetryClaimStore {
    FileRetryClaimStore::new(RetryClaimStoreOptions {
        store_dir: dir.path().to_owned(),
        execution: execution.clone(),
        faults: Rc::new(AdmissionRetryFaults),
        limits: Some(limits),
        lock_timeout_ms: Some(5_000),
    })
    .unwrap()
}

/// The stores over `dir`, as a process that starts opens them.
fn opened(dir: &TempDir) -> Opened {
    let execution = Watched::new(dir.path());
    let retries = Rc::new(Retries {
        own: retries_of(dir, &execution, DEFAULT_RETRY_LIMITS),
        reads: Cell::default(),
        record: RefCell::default(),
        batch: RefCell::default(),
    });
    let locator = FileContinuationLocatorStore::new(ContinuationLocatorStoreOptions {
        store_dir: dir.path().to_owned(),
        execution: execution.clone(),
        retries: retries.clone(),
        lock_timeout_ms: Some(5_000),
    });
    Opened {
        execution,
        retries,
        locator,
    }
}

fn material() -> ContinuationLocator {
    ContinuationLocator {
        continuation_id: format!("ct_{}", random_uuid()),
        operation_id: format!("retry_{}", random_uuid()),
        run_id: "private-run-target".into(),
        workspace_id: "private-workspace".into(),
        principal_id: "private-principal".into(),
    }
}

fn scope(kind: RetryOperationKind) -> RetryScope {
    RetryScope {
        workspace_id: "workspace".into(),
        principal_id: "principal".into(),
        kind,
    }
}

async fn write(retries: &Retries, record: &RetryRecord) {
    let write = Box::new(|| -> orrery_base::LocalBoxFuture<'_, _> { Box::pin(retries.write(record)) });
    retries.lock(&record.operation_id, write).await.unwrap();
}

/// Claim a continuation, and bind it. The locator that belongs to it.
async fn claim(retries: &Retries, bind: bool) -> ContinuationLocator {
    let mut value = material();
    let scope = RetryScope {
        workspace_id: value.workspace_id.clone(),
        principal_id: value.principal_id.clone(),
        kind: RetryOperationKind::RunContinue,
    };
    let command = json!({
        "runId": value.run_id,
        "expectedBoundary": "private-boundary",
        "decision": { "note": "private-note" },
    });
    let claim = retries.claim(&scope, None, command, "private-canonical", None).await;
    let mut record = claim.unwrap().record;
    value.operation_id = record.operation_id.clone();
    if bind {
        record.phase = RetryPhase::Bound;
        record.binding = Some(typed(json!({
            "continuationId": value.continuation_id,
            "workspaceId": value.workspace_id,
            "principalId": value.principal_id,
        })));
        write(retries, &record).await;
    }
    value
}

async fn claim_others(retries: &Retries, count: usize) {
    for i in 0..count {
        let scope = scope(RetryOperationKind::RequestSubmit);
        let claim = retries.claim(&scope, None, json!({}), &i.to_string(), None).await;
        claim.unwrap();
    }
}

#[tokio::test(flavor = "local")]
async fn reconstructs_private_immutable_locators_from_disk_without_creating_acceptance() {
    let dir = TempDir::new();
    let Opened { retries, locator, .. } = opened(&dir);
    let value = claim(&retries, true).await;
    locator.bind(&value).await.unwrap();
    let read_back = opened(&dir).locator.read(&value.continuation_id).await.unwrap();
    assert_eq!(read_back.as_ref(), Some(&value));
    assert_eq!(
        opened(&dir).locator.batch().await.unwrap(),
        std::slice::from_ref(&value)
    );
    let record = retries.read(&value.operation_id).await.unwrap().unwrap();
    assert_eq!(record.phase, RetryPhase::Bound);
    assert!(!names_in(dir.path()).contains(&"runs".to_owned()));
    for file in names_in(&dir.join("private-execution")) {
        let bytes = std::fs::read(dir.join(&format!("private-execution/{file}"))).unwrap();
        for secret in [
            &value.run_id,
            &value.workspace_id,
            &value.principal_id,
            "private-note",
            "private-canonical",
        ] {
            let held = bytes.windows(secret.len()).any(|part| part == secret.as_bytes());
            assert!(!held, "{file} holds {secret}");
        }
    }
    assert!(names_in(&dir.join("continuation-locators")).is_empty());
}

#[tokio::test(flavor = "local")]
async fn serializes_concurrent_identical_binders_and_refuses_a_different_immutable_binding() {
    let dir = TempDir::new();
    let locator = opened(&dir).locator;
    let value = material();
    let binders: Vec<_> = (0..8).map(|_| opened(&dir).locator).collect();
    for bound in join_all(binders.iter().map(|binder| binder.bind(&value))).await {
        bound.unwrap();
    }
    let mut other = value.clone();
    other.principal_id = "other-owner".into();
    let second = opened(&dir).locator;
    let (same, different) = join(locator.bind(&value), second.bind(&other)).await;
    same.unwrap();
    assert_code(different, ErrorCode::RunState);
    assert_eq!(locator.read(&value.continuation_id).await.unwrap(), Some(value));
}

#[tokio::test(flavor = "local")]
async fn only_one_different_concurrent_first_binder_wins() {
    let dir = TempDir::new();
    let (one, two) = (opened(&dir).locator, opened(&dir).locator);
    let first = material();
    let mut second = first.clone();
    second.run_id = "other-run".into();
    let (a, b) = join(one.bind(&first), two.bind(&second)).await;
    assert!(a.is_ok() != b.is_ok(), "{a:?} {b:?}");
    let won = if a.is_ok() { &first } else { &second };
    assert_eq!(one.read(&first.continuation_id).await.unwrap().as_ref(), Some(won));
}

/// The TypeScript also binds a locator with another `schemaVersion` and with a field it does not know: the
/// type has neither.
#[tokio::test(flavor = "local")]
async fn rejects_unsafe_ids_and_empty_scope() {
    let dir = TempDir::new();
    let locator = opened(&dir).locator;
    let long = format!("ct_{}", "a".repeat(36));
    for id in ["../escape", "ct_------------------------------------", &long, "ct_test"] {
        assert_code(locator.read(id).await, ErrorCode::RunState);
    }
    let patches: [fn(&mut ContinuationLocator); 5] = [
        |value| value.principal_id.clear(),
        |value| value.workspace_id.clear(),
        |value| value.run_id.clear(),
        |value| value.operation_id = "retry_invalid".into(),
        |value| value.continuation_id = "../escape".into(),
    ];
    for patch in patches {
        let mut value = material();
        patch(&mut value);
        assert_code(locator.bind(&value).await, ErrorCode::RunState);
    }
    assert!(names_in(dir.path()).is_empty());
}

#[tokio::test(flavor = "local")]
async fn rejects_protected_but_malformed_material() {
    for (field, wrong) in [
        ("schemaVersion", json!(2)),
        ("continuationId", json!(material().continuation_id)),
        ("workspaceId", json!("")),
        ("state", json!("accepted")),
    ] {
        let dir = TempDir::new();
        let Opened { execution, locator, .. } = opened(&dir);
        let value = material();
        let mut sealed = js::to_value(&value);
        sealed[field] = wrong;
        let id = format!("continuation-locator-{}", value.continuation_id);
        execution.put_generation(&id, sealed).await.unwrap();
        assert_code(locator.read(&value.continuation_id).await, ErrorCode::RunState);
    }
}

#[tokio::test(flavor = "local")]
async fn returns_only_candidates_for_missing_locators_regardless_of_cached_acceptance_without_writing() {
    let dir = TempDir::new();
    let Opened {
        execution,
        retries,
        locator,
    } = opened(&dir);
    claim_others(&retries, 1).await;
    claim(&retries, false).await;
    let missing = claim(&retries, true).await;
    let mut record = retries.read(&missing.operation_id).await.unwrap().unwrap();
    record.phase = RetryPhase::Accepted;
    record.result = Some(json!({ "state": "accepted" }));
    write(&retries, &record).await;
    let uncommitted = claim(&retries, true).await;
    execution.puts();
    let private = dir.join("private-execution");
    let files = names_in(&private);
    let candidates = [missing.clone(), uncommitted.clone()];
    assert_eq!(locator.read(&missing.continuation_id).await.unwrap(), None);
    assert_eq!(locator.batch().await.unwrap(), candidates);
    assert_eq!(locator.read(&missing.continuation_id).await.unwrap(), None);
    assert_eq!(locator.read(&uncommitted.continuation_id).await.unwrap(), None);
    let phase = retries.read(&uncommitted.operation_id).await.unwrap().unwrap().phase;
    assert_eq!(phase, RetryPhase::Bound);
    assert_eq!(names_in(&private), files);
    assert!(!names_in(dir.path()).contains(&"runs".to_owned()));
    assert!(execution.puts().is_empty());
    locator.bind(&missing).await.unwrap();
    assert_eq!(locator.batch().await.unwrap(), candidates);
}

#[tokio::test(flavor = "local")]
async fn uses_one_bounded_persisted_retry_page_and_preserves_the_existing_claim_quota() {
    let dir = TempDir::new();
    let Opened {
        execution,
        retries,
        locator,
    } = opened(&dir);
    claim_others(&retries, 101).await;
    let cursor = || read(&dir.join("admission-retries/cursor.json"));
    assert!(locator.batch().await.unwrap().is_empty());
    assert_eq!(retries.reads.get(), 100);
    let restarted = opened(&dir);
    assert!(restarted.locator.batch().await.unwrap().is_empty());
    assert_eq!(restarted.retries.reads.get(), 1);
    assert_eq!(cursor(), "101");
    assert!(opened(&dir).locator.batch().await.unwrap().is_empty());
    assert_eq!(cursor(), "100");
    let limits = RetryLimits {
        max_claims_per_workspace: 101,
        ..DEFAULT_RETRY_LIMITS
    };
    let limited = retries_of(&dir, &execution, limits);
    let scope = scope(RetryOperationKind::RunContinue);
    let extra = limited.claim(&scope, None, json!({}), "extra", None).await;
    assert_code(extra, ErrorCode::RetryLimit);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_on_missing_indexed_claims_or_mismatched_locator_correlations() {
    let dir = TempDir::new();
    let Opened { retries, locator, .. } = opened(&dir);
    let value = claim(&retries, true).await;
    let mut wrong = value.clone();
    wrong.run_id = "wrong-run".into();
    locator.bind(&wrong).await.unwrap();
    assert_code(locator.batch().await, ErrorCode::RunState);
    std::fs::remove_file(dir.join(&format!("admission-retries/{}.json", value.operation_id))).unwrap();
    assert_code(opened(&dir).locator.batch().await, ErrorCode::RunState);
}

#[tokio::test(flavor = "local")]
async fn refuses_batch_scope_mismatch_and_overlarge_provider_pages() {
    let dir = TempDir::new();
    let Opened { retries, locator, .. } = opened(&dir);
    let value = claim(&retries, true).await;
    let mut record = retries.read(&value.operation_id).await.unwrap().unwrap();
    record.scope.workspace_id = "wrong-scope".into();
    *retries.record.borrow_mut() = Some(record);
    assert_code(locator.batch().await, ErrorCode::RunState);
    retries.reads.set(0);
    *retries.batch.borrow_mut() = Some(vec![value.operation_id; 101]);
    assert_code(locator.batch().await, ErrorCode::RunState);
    assert_eq!(retries.reads.get(), 0);
}

#[tokio::test(flavor = "local")]
async fn fails_closed_after_key_loss_and_does_not_infer_acceptance_after_locator_rewind() {
    let dir = TempDir::new();
    let Opened { retries, locator, .. } = opened(&dir);
    let value = claim(&retries, true).await;
    let id = &value.continuation_id;
    locator.bind(&value).await.unwrap();
    let file = format!("private-execution/continuation-locator-{id}.generation.json");
    std::fs::remove_file(dir.join(&file)).unwrap();
    assert_eq!(opened(&dir).locator.read(id).await.unwrap(), None);
    let restarted = opened(&dir);
    assert_eq!(restarted.locator.batch().await.unwrap(), std::slice::from_ref(&value));
    assert_eq!(restarted.locator.read(id).await.unwrap(), None);
    assert!(restarted.execution.puts().is_empty());
    locator.bind(&value).await.unwrap();
    std::fs::remove_file(dir.join("private-execution/.execution-key")).unwrap();
    assert_code(opened(&dir).locator.read(id).await, ErrorCode::RunState);
    assert_code(opened(&dir).locator.bind(&value).await, ErrorCode::RunState);
}
