//! Real retry-store catalog fsync contention: accepted replay retains every engine safety check. From
//! packages/engine/test/admission-retry-catalog-contention.test.ts.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use crate::support::admission::*;
use orrery_base::{ErrorCode, Json, Promise, Result, json};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::admission_retry::{
    RetryClaimStore as _, RetryClaims as _, RetryOperation, RetryOperationKind, RetryOptions, RetryPhase, RetryRecord,
    RetryResult, RetryScope,
};
use orrery_sys::fs::faults;
use orrery_testkit::claims::{ScriptedOperation, binding};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;
use tokio::sync::oneshot;

fn scope() -> RetryScope {
    RetryScope {
        principal_id: "alice".to_owned(),
        workspace_id: "workspace".to_owned(),
        kind: RetryOperationKind::RunAdmit,
    }
}

fn command() -> Json {
    json!({ "value": "original" })
}

struct Fixture {
    dir: TempWorkspace,
    claims: Claims,
    prepared: Rc<Cell<usize>>,
    recovered: Rc<Cell<usize>>,
    checks: Checks,
    operation: Rc<dyn RetryOperation>,
}

/// Production default: neither catalog nor operation timeout is increased.
fn open(dir: &TempWorkspace) -> Claims {
    let options = ClaimOptions {
        faults: Faults::RunState,
        max_claims_per_principal: None,
        lock_timeout_ms: None,
    };
    Claims::open(dir, options)
}

fn fixture() -> Fixture {
    let dir = TempWorkspace::new();
    let claims = open(&dir);
    let (prepared, recovered) = <(Rc<Cell<usize>>, Rc<Cell<usize>>)>::default();
    let (preparing, recovering) = (prepared.clone(), recovered.clone());
    let operation = ScriptedOperation {
        kind: RetryOperationKind::RunAdmit,
        prepare: Box::new(move |_, context| {
            preparing.set(preparing.get() + 1);
            Box::pin(async move {
                let id = context.operation_id().to_owned();
                context.bind(binding("admissionId", &id)).await?;
                Ok(json!({ "admissionId": id }))
            })
        }),
        recover: Box::new(move |_, _| {
            recovering.set(recovering.get() + 1);
            Box::pin(async { Err(run_state("Recovery must not run in accepted fallback")) })
        }),
        validate: None,
    };
    let checks = Checks::default();
    let registered = claims.register(Rc::new(operation), Some(Rc::new(checks.clone())));
    Fixture {
        operation: registered.unwrap(),
        dir,
        claims,
        prepared,
        recovered,
        checks,
    }
}

impl Fixture {
    async fn execute(&self) -> Result<RetryResult<Json>> {
        self.execute_as(command(), Caller::alice()).await
    }

    async fn execute_as(&self, command: Json, caller: Rc<Caller>) -> Result<RetryResult<Json>> {
        let retry = RetryOptions::keyed("same");
        self.claims
            .execute(self.operation.clone(), command, retry, caller)
            .await
    }

    /// What the journal and the sealed records hold.
    fn snapshot(&self) -> BTreeMap<String, String> {
        let folders = ["admission-retries", "private-execution"];
        let files = folders.into_iter().flat_map(|folder| {
            let names = self.dir.list(folder).into_iter();
            names.map(move |name| format!("{folder}/{name}"))
        });
        let records = files.filter(|file| file.ends_with(".json"));
        records.map(|file| (file.clone(), self.dir.read(&file))).collect()
    }

    /// Latch the real cursor temporary file's sync, while batch owns the real catalog mutex.
    async fn with_cursor_barrier(&self, check: impl AsyncFnOnce()) {
        let (enter, ready) = oneshot::channel();
        // Dropped when `check` panics, which lets the batch go too.
        let (release, waiting) = mpsc::channel::<()>();
        let latch = Mutex::new((Some(enter), waiting));
        let writes = Arc::new(AtomicUsize::new(0));
        let written = writes.clone();
        let journal = self.dir.join("admission-retries/").to_str().unwrap().to_owned();
        let guard = faults::on(move |call| {
            if !call.path.starts_with(&journal) || !call.path.ends_with(".tmp") {
                return None;
            }
            if call.syscall == "write" {
                written.fetch_add(1, Ordering::SeqCst);
            }
            if call.syscall == "fsync" && std::fs::read_to_string(call.path).is_ok_and(|text| text == "1") {
                let mut latch = latch.lock().unwrap();
                if let Some(enter) = latch.0.take() {
                    let _ = enter.send(());
                    let _ = latch.1.recv();
                }
            }
            None
        });
        let store = self.claims.store.clone();
        let batch = Promise::spawn(async move { store.batch().await });
        let reached = tokio::time::timeout(Duration::from_secs(2), ready).await;
        reached.expect("Cursor sync barrier was not reached").unwrap();
        assert_eq!(self.dir.list("admission-retries/catalog.lock").len(), 1);
        let before = self.snapshot();
        self.claims.tap.clear();
        writes.store(0, Ordering::SeqCst);
        check().await;
        assert_eq!(self.claims.tap.count(Call::writes_generation), 0);
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        assert_eq!(self.snapshot(), before);
        assert_eq!(self.recovered.get(), 0);
        drop(release);
        assert_eq!(batch.await.unwrap().len(), 1);
        drop(guard);
        let mut left = crate::support::admission::journal(&self.dir);
        left.retain(|name| name.ends_with(".lock") || name.ends_with(".tmp"));
        assert_eq!(left, Vec::<String>::new());
    }
}

#[test]
fn returns_the_original_receipt_across_store_instances_during_real_batch_cursor_fsync() {
    local(async {
        let f = fixture();
        let first = f.execute().await.unwrap();
        let again = replayed(&to_value(&first));
        let reader = open(&f.dir);
        let checks = Rc::new(f.checks.clone());
        let operation = reader.register(f.operation.clone(), Some(checks)).unwrap();
        f.with_cursor_barrier(async || {
            let retry = RetryOptions::keyed("same");
            let answer = reader.execute(operation, command(), retry, Caller::alice()).await;
            assert_eq!(to_value(&answer.unwrap()), again);
            assert_eq!(f.prepared.get(), 1);
            assert_eq!(f.checks.verify.calls(), 1);
            assert_eq!(f.checks.authorize.calls(), 4);
        })
        .await;
        assert_eq!(to_value(&f.execute().await.unwrap()), again);
        assert_eq!(f.claims.batch().await, [first.operation_id()]);
    });
}

#[test]
fn preserves_canonical_intent_conflict_without_preparing_or_recovering() {
    local(async {
        let f = fixture();
        f.execute().await.unwrap();
        f.with_cursor_barrier(async || {
            let changed = json!({ "value": "changed" });
            let conflict = f.execute_as(changed, Caller::alice()).await.unwrap_err();
            assert_eq!(retry_reason(&conflict), Some("conflict"));
            assert_eq!(f.prepared.get(), 1);
            assert_eq!(f.checks.verify.calls(), 0);
        })
        .await;
    });
}

#[test]
fn rechecks_authority_revoked_while_catalog_acquisition_waits() {
    local(async {
        let f = fixture();
        f.execute().await.unwrap();
        let caller = Caller::refused(run_state("revoked"));
        caller.check.allow_once();
        f.with_cursor_barrier(async || {
            let answer = f.execute_as(command(), caller.clone()).await;
            assert_eq!(answer.unwrap_err().message(), "revoked");
            assert_eq!(caller.check.calls(), 2);
            assert_eq!(f.prepared.get(), 1);
            assert_eq!(f.checks.verify.calls(), 0);
        })
        .await;
    });
}

#[test]
fn retains_registered_authorization_and_authoritative_receipt_verification() {
    local(async {
        let f = fixture();
        f.execute().await.unwrap();
        f.with_cursor_barrier(async || {
            f.checks.authorize.refuse_once(run_state("operation revoked"));
            assert_eq!(f.execute().await.unwrap_err().message(), "operation revoked");
            f.checks.verify.refuse_once(run_state("receipt missing"));
            assert_eq!(f.execute().await.unwrap_err().message(), "receipt missing");
            assert_eq!(f.checks.verify.calls(), 1);
            assert_eq!(f.prepared.get(), 1);
        })
        .await;
    });
}

#[test]
fn retains_existing_in_progress_result_when_the_original_operation_mutex_is_held() {
    local(async {
        let f = fixture();
        let first = f.execute().await.unwrap();
        f.with_cursor_barrier(async || {
            let held = f.claims.store.lock(
                first.operation_id(),
                Box::new(|| {
                    Box::pin(async {
                        let expected = RetryResult::in_progress(first.operation_id());
                        assert_eq!(f.execute().await?, expected);
                        Ok(())
                    })
                }),
            );
            held.await.unwrap();
            assert_eq!(f.checks.verify.calls(), 0);
            assert_eq!(f.prepared.get(), 1);
        })
        .await;
    });
}

#[test]
fn retains_catalog_timeout_for_another_lookup() {
    for variant in ["fresh", "no-key", "principal", "workspace", "kind"] {
        local(async {
            let f = fixture();
            f.execute().await.unwrap();
            let mut scope = scope();
            let mut key = Some("same");
            match variant {
                "fresh" => key = Some("new"),
                "no-key" => key = None,
                "principal" => scope.principal_id = "bob".to_owned(),
                "workspace" => scope.workspace_id = "other".to_owned(),
                _ => scope.kind = RetryOperationKind::RequestSubmit,
            }
            f.with_cursor_barrier(async || {
                let canonical = stringify(&command());
                let claimed = f.claims.store.claim(&scope, key, command(), &canonical, None).await;
                let error = refused(claimed, ErrorCode::StoreLockTimeout);
                assert_eq!(error.details().unwrap()["timeoutMs"], 100, "{variant}");
                assert_eq!(f.prepared.get(), 1);
            })
            .await;
        });
    }
}

#[test]
fn retains_catalog_timeout_for_an_unfinished_record() {
    for phase in [RetryPhase::Claimed, RetryPhase::Bound] {
        local(async {
            let f = fixture();
            let store = &f.claims.store;
            let canonical = stringify(&command());
            let scope = scope();
            let first = store.claim(&scope, Some("same"), command(), &canonical, None);
            let first = first.await.unwrap().record;
            if phase == RetryPhase::Bound {
                let id = first.operation_id.clone();
                let bound = RetryRecord {
                    phase,
                    binding: Some(binding("admissionId", &id)),
                    ..first
                };
                let write = store.lock(&id, Box::new(|| Box::pin(async { store.write(&bound).await })));
                write.await.unwrap();
            }
            f.with_cursor_barrier(async || {
                refused(f.execute().await, ErrorCode::StoreLockTimeout);
                assert_eq!(f.prepared.get(), 0);
            })
            .await;
        });
    }
}

/// `/^admission-retry-[a-f0-9-]{36}$/`: the sealed record of a claim.
fn is_material(id: &str) -> bool {
    id.strip_prefix("admission-retry-").is_some_and(|rest| {
        rest.len() == 36
            && rest
                .bytes()
                .all(|byte| matches!(byte, b'a'..=b'f' | b'0'..=b'9' | b'-'))
    })
}

#[test]
fn fails_closed_for_a_missing_or_invalid_part_of_the_lookup() {
    for variant in [
        "salt-missing",
        "salt-invalid",
        "mapping-missing",
        "mapping-invalid",
        "scope-mismatch",
        "material-missing",
        "material-invalid",
        "pointer-missing",
        "pointer-invalid",
    ] {
        local(async {
            let f = fixture();
            let first = f.execute().await.unwrap();
            let pointer = format!("admission-retries/{}.json", first.operation_id());
            let changed = Rc::new(Cell::new(0));
            match variant {
                "pointer-missing" => std::fs::remove_file(f.dir.join(&pointer)).unwrap(),
                "pointer-invalid" => drop(f.dir.write(&pointer, r#"{"operationId":"invalid"}"#)),
                _ => {
                    let changed = changed.clone();
                    f.claims.tap.read_generation.replace(Some(Rc::new(move |id, stored| {
                        let (own, answer) = match variant {
                            "salt-missing" => (id == "admission-retry-lookup", None),
                            "salt-invalid" => (id == "admission-retry-lookup", Some(json!({ "salt": "invalid" }))),
                            "mapping-missing" => (id.starts_with("admission-retry-key-"), None),
                            "mapping-invalid" => (
                                id.starts_with("admission-retry-key-"),
                                Some(json!({ "operationId": "invalid" })),
                            ),
                            "material-missing" => (is_material(id), None),
                            "material-invalid" => (is_material(id), Some(json!({ "invalid": true }))),
                            _ => {
                                let mut record = stored.clone();
                                if let Some(record) = record.as_mut().filter(|_| is_material(id)) {
                                    record["scope"]["principalId"] = "bob".into();
                                }
                                (is_material(id), record)
                            }
                        };
                        changed.set(changed.get() + usize::from(own));
                        if own { answer } else { stored }
                    })));
                }
            }
            f.with_cursor_barrier(async || {
                refused(f.execute().await, ErrorCode::StoreLockTimeout);
                assert_eq!(f.prepared.get(), 1);
            })
            .await;
            assert_eq!(changed.get() > 0, !variant.starts_with("pointer-"), "{variant}");
        });
    }
}

#[test]
fn refuses_actual_protected_ciphertext_corruption_without_repairing_it() {
    local(async {
        let f = fixture();
        let first = f.execute().await.unwrap();
        let pointer = f.dir.read(&format!("admission-retries/{}.json", first.operation_id()));
        let pointer = parse(&pointer).unwrap();
        let sealed = format!(
            "private-execution/admission-retry-{}.generation.json",
            text(&pointer, "/ref")
        );
        assert!(f.dir.join(&sealed).exists());
        f.dir.write(&sealed, r#"{"corrupt":true}"#);
        f.with_cursor_barrier(async || {
            refused(f.execute().await, ErrorCode::StoreLockTimeout);
            assert_eq!(f.prepared.get(), 1);
        })
        .await;
    });
}

/// The fallback's own read is inside the store, so only the engine's is seen here. That the answer is
/// not the catalog's timeout says that the fallback had found the record before.
#[test]
fn reloads_the_record_under_its_operation_mutex_after_fallback_lookup() {
    local(async {
        let f = fixture();
        f.execute().await.unwrap();
        f.with_cursor_barrier(async || {
            f.claims.tap.read_claim.replace(Some(Rc::new(|_| None)));
            refused(f.execute().await, ErrorCode::RunState);
            assert_eq!(f.claims.tap.times(&Call::ReadClaim), 1);
            assert_eq!(f.checks.verify.calls(), 0);
            assert_eq!(f.prepared.get(), 1);
        })
        .await;
    });
}

#[test]
fn does_not_fall_back_for_a_timeout_thrown_inside_catalog_fresh_validation() {
    local(async {
        let f = fixture();
        let refusal = || orrery_base::OrreryError::new(ErrorCode::StoreLockTimeout, "validator timeout");
        let canonical = stringify(&command());
        let validate = Box::new(|| Box::pin(async { Err(refusal()) }) as _);
        let scope = scope();
        let claimed = f
            .claims
            .store
            .claim(&scope, Some("same"), command(), &canonical, Some(validate));
        let error = refused(claimed.await, ErrorCode::StoreLockTimeout);
        assert_eq!(error.message(), "validator timeout");
        // Initial salt creation/reread and one scoped lookup only; no fallback reads.
        let reads = f.claims.tap.count(|call| matches!(call, Call::GetGeneration(_)));
        assert_eq!(reads, 3);
        assert_eq!(f.claims.batch().await, Vec::<String>::new());
    });
}
