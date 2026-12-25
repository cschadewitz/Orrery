//! From packages/engine/test/revision-receipt-recovery.test.ts. Cached retry records are projections:
//! acceptance still requires the protected run journal's marker.

use std::cell::Cell;
use std::rc::Rc;

use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::revision::input::{RevisionInputServices, RevisionServiceOptions};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json::to_value;
use orrery_model::admission_retry::{RetryClaims as _, RetryOperationKind, RetryOptions, RetryPhase, RetryRecord};
use orrery_model::{OrreryEvent, OrreryEventPayload};
use orrery_testkit::claims::{ScriptedOperation, binding};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::admission::{Faults, path_of, refused, run_state};
use crate::support::revision::{Composition, Fixture, Party, again, receipt, replacement, stale};

async fn fixture() -> Rc<Fixture> {
    Fixture::new(Composition::Registered).await
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Inspect,
    Replay,
    Reconcile,
}

const MODES: [Mode; 3] = [Mode::Inspect, Mode::Replay, Mode::Reconcile];

async fn retry(f: &Fixture, operation_id: &str, mode: Mode) -> Result<Json> {
    match mode {
        Mode::Inspect => {
            let answer = f.claims.inspect(operation_id, &*f.authority).await;
            answer.map(|answer| to_value(&answer))
        }
        Mode::Replay => f.submit().await.map(|answer| to_value(&answer)),
        Mode::Reconcile => {
            let answer = f.claims.reconcile(operation_id, f.authority.clone()).await;
            answer.map(|answer| to_value(&answer))
        }
    }
}

#[track_caller]
fn assert_uncertain<T: std::fmt::Debug>(answer: Result<T>) {
    let error = refused(answer, ErrorCode::RunState);
    let reason = error.detail("reason");
    assert_eq!(reason, Some(&json!("revision-publication-uncertain")), "{error:?}");
}

#[track_caller]
fn assert_fails<T: std::fmt::Debug>(answer: Result<T>, message: &str) {
    assert_eq!(answer.unwrap_err().message(), message);
}

fn decides(event: &&OrreryEvent) -> bool {
    matches!(&event.payload, OrreryEventPayload::RevisionRecorded(recorded) if recorded.decision.is_some())
}

#[test]
fn reauthenticates_and_synchronizes_accepted_inspection_and_replay_without_running_the_operation() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let before = f.log();
        f.spies.clear();
        let asked = f.person.mutate.calls();
        for mode in [Mode::Inspect, Mode::Replay] {
            let answer = retry(&f, first.operation_id(), mode).await.unwrap();
            assert_eq!(answer, to_value(&again(&first)), "{mode:?}");
        }
        assert!(f.spies.synchronize.calls() > 0);
        assert!(f.person.mutate.seen()[asked..].contains(&json!("run")));
        f.spies.assert_no_effects();
        assert_eq!(f.log(), before);
        assert!(!before.contains("PRIVATE CORRECTION"));
    });
}

#[test]
fn refuses_if_the_commit_marker_was_rewound_without_recovering_or_republishing() {
    for mode in MODES {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            f.rewrite_log(&f.before_commit);
            f.spies.clear();
            assert_uncertain(retry(&f, first.operation_id(), mode).await);
            f.spies.assert_no_effects();
            assert_eq!(f.log(), f.before_commit);
            assert_eq!(f.claim(first.operation_id()).await.phase, RetryPhase::Accepted);
        });
    }
}

#[test]
fn refuses_if_all_authoritative_revision_markers_are_missing() {
    for mode in MODES {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            f.rewrite_log(&f.before_boundary);
            f.spies.clear();
            assert_uncertain(retry(&f, first.operation_id(), mode).await);
            f.spies.assert_no_effects();
            assert_eq!(f.log(), f.before_boundary);
        });
    }
}

#[test]
fn propagates_journal_synchronization_failure_from_a_cached_answer_without_effects() {
    for mode in MODES {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            f.spies.clear();
            let failure = OrreryError::new(ErrorCode::StoreWrite, "sync failed");
            f.spies.synchronize.before_next(async |()| Err(failure));
            assert_fails(retry(&f, first.operation_id(), mode).await, "sync failed");
            f.spies.assert_no_effects();
        });
    }
}

#[test]
fn checks_current_authority_and_resource_access_before_a_cached_answer_touches_the_journal() {
    for mode in MODES {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            f.spies.clear();
            f.authority.check.refuse_once(run_state("authority revoked"));
            assert_fails(retry(&f, first.operation_id(), mode).await, "authority revoked");
            f.person.mutate.refuse_once(run_state("resource revoked"));
            assert_fails(retry(&f, first.operation_id(), mode).await, "resource revoked");
            assert_eq!(f.spies.journal.calls(), 0);
            f.spies.assert_no_effects();
        });
    }
}

#[test]
fn rechecks_resource_access_after_acquiring_the_journal_fence() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let person = f.person.clone();
        f.spies.journal.before_next(async move |()| {
            person.mutate.refuse(run_state("revoked while waiting"));
            Ok(())
        });
        f.spies.clear();
        let answer = retry(&f, first.operation_id(), Mode::Inspect).await;
        assert_fails(answer, "revoked while waiting");
        f.spies.assert_no_effects();
    });
}

#[test]
fn refuses_a_mismatch_in_the_accepted_claim() {
    fn result(record: &mut RetryRecord) -> &mut Json {
        record.result.as_mut().unwrap()
    }
    fn bind(record: &mut RetryRecord, name: &str) {
        let binding = record.binding.as_mut().unwrap();
        assert!(binding.insert(name.to_owned(), json!("other")).is_some());
    }
    let corrupted: [(&str, fn(&mut RetryRecord)); 7] = [
        ("receipt identity", |record| {
            result(record)["revisionId"] = json!("other")
        }),
        ("receipt state", |record| result(record)["state"] = json!("delivered")),
        ("receipt target", |record| {
            result(record)["target"]["runId"] = json!("other")
        }),
        ("missing receipt", |record| record.result = None),
        ("binding identity", |record| bind(record, "revisionId")),
        ("binding attempt", |record| bind(record, "attemptId")),
        ("missing binding", |record| record.binding = None),
    ];
    for (name, corrupt) in corrupted {
        local(async {
            let f = fixture().await;
            let first = f.submit().await.unwrap();
            let mut record = f.claim(first.operation_id()).await;
            corrupt(&mut record);
            // The normal claim-store CAS already prevents a binding rewrite. Inject a stale
            // authenticated projection at its read seam to exercise the additional verifier.
            f.spies.claim_read.replace(Some(record));
            let before = f.log();
            f.spies.clear();
            for mode in MODES {
                println!("{name}, {mode:?}");
                assert_uncertain(retry(&f, first.operation_id(), mode).await);
            }
            f.spies.assert_no_effects();
            assert_eq!(f.log(), before);
        });
    }
}

#[test]
fn verifies_an_accepted_claim_after_both_the_runtime_and_retry_service_restart() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let restarted = Party::over(&path_of(&f.dir), Composition::Registered);
        let inspect = async || restarted.claims.inspect(first.operation_id(), &*f.authority).await;
        assert_eq!(to_value(&inspect().await.unwrap()), to_value(&again(&first)));
        f.rewrite_log(&f.before_commit);
        assert_uncertain(inspect().await);
        assert_eq!(f.log(), f.before_commit);
    });
}

#[test]
fn registers_factory_operations_with_live_request_scope_and_refuses_unscoped_receipt_lookup() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let claims = Rc::new(RegisteredRetryClaims::new(
            f.claim_store.clone(),
            Rc::new(Faults::Retry),
        ));
        let options = RevisionServiceOptions {
            journal: f.journal.clone(),
            read_journal: None,
            assert_retry_fence: None,
            stale: stale(),
            now: None,
        };
        let factory = RevisionInputServices::new(options, claims.clone());
        factory.register(&claims).unwrap();
        let service = factory.for_access(f.person.clone());
        let submit = async || {
            let retry = RetryOptions::keyed("submit");
            service.submit(&f.command, retry, f.authority.clone()).await
        };
        assert_eq!(submit().await.unwrap(), again(&first));
        let unscoped = claims.inspect(first.operation_id(), &*f.authority).await;
        assert_fails(unscoped, "Revision operation has no authenticated scope");
        f.person.mutate.refuse(run_state("resource revoked"));
        assert_fails(submit().await, "resource revoked");
    });
}

#[test]
fn continues_explicit_recovery_for_a_valid_accepted_revision_without_another_marker() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let before = f.log();
        let reconciled = retry(&f, first.operation_id(), Mode::Reconcile).await.unwrap();
        assert_eq!(reconciled, to_value(&again(&first)));
        assert_eq!(f.spies.submit.prepare.calls(), 1);
        assert_eq!(f.spies.submit.recover.calls(), 1);
        assert_eq!(f.log(), before);
    });
}

#[test]
fn preserves_cached_and_explicit_recovery_behavior_for_registrations_without_a_verifier() {
    local(async {
        let f = fixture().await;
        let (prepared, recovered) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (preparing, recovering) = (prepared.clone(), recovered.clone());
        let continued = ScriptedOperation {
            kind: RetryOperationKind::RunContinue,
            prepare: Box::new(move |_, context| {
                preparing.set(preparing.get() + 1);
                Box::pin(async move {
                    context.bind(binding("id", "continued")).await?;
                    Ok(json!({ "id": "continued" }))
                })
            }),
            recover: Box::new(move |_, _| {
                recovering.set(recovering.get() + 1);
                Box::pin(async { Ok(json!({ "id": "continued" })) })
            }),
            validate: None,
        };
        let operation = f.claims.register(Rc::new(continued), None).unwrap();
        let execute = async || {
            let command = json!({ "input": "continue" });
            let retry = RetryOptions::keyed("continue");
            let answer = f.claims.execute(operation.clone(), command, retry, f.authority.clone());
            answer.await.unwrap()
        };
        let result = execute().await;
        let id = result.operation_id();
        assert_eq!(f.claims.inspect(id, &*f.authority).await.unwrap(), again(&result));
        assert_eq!(execute().await, again(&result));
        assert_eq!(recovered.get(), 0);
        let reconciled = f.claims.reconcile(id, f.authority.clone()).await.unwrap();
        assert_eq!(reconciled, again(&result));
        assert_eq!((prepared.get(), recovered.get()), (1, 1));
    });
}

#[test]
fn preserves_original_accepted_receipts_after_replacement_and_verifies_replacement_retries_too() {
    local(async {
        let f = fixture().await;
        let first = f.submit().await.unwrap();
        let command = replacement(receipt(&first), "REPLACEMENT CORRECTION");
        let replace = async || f.replace_as(&command, "replace").await;
        let second = replace().await.unwrap();
        receipt(&second);
        let before = f.log();
        f.spies.clear();
        for mode in [Mode::Replay, Mode::Inspect] {
            let answer = retry(&f, first.operation_id(), mode).await.unwrap();
            assert_eq!(answer, to_value(&again(&first)), "{mode:?}");
        }
        assert_eq!(replace().await.unwrap(), again(&second));
        let inspected = retry(&f, second.operation_id(), Mode::Inspect).await.unwrap();
        assert_eq!(inspected, to_value(&again(&second)));
        f.spies.assert_no_effects();
        assert_eq!(f.log(), before);
        let lines: Vec<_> = before.trim_end().split('\n').collect();
        let without_replacement = lines[..lines.len() - 1].join("\n") + "\n";
        f.rewrite_log(&without_replacement);
        assert_uncertain(replace().await);
        for mode in [Mode::Inspect, Mode::Reconcile] {
            assert_uncertain(retry(&f, second.operation_id(), mode).await);
        }
        f.spies.assert_no_effects();
        assert_eq!(f.log(), without_replacement);
    });
}

#[test]
fn recovers_acknowledgement_loss_exactly_once() {
    for point in ["bound", "marker", "accepted"] {
        local(async {
            let f = fixture().await;
            let lost = match point {
                "bound" => &f.spies.bound,
                "marker" => &f.spies.append,
                _ => &f.spies.accepted,
            };
            lost.lose_next_answer();
            assert_fails(f.submit().await, "acknowledgement lost");
            let operation_id = f.claimed().await.remove(0);
            let before_inspection = f.log();
            let inspected = retry(&f, &operation_id, Mode::Inspect).await.unwrap();
            let accepted = point == "accepted";
            let state = if accepted { "resolved" } else { "in-progress" };
            assert_eq!(inspected["state"], state, "{point}");
            assert_eq!(f.log(), before_inspection);
            assert_eq!(f.spies.submit.recover.calls(), 0);
            let response = f.submit().await.unwrap();
            receipt(&response);
            assert_eq!(response.operation_id(), operation_id);
            assert_eq!(response, again(&response));
            assert_eq!(f.spies.submit.prepare.calls(), 1);
            assert_eq!(f.spies.submit.recover.calls(), usize::from(!accepted), "{point}");
            let events = f.stores.events.read("run").await.unwrap();
            assert_eq!(events.iter().filter(decides).count(), 1);
        });
    }
}
