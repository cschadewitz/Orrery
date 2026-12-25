//! Submissions that repeat a key: they are admitted once, whatever was lost on the way. From
//! packages/engine/test/admission-retry.test.ts, admission-retry-expired.test.ts and
//! admission-retry-fresh-validation.test.ts, the parts about Requests. What the claims do for every
//! operation is in tests/admission_retry.rs.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_js::json::to_value;
use orrery_model::admission_retry::{RetryOptions, RetryPhase, RetryResult, RetryTombstones as _};
use orrery_model::submission::SubmissionResult;
use orrery_plan::AdmissionStore as _;
use orrery_testkit::claims::MemoryRetryClaims;
use orrery_testkit::local;
use pretty_assertions::{assert_eq, assert_ne};
use tokio::sync::Notify;

use crate::faults::When;
use crate::fixture::*;
use crate::retry_fixture::*;

// A reservation of a Request.

fn memory_claims() -> Rc<MemoryRetryClaims> {
    Rc::new(MemoryRetryClaims::new(Rc::new(Faults)))
}

#[test]
fn reuses_the_original_admission_after_a_lost_response_and_a_change_of_generation() {
    local(async {
        let f = Fixture::new().await;
        let own = Keyed::new(&f, launching(&f.launches), memory_claims(), true);
        let first = own.submit(json!({})).await.unwrap();
        receipt(&first);
        f.launches.generation.replace("changed".to_owned());
        let same = command(json!({ "vars": {} }));
        let rotated = f.authority.with_credential("rotated");
        let again = own.service.submit_retry(&same, keyed("same-intent"), rotated);
        assert_eq!(again.await.unwrap(), replayed(&first));
        // Fresh validation and preparation each capture; accepted replay does neither.
        assert_eq!(f.launches.captured.get(), 2);
        assert_eq!(f.stores.requests.list().await.unwrap().len(), 1);
        assert_eq!(f.engine.list_runs().await.len(), 1);
    });
}

#[test]
fn recovers_a_sealed_preparation_whose_admission_index_was_never_written() {
    local(async {
        let f = Fixture::new().await;
        let own = Keyed::new(&f, launching(&f.launches), memory_claims(), true);
        f.admissions.documents.fail_next_put(When::Before);
        assert_eq!(refused(own.submit(json!({})).await), ErrorCode::StoreWrite);
        let second = own.submit(json!({})).await.unwrap();
        receipt(&second);
        assert_eq!(f.stores.requests.list().await.unwrap().len(), 1);
        assert_eq!(f.engine.list_runs().await.len(), 1);
    });
}

/// A submission without a key may be of any size, and its command is compared within the bounds of a retry
/// command (256 KiB, depth 32): past them its claim answers only with where the admission is.
#[test]
fn a_command_past_the_bounds_of_a_retry_is_only_to_be_inspected_by_its_admission() {
    local(async {
        let deep = (0..40).fold(json!(1), |inner, _| json!({ "deep": inner }));
        let big = json!({ "body": "x".repeat(300 * 1024) });
        let deep = json!({ "vars": { "deep": deep } });
        for (changes, answers) in [(json!({}), true), (big, false), (deep, false)] {
            let f = Fixture::new().await;
            let own = Keyed::new(&f, launching(&f.launches), memory_claims(), true);
            let submitted = command(changes);
            let first = own
                .service
                .submit_retry(&submitted, RetryOptions::default(), f.authority.clone())
                .await
                .unwrap();
            let (admission_id, request_id, run_id) = receipt(&first);
            let operation_id = first.operation_id();
            for again in [own.inspect(operation_id).await, own.reconcile(operation_id).await] {
                if answers {
                    assert!(matches!(again, Ok(RetryResult::Resolved { .. })), "{again:?}");
                    continue;
                }
                let error = again.unwrap_err();
                assert_eq!(*error.code(), ErrorCode::RunState);
                assert_eq!(
                    error.message(),
                    "Request admission acceptance is unavailable; inspect the original admission"
                );
                let details = json!({
                    "operationId": operation_id,
                    "admissionId": admission_id,
                    "requestId": request_id,
                    "runId": run_id,
                });
                assert_eq!(to_value(&error.details()), details);
            }
        }
    });
}

// A compacted claim (#399) of a submission that named no workflow: it resolved to the program's
// default workflow, `program`.

async fn compactable(folder: &Folder) -> (Fixture, Rc<MemoryRetryClaims>, Keyed) {
    let f = Fixture::open(folder.path(), Options::default()).await;
    let store = memory_claims();
    let own = Keyed::new(&f, launching(&f.launches), store.clone(), true);
    (f, store, own)
}

#[test]
fn an_expired_submission_rechecks_the_grant_of_the_resolved_workflow_before_any_answer() {
    local(async {
        let folder = Folder::new();
        let (f, store, own) = compactable(&folder).await;
        let first = own.submit(json!({})).await.unwrap();
        let (admission_id, request_id, run_id) = receipt(&first);
        let operation_id = first.operation_id();
        store.compact(operation_id);
        // The tombstone kept no workflow: only the admission names the resolved one.
        let tomb = store.tombstone(operation_id).await.unwrap().unwrap();
        assert_eq!(to_value(&tomb.grants), json!({}));

        // Revoke the resolved workflow's grant.
        let different = || json!({ "body": "different" });
        let granted = f
            .authority
            .check
            .replace(Rc::new(|command| match command.workflow_id.as_deref() {
                Some("program") => Err(OrreryError::new(
                    ErrorCode::WorkflowNotFound,
                    "workflow program is not granted",
                )),
                _ => Ok(()),
            }));
        let hidden = ErrorCode::WorkflowNotFound;
        assert_eq!(refused(own.submit(json!({})).await), hidden);
        assert_eq!(refused(own.submit(different()).await), hidden);
        assert_eq!(refused(own.inspect(operation_id).await), hidden);
        assert_eq!(refused(own.reconcile(operation_id).await), hidden);
        assert_eq!(refused(own.find().await), hidden);

        // Granted again: the same answers a retained claim's caller would get.
        f.authority.check.replace(granted);
        let details = json!({
            "operationId": operation_id, "admissionId": admission_id, "requestId": request_id, "runId": run_id,
        });
        let assert_expired = |error: OrreryError| {
            assert_eq!(*error.code(), ErrorCode::RetryExpired);
            assert_eq!(to_value(&error.details()), details);
        };
        assert_expired(own.submit(json!({})).await.unwrap_err());
        assert_eq!(refused(own.submit(different()).await), ErrorCode::RetryConflict);
        assert_expired(own.inspect(operation_id).await.unwrap_err());
        assert_expired(own.reconcile(operation_id).await.unwrap_err());
    });
}

#[test]
fn an_expired_submission_is_refused_when_the_admission_that_resolved_its_workflow_is_gone() {
    local(async {
        let folder = Folder::new();
        let (f, store, own) = compactable(&folder).await;
        let first = own.submit(json!({})).await.unwrap();
        let (admission_id, ..) = receipt(&first);
        store.compact(first.operation_id());
        f.admissions.records().delete(&admission_id).await.unwrap();
        assert_eq!(refused(own.submit(json!({})).await), ErrorCode::RunState);
        assert_eq!(refused(own.inspect(first.operation_id()).await), ErrorCode::RunState);
    });
}

// Fresh validation: a submission that was never valid does not use up its key.

async fn strict() -> Retrying {
    Retrying::open(Options {
        strict_inputs: true,
        ..Options::default()
    })
    .await
}

impl Retrying {
    async fn assert_no_admission(&self, before: &Snapshot) {
        // Also proves that a rejected validator releases the catalog mutex and leaves no journal or key
        // pointer.
        let left: Vec<String> = self.folder.read_all("admission-retries").into_keys().collect();
        assert_eq!(left, Vec::<String>::new());
        assert_eq!(self.own.store.batch().await.unwrap(), Vec::<String>::new());
        self.f.assert_untouched().await;
        self.assert_quiet();
        // The existing shared store may initialize its lookup salt, never a sealed claim or launch
        // material.
        let salt = "private-execution/admission-retry-lookup.generation.json";
        let written = before.changed(&self.folder);
        assert!(written.iter().all(|name| name == salt), "{written:?}");
    }

    /// Nothing was admitted or started, not even in vain.
    fn assert_quiet(&self) {
        assert_eq!(self.f.authority.admitted.get(), 0);
        assert_eq!(self.launches.started.get(), 0);
        assert_eq!(self.f.engine.driven.get(), 0);
    }

    /// One submission was admitted, by one start of a run that nobody drove.
    async fn assert_admitted_once(&self, operation_id: &str) {
        assert_eq!(self.own.store.batch().await.unwrap(), [operation_id]);
        assert_eq!(self.runs().await.len(), 1);
        assert_eq!(self.f.stores.requests.list().await.unwrap().len(), 1);
        assert_eq!(self.launches.started.get(), 1);
        assert_eq!(self.f.engine.driven.get(), 0);
    }
}

#[test]
fn refuses_what_is_stale_or_invalid_before_publication_then_admits_the_corrected_same_key_once() {
    local(async {
        for (patch, code) in [
            (
                json!({ "expectedConfigGeneration": "stale-generation" }),
                ErrorCode::ConfigStale,
            ),
            (
                json!({ "expectedWorkflowRevision": "stale-revision" }),
                ErrorCode::WorkflowInvalid,
            ),
            (
                json!({ "vars": { "unknown": "invalid" } }),
                ErrorCode::WorkflowInputInvalid,
            ),
        ] {
            let r = strict().await;
            let before = r.snapshot();
            assert_eq!(refused(r.own.submit(patch).await), code);
            r.assert_no_admission(&before).await;
            let first = r.own.submit(json!({})).await.unwrap();
            receipt(&first);
            assert_ne!(first, replayed(&first));
            assert_eq!(r.own.submit(json!({})).await.unwrap(), replayed(&first));
            r.assert_admitted_once(first.operation_id()).await;
            assert_eq!(r.f.admissions.records().list().await.unwrap().len(), 1);
        }
    });
}

#[test]
fn refuses_an_unsupported_provider_without_consuming_the_key() {
    local(async {
        let r = strict().await;
        let before = r.snapshot();
        r.launches.next.borrow_mut().push_back(Next::Uncorrelated);
        assert_eq!(refused(r.own.submit(json!({})).await), ErrorCode::NotSupported);
        r.assert_no_admission(&before).await;
        receipt(&r.own.submit(json!({})).await.unwrap());
        assert_eq!(r.runs().await.len(), 1);
    });
}

#[test]
fn rechecks_revoked_authority_after_fresh_validation_before_publishing() {
    local(async {
        let r = strict().await;
        let before = r.snapshot();
        let revoked = Rc::new(Cell::new(false));
        let (asked, revoke) = (revoked.clone(), revoked.clone());
        r.f.authority.check.replace(Rc::new(move |_| {
            if asked.get() {
                return Err(OrreryError::new(ErrorCode::RunState, "Authority revoked"));
            }
            Ok(())
        }));
        let checked = Next::Checked(Rc::new(move || revoke.set(true)));
        r.launches.next.borrow_mut().push_back(checked);
        let error = r.own.submit(json!({})).await.unwrap_err();
        assert_eq!(error.message(), "Authority revoked");
        assert!(revoked.get());
        r.assert_no_admission(&before).await;
        revoked.set(false);
        receipt(&r.own.submit(json!({})).await.unwrap());
        assert_eq!(r.runs().await.len(), 1);
    });
}

#[test]
fn replays_an_accepted_intent_and_rejects_a_changed_one_after_the_generation_moved() {
    local(async {
        let r = strict().await;
        let generations = &r.f.launches.generations;
        let snapshot = generations.current().snapshot.clone();
        let pinned = |vars: Option<Json>| {
            let mut patch = json!({ "expectedConfigGeneration": snapshot.id });
            if let Some(vars) = vars {
                patch["vars"] = vars;
            }
            patch
        };
        let first = r.own.submit(pinned(None)).await.unwrap();
        receipt(&first);
        let config = to_value(&snapshot.config);
        let applied = generations
            .apply(Some(&config), "new-config-revision", &snapshot.id, false, &|| {
                Box::pin(async { Ok(()) })
            })
            .await
            .unwrap();
        assert_eq!(to_value(&applied.outcome), "applied");
        assert_ne!(generations.current().snapshot.id, snapshot.id);

        let (captured, admitted) = (r.launches.captured.get(), r.f.authority.admitted.get());
        let before = r.snapshot();
        assert_eq!(r.own.submit(pinned(None)).await.unwrap(), replayed(&first));
        let changed = pinned(Some(json!({ "token": "changed" })));
        assert_eq!(refused(r.own.submit(changed).await), ErrorCode::RetryConflict);
        assert_eq!(before.changed(&r.folder), Vec::<String>::new());
        assert_eq!(r.launches.captured.get(), captured);
        assert_eq!(r.f.authority.admitted.get(), admitted);
        r.assert_admitted_once(first.operation_id()).await;
    });
}

#[test]
fn serializes_compatible_callers_through_separate_claim_stores_and_publishes_once() {
    local(async {
        let r = strict().await;
        let other = r.another(2_000);
        let (first, second) = tokio::join!(r.own.submit(json!({})), other.submit(json!({})));
        let (mut first, mut second) = (first.unwrap(), second.unwrap());
        assert_eq!(first.operation_id(), second.operation_id());
        // A contender may exhaust the bounded lock wait before the owner publishes. Once both calls
        // finish, the same key must converge without another admission.
        for (answer, service) in [(&mut first, &r.own), (&mut second, &other)] {
            if matches!(answer, RetryResult::InProgress { .. }) {
                *answer = service.submit(json!({})).await.unwrap();
            }
        }
        assert_eq!(receipt(&first), receipt(&second));
        assert_eq!(first.operation_id(), second.operation_id());
        r.assert_admitted_once(first.operation_id()).await;
        assert_eq!(r.launches.captured.get(), 2);
    });
}

#[test]
fn bounds_a_contender_of_a_held_owner_and_rechecks_its_authority_on_the_same_key() {
    local(async {
        for revoked in [false, true] {
            let r = Rc::new(strict().await);
            // Only the contender's wait is shortened: it spends all of it, because the owner is held
            // until it gives up. The owner's service keeps the fixture's two seconds.
            let other = r.another(150);
            // Fresh validation succeeds. Hold the preparation under the operation's lock until the
            // contender has given up.
            let (entered, release) = (Rc::new(Notify::new()), Rc::new(Notify::new()));
            let held = Next::Held {
                entered: entered.clone(),
                release: release.clone(),
            };
            r.launches.next.borrow_mut().extend([Next::Nothing, held]);
            let submitting = r.clone();
            let owner = tokio::task::spawn_local(async move { submitting.own.submit(json!({})).await });
            entered.notified().await;
            assert!(!owner.is_finished());
            let contender = other.submit(json!({})).await.unwrap();
            release.notify_one();
            let first = owner.await.unwrap().unwrap();
            receipt(&first);
            assert_ne!(first, replayed(&first));
            assert_eq!(contender, RetryResult::in_progress(first.operation_id()));

            let record = r.own.store.read(first.operation_id()).await.unwrap();
            if revoked {
                let left = Cell::new(true);
                r.f.authority.check.replace(Rc::new(move |_| {
                    if left.take() {
                        let message = "Authority revoked after contention";
                        return Err(OrreryError::new(ErrorCode::RunState, message));
                    }
                    Ok(())
                }));
                let error = other.submit(json!({})).await.unwrap_err();
                assert_eq!(error.message(), "Authority revoked after contention");
            } else {
                assert_eq!(other.submit(json!({})).await.unwrap(), replayed(&first));
            }
            assert_eq!(r.own.store.read(first.operation_id()).await.unwrap(), record);
            r.assert_admitted_once(first.operation_id()).await;
            assert_eq!(r.launches.captured.get(), 2);
        }
    });
}

#[test]
fn keeps_the_uncertainty_when_the_second_validation_fails_after_publication() {
    local(async {
        let r = strict().await;
        r.launches.next.borrow_mut().extend([Next::Nothing, Next::Stale]);
        assert_eq!(refused(r.own.submit(json!({})).await), ErrorCode::ConfigStale);
        let operations = r.own.store.batch().await.unwrap();
        let [operation_id] = &operations[..] else {
            panic!("one claim: {operations:?}");
        };
        let record = r.own.store.read(operation_id).await.unwrap().unwrap();
        assert_eq!(record.phase, RetryPhase::Bound);
        let retried = r.own.submit(json!({})).await.unwrap();
        assert_eq!(retried.operation_id(), operation_id);
        let Some(SubmissionResult::RecoverableFailure { .. }) = retried.result() else {
            panic!("{retried:?}");
        };
        assert_eq!(r.launches.captured.get(), 2);
        let now = r.own.store.read(operation_id).await.unwrap().unwrap();
        assert_eq!(now.binding, record.binding);
        r.f.assert_untouched().await;
        r.assert_quiet();
    });
}
