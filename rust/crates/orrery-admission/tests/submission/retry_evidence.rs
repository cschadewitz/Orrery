//! A cached acceptance is a projection; reads must keep and verify the original durable evidence. From
//! packages/engine/test/admission-accepted-evidence.test.ts, the parts about Requests.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_js::json::to_value;
use orrery_js::uri::encode_component;
use orrery_model::Request;
use orrery_model::admission_retry::{RetryClaimStore as _, RetryPhase};
use orrery_model::submission::{SubmissionResult, SubmissionService as _};
use orrery_plan::{AdmissionState, AdmissionStore as _};
use orrery_store::EventRange;
use orrery_testkit::claims::MemoryRetryClaims;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::fixture::*;
use crate::retry_fixture::*;

/// With spaces around its title, which a run's Request does not have.
fn private() -> orrery_base::Json {
    json!({ "title": "  Private title  ", "body": "Private body" })
}

async fn open() -> Retrying {
    Retrying::open(Options::default()).await
}

fn assert_unwritten(before: &Snapshot, r: &Retrying, why: &str) {
    assert_eq!(before.changed(&r.folder), Vec::<String>::new(), "{why}");
}

#[test]
fn synchronizes_the_creation_before_accepting_and_replays_the_original_without_writes() {
    local(async {
        let r = open().await;
        let admitted = Rc::new(RefCell::new(Vec::new()));
        let (seen, authority) = (admitted.clone(), r.f.authority.clone());
        r.events.on_sync.replace(Rc::new(move || {
            seen.borrow_mut().push(authority.admitted.get());
            Ok(())
        }));
        let first = r.own.submit(private()).await.unwrap();
        let (admission_id, _, run_id) = receipt(&first);
        assert_eq!(admitted.borrow().first(), Some(&0));
        assert_eq!(r.f.authority.admitted.get(), 1);

        let before = r.snapshot();
        assert_eq!(r.own.submit(private()).await.unwrap(), replayed(&first));
        let inspected = r.own.inspect(first.operation_id()).await.unwrap();
        assert_eq!(to_value(&inspected), to_value(&replayed(&first)));
        let inspected = r.own.service.inspect(&admission_id, r.f.authority.clone()).await;
        assert_eq!(Some(&inspected.unwrap()), first.result());
        assert_unwritten(&before, &r, "");
        assert_eq!(r.f.authority.admitted.get(), 1);
        assert_eq!(r.runs().await, [run_id]);
    });
}

#[test]
fn keeps_its_receipt_when_the_acknowledgement_of_a_committed_retry_is_lost() {
    local(async {
        let r = open().await;
        let store = Rc::new(MemoryRetryClaims::new(Rc::new(Faults)));
        let own = r.under(store.clone());
        store.written.replace(Some(Box::new(|record| match record.phase {
            RetryPhase::Accepted => Err(OrreryError::plain("lost acknowledgement")),
            _ => Ok(()),
        })));
        let error = own.submit(private()).await.unwrap_err();
        assert_eq!(error.message(), "lost acknowledgement");
        let operations = store.batch().await.unwrap();
        let stored = store.read(&operations[0]).await.unwrap().unwrap();
        let before = r.snapshot();
        let replay = own.submit(private()).await.unwrap();
        let (.., run_id) = receipt(&replay);
        assert_eq!(replay, replayed(&replay));
        assert_eq!(replay.operation_id(), stored.operation_id);
        assert_eq!(Some(to_value(&replay.result())), stored.result);
        assert_unwritten(&before, &r, "");
        assert_eq!(r.f.authority.admitted.get(), 1);
        assert_eq!(r.runs().await, [run_id]);
    });
}

/// Damage one piece of the evidence of an accepted admission.
async fn damage(r: &Retrying, fault: &str, admission_id: &str, run_id: &str) {
    let marker = format!("runs/{run_id}.jsonl");
    let private = |name: &str, kind: &str| format!("private-execution/{}.{kind}.json", encode_component(name));
    let policy = format!("admission-execution-policy:{run_id}");
    let first = EventRange {
        limit: Some(1),
        ..EventRange::default()
    };
    let root = r.f.stores.events.read_range(run_id, first).await.unwrap().remove(0);
    match fault {
        "marker-missing" => r.folder.remove(&marker),
        "marker-rewound" => r.folder.write(&marker, ""),
        "marker-tampered" => {
            let mut forged = to_value(&root);
            forged["id"] = "forged-event-id".into();
            r.folder.write(&marker, &format!("{forged}\n"));
        }
        "private-payload" => {
            let payload = root.execution_payload_ref.expect("a sealed payload");
            r.folder.remove(&private(&payload, "payload"));
        }
        "private-inputs" => r.folder.remove(&private(run_id, "inputs")),
        "admission-material" => r.folder.remove(&private(admission_id, "inputs")),
        "policy-binding" => {
            let execution = &r.f.stores.execution;
            let mut forged = execution.get_generation(&policy).await.unwrap().unwrap();
            forged["binding"] = json!({ "kind": "direct", "runId": "wrong-root" });
            r.folder.remove(&private(&policy, "generation"));
            execution.put_generation(&policy, forged).await.unwrap();
        }
        "generation" => {
            let generation = r.f.launches.generations.current();
            r.folder.remove(&private(&generation.snapshot.id, "generation"));
        }
        "definition" => r.folder.remove("private-workflows/program@v1.json"),
        "policy" => r.folder.remove(&private(&policy, "generation")),
        "ownership" => r
            .folder
            .remove(&private(&format!("fixture-owner:{run_id}"), "generation")),
        _ => unreachable!("{fault}"),
    }
}

#[test]
fn refuses_damaged_evidence_without_repairing_it_or_changing_the_identity() {
    local(async {
        for fault in [
            "marker-missing",
            "marker-rewound",
            "marker-tampered",
            "private-payload",
            "private-inputs",
            "admission-material",
            "policy-binding",
            "generation",
            "definition",
            "policy",
            "ownership",
        ] {
            let r = open().await;
            let first = r.own.submit(private()).await.unwrap();
            let (admission_id, request_id, run_id) = receipt(&first);
            damage(&r, fault, &admission_id, &run_id).await;
            let before = r.snapshot();
            let refusals = [
                r.own.submit(private()).await.map(drop),
                r.own.inspect(first.operation_id()).await.map(drop),
            ];
            for refusal in refusals {
                let error = refusal.expect_err(fault);
                assert_eq!(*error.code(), ErrorCode::RunState, "{fault}");
                let details = json!({
                    "operationId": first.operation_id(),
                    "admissionId": admission_id,
                    "requestId": request_id,
                    "runId": run_id,
                });
                assert_eq!(to_value(&error.details()), details, "{fault}");
            }
            let inspected = r.own.service.inspect(&admission_id, r.f.authority.clone()).await;
            let inspected = inspected.unwrap();
            assert_incomplete(&inspected);
            let shown = to_value(&inspected);
            for (name, id) in [
                ("admissionId", &admission_id),
                ("requestId", &request_id),
                ("runId", &run_id),
            ] {
                assert_eq!(shown[name], *id, "{fault}");
            }
            let record = r.f.admissions.records().get(&admission_id).await.unwrap().unwrap();
            assert_eq!(record.state, AdmissionState::Accepted);
            assert_eq!(record.run_id.as_ref(), Some(&run_id));
            assert_unwritten(&before, &r, fault);
            assert_eq!(r.f.authority.admitted.get(), 1, "{fault}");
        }
    });
}

#[test]
fn refuses_a_missing_or_changed_link_to_the_program_root_without_restoring_it() {
    local(async {
        for program_run_id in [None, Some("wrong-root".to_owned())] {
            let r = open().await;
            let first = r.own.submit(private()).await.unwrap();
            let (admission_id, request_id, run_id) = receipt(&first);
            let requests = &r.f.stores.requests;
            let stored = requests.get(&request_id).await.unwrap().unwrap();
            let changed = Request {
                program_run_id,
                ..stored
            };
            requests.put(changed).await.unwrap();
            let before = r.snapshot();
            let inspected = r.own.service.inspect(&admission_id, r.f.authority.clone()).await;
            let SubmissionResult::RecoverableFailure { run_id: shown, .. } = inspected.unwrap() else {
                panic!("accepted without its link");
            };
            assert_eq!(shown, Some(run_id));
            assert_eq!(refused(r.own.submit(private()).await), ErrorCode::RunState);
            assert_unwritten(&before, &r, "");
            assert_eq!(r.f.authority.admitted.get(), 1);
        }
    });
}

#[test]
fn rechecks_the_current_authority_when_a_cached_receipt_is_inspected() {
    local(async {
        let r = open().await;
        let first = r.own.submit(private()).await.unwrap();
        receipt(&first);
        let revoked = || OrreryError::new(ErrorCode::RunState, "revoked");
        r.f.authority.check.replace(Rc::new(move |_| Err(revoked())));
        let before = r.snapshot();
        let refusals = [
            r.own.submit(private()).await.map(drop),
            r.own.inspect(first.operation_id()).await.map(drop),
        ];
        for refusal in refusals {
            assert_eq!(refused(refusal), ErrorCode::RunState);
        }
        assert_unwritten(&before, &r, "");
        assert_eq!(r.f.authority.admitted.get(), 1);
    });
}

#[test]
fn a_creation_that_cannot_be_synchronized_stays_uncertain_without_ownership_or_policy() {
    local(async {
        let r = open().await;
        let failing = || OrreryError::new(ErrorCode::RunState, "synchronization unavailable");
        r.events.on_sync.replace(Rc::new(move || Err(failing())));
        let first = r.own.submit(private()).await.unwrap();
        assert_incomplete(first.result().expect("an answer"));
        let runs = r.runs().await;
        let [run_id] = &runs[..] else {
            panic!("one run: {runs:?}");
        };
        assert_eq!(r.f.authority.admitted.get(), 0);
        let policy = format!("admission-execution-policy:{run_id}");
        assert_eq!(r.f.stores.execution.get_generation(&policy).await.unwrap(), None);
        let before = r.snapshot();
        assert_eq!(r.own.submit(private()).await.unwrap(), replayed(&first));
        assert_unwritten(&before, &r, "");
        assert_eq!(r.f.authority.admitted.get(), 0);
        assert_eq!(r.runs().await, runs);
    });
}

#[test]
fn refuses_the_acceptance_when_authority_is_revoked_while_the_marker_is_synchronized() {
    local(async {
        let r = open().await;
        let first = r.own.submit(private()).await.unwrap();
        let (admission_id, request_id, run_id) = receipt(&first);
        let authority = r.f.authority.clone();
        r.events.on_sync.replace(Rc::new(move || {
            let revoked = || OrreryError::new(ErrorCode::RunState, "revoked during synchronization");
            authority.check.replace(Rc::new(move |_| Err(revoked())));
            Ok(())
        }));
        let before = r.snapshot();
        let error = r.own.inspect(first.operation_id()).await.unwrap_err();
        assert_eq!(*error.code(), ErrorCode::RunState);
        let details = json!({
            "operationId": first.operation_id(), "admissionId": admission_id, "requestId": request_id, "runId": run_id,
        });
        assert_eq!(to_value(&error.details()), details);
        assert_unwritten(&before, &r, "");
        assert_eq!(r.f.authority.admitted.get(), 1);
    });
}
