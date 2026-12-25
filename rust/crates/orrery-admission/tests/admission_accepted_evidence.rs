//! Cached acceptance is a projection; reads must retain and verify original durable evidence. The
//! direct cases of packages/engine/test/admission-accepted-evidence.test.ts; a Request's go through
//! `RequestSubmissionService`.

#[path = "support/admission.rs"]
mod support;

use std::rc::Rc;

use orrery_base::{ErrorCode, Json, Result, json};
use orrery_js::json::{parse, stringify, to_value};
use orrery_js::uri::encode_component;
use orrery_model::OrreryEventType;
use orrery_model::admission_retry::{RetryClaimStore as _, RetryPhase};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;
use support::*;

async fn fixture() -> World {
    World::new(Setup {
        on_disk: true,
        ..Setup::default()
    })
    .await
}

async fn submit(f: &World) -> Result<Json> {
    f.admit(&command(), "original-intent").await
}

async fn inspect(f: &World, first: &Json) -> Result<Json> {
    f.service.inspect(text(first, "/operationId"), &f.owner).await
}

#[track_caller]
fn accepted(answer: Result<Json>) -> Json {
    let answer = answer.unwrap();
    let expected = json!({ "state": "resolved", "result": { "state": "accepted" } });
    assert_includes(&answer, expected);
    answer
}

/// The refusal names the receipt that it could not confirm.
#[track_caller]
fn names_the_receipt(refusal: Result<Json>, first: &Json, why: &str) {
    let error = refused(refusal, ErrorCode::RunState);
    let expected = json!({
        "operationId": first["operationId"],
        "admissionId": first["result"]["admissionId"],
        "runId": first["result"]["runId"],
    });
    let details = error.details().unwrap_or_else(|| panic!("{why}: {error:?}"));
    assert_includes(details, expected);
}

#[test]
fn synchronizes_creation_before_accepting_and_replays_original_identities_without_writes() {
    local(async {
        let f = fixture().await;
        let first = accepted(submit(&f).await);
        let calls = f.tap.calls();
        let at = |call: Call| calls.iter().position(|made| *made == call).unwrap();
        assert!(at(Call::Synchronize(OrreryEventType::RunCreated)) < at(Call::OnRunAdmitted));
        f.tap.clear();
        assert_eq!(submit(&f).await.unwrap(), replayed(&first));
        assert_eq!(inspect(&f, &first).await.unwrap(), replayed(&first));
        f.assert_no_writes();
        assert_eq!(f.runs().await, [text(&first, "/result/runId")]);
    });
}

#[test]
fn retains_its_receipt_after_a_committed_retry_acknowledgement_is_lost() {
    local(async {
        let f = fixture().await;
        let accepts = |call: &Call| *call == Call::WriteClaim(RetryPhase::Accepted);
        f.tap.after(failing(accepts, "lost acknowledgement"));
        assert_eq!(submit(&f).await.unwrap_err().message(), "lost acknowledgement");
        let claims = &f.service.claims;
        let ids = claims.batch().await;
        let [operation_id] = ids.as_slice() else {
            panic!("{ids:?}")
        };
        let stored = claims.store.read(operation_id).await.unwrap().unwrap();
        assert_eq!(stored.phase, RetryPhase::Accepted);
        f.tap.clear();
        let replay = accepted(submit(&f).await);
        let expected = json!({ "operationId": operation_id, "replayed": true, "result": stored.result.unwrap() });
        assert_includes(&replay, expected);
        f.assert_no_writes();
        assert_eq!(f.runs().await, [text(&replay, "/result/runId")]);
    });
}

#[test]
fn refuses_damaged_accepted_evidence_without_repairing_or_changing_identity() {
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
        local(async {
            let f = fixture().await;
            let first = accepted(submit(&f).await);
            let run_id = text(&first, "/result/runId");
            let marker = format!("runs/{run_id}.jsonl");
            let policy = format!("admission-execution-policy:{run_id}");
            let remove = |file: &str| std::fs::remove_file(f.dir.join(file)).expect(fault);
            let sealed = |id: &str, kind: &str| format!("private-execution/{}.{kind}.json", encode_component(id));
            match fault {
                "marker-missing" => remove(&marker),
                "marker-rewound" => drop(f.dir.write(&marker, "")),
                "marker-tampered" => {
                    let mut root = parse(f.dir.read(&marker).trim()).unwrap();
                    root["id"] = "forged-event-id".into();
                    f.dir.write(&marker, &format!("{}\n", stringify(&root)));
                }
                "private-payload" => {
                    let root = to_value(&f.events(run_id).await[0]);
                    remove(&sealed(text(&root, "/executionPayloadRef"), "payload"));
                }
                "private-inputs" => remove(&sealed(run_id, "inputs")),
                "admission-material" => {
                    let operation = f.service.claims.record(text(&first, "/operationId")).await;
                    let binding = operation.binding.unwrap();
                    remove(&sealed(binding["materialId"].as_str().unwrap(), "generation"));
                }
                "policy-binding" => {
                    f.tap.read_generation.replace(Some(Rc::new(move |id, stored| {
                        let mut stored = stored?;
                        if id == policy {
                            stored["binding"] = json!({ "kind": "direct", "runId": "wrong-root" });
                        }
                        Some(stored)
                    })));
                }
                "generation" => remove(&sealed(&f.generations().current().snapshot.id, "generation")),
                "definition" => f.tap.hide_definitions.set(true),
                "policy" => remove(&sealed(&policy, "generation")),
                _ => remove(&sealed(&f.owner.record_id(run_id), "generation")),
            }
            f.tap.clear();
            names_the_receipt(submit(&f).await, &first, fault);
            names_the_receipt(inspect(&f, &first).await, &first, fault);
            f.assert_no_writes();
        });
    }
}

#[test]
fn rechecks_current_authority_on_cached_receipt_inspection() {
    local(async {
        let f = fixture().await;
        let first = accepted(submit(&f).await);
        f.owner.check.refuse(run_state("revoked"));
        f.tap.clear();
        refused(submit(&f).await, ErrorCode::RunState);
        refused(inspect(&f, &first).await, ErrorCode::RunState);
        f.assert_no_writes();
    });
}

#[test]
fn keeps_creation_synchronization_failures_uncertain_without_ownership_or_policy() {
    local(async {
        let f = fixture().await;
        f.tap.before(hook(|call| match call {
            Call::Synchronize(_) => Err(run_state("synchronization unavailable")),
            _ => Ok(()),
        }));
        let first = submit(&f).await.unwrap();
        let expected = json!({ "state": "resolved", "result": { "state": "recoverable-failure" } });
        assert_includes(&first, expected);
        let runs = f.runs().await;
        let [run_id] = runs.as_slice() else { panic!("{runs:?}") };
        assert_eq!(f.tap.times(&Call::OnRunAdmitted), 0);
        let policy = format!("admission-execution-policy:{run_id}");
        assert_eq!(f.generation_record(&policy).await, None);
        f.tap.clear();
        assert_eq!(submit(&f).await.unwrap(), replayed(&first));
        f.assert_no_writes();
        assert_eq!(f.runs().await, [run_id.as_str()]);
    });
}

#[test]
fn refuses_acceptance_if_authority_is_revoked_while_synchronizing_an_inspected_marker() {
    local(async {
        let f = fixture().await;
        let first = accepted(submit(&f).await);
        let check = f.owner.check.clone();
        f.tap.after(hook(move |call| {
            if matches!(call, Call::Synchronize(_)) {
                check.refuse(run_state("revoked during synchronization"));
            }
            Ok(())
        }));
        f.tap.clear();
        names_the_receipt(inspect(&f, &first).await, &first, "revoked");
        assert!(f.tap.count(|call| matches!(call, Call::Synchronize(_))) > 0);
        f.assert_no_writes();
    });
}
