//! The public log put back to an earlier state, with evidence of what followed still there.

use std::rc::Rc;

use orrery_admission::revision::input::with_run;
use orrery_base::{Json, json};
use orrery_js::json::{from_value, to_value};
use orrery_js::uri;
use orrery_model::OrreryEventInput;
use orrery_model::revision_input::RevisionState;
use orrery_store::{DurableEventAppend, EventJournal as _, with_ownership};
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::fixture::{Context, Fixture, declare, digest, guard_address, pending, refused, unavailable, uncertain};

#[test]
fn never_reconstructs_a_rewound_commit_from_orphan_private_payloads() {
    local(async {
        let f = Fixture::new().await;
        let before = f.log_bytes();
        let receipt = f.submitted().await;
        f.rewind(&before);
        let journal = f.restarted().journal();
        let record = with_run(&*journal, "run", async |tx| tx.record(&receipt.revision_id).await).await;
        refused(record, uncertain(None));
        assert_eq!(f.log_bytes(), before);
    });
}

#[test]
fn refuses_bound_recovery_after_marker_rewind_without_treating_the_guard_as_acceptance() {
    local(async {
        let f = Fixture::new().await;
        let before = f.log_bytes();
        let context = Context::new("rewound-operation");
        let refusal = || uncertain(Some("rewound-operation"));
        f.prepare("SECRET", &context).await.unwrap();
        f.rewind(&before);
        refused(f.recover("SECRET", &context).await, refusal());
        assert_eq!(f.log_bytes(), before);
        // Changing the retry key or the operation must not bypass the surviving boundary-version guard.
        refused(f.submit("NEW OPERATION").await, refusal());
        assert_eq!(f.log_bytes(), before);
        let journal = f.adapter.journal();
        let committed = with_run(&*journal, "run", async |tx| tx.committed("rewound-operation").await).await;
        refused(committed, refusal());
    });
}

#[test]
fn rejects_declaration_reallocation_after_its_marker_alone_is_removed() {
    local(async {
        let f = Fixture::new().await;
        let marker = f.journal_events().await.remove(0);
        let log = String::from_utf8(f.log_bytes()).unwrap();
        let kept: Vec<_> = log.split('\n').take(usize::try_from(marker.seq).unwrap()).collect();
        f.rewind(format!("{}\n", kept.join("\n")).as_bytes());
        let rc = f.attach().await;
        refused(declare(&f.adapter, &rc).await, uncertain(None));
        assert!(f.journal_events().await.is_empty());
        f.release(&rc).await;
    });
}

#[test]
fn does_not_redispatch_when_scheduling_and_claim_markers_are_rewound_but_their_attempt_guard_survives() {
    local(async {
        let f = Fixture::new().await;
        f.submitted().await;
        let before = f.log_bytes();
        let first = f.destination().await;
        first.claim("First prompt").await.unwrap();
        f.release(&first.rc).await;
        f.rewind(&before);
        let second = f.attach().await;
        refused(f.reserve(&second, "agent").await, uncertain(None));
        f.release(&second).await;
        assert_eq!(f.log_bytes(), before);
    });
}

#[derive(PartialEq)]
enum Format {
    V1,
    V2,
}

/// `it.each(["v2", "v1"])`
async fn confirmed_delivery_rewound(format: Format) {
    let f = Fixture::new().await;
    let receipt = f.submitted().await;
    let target = pending(&receipt);
    let before = f.log_bytes();
    let first = f.destination().await;
    let handoff = first.claim("First prompt").await.unwrap();
    first.hooks.before_send(&handoff).await.unwrap();
    first.hooks.confirm(&handoff).await.unwrap();
    f.release(&first.rc).await;
    if format == Format::V1 {
        let version = receipt.expected_revision.as_str();
        let shared = guard_address(&["run", "boundary-version", &target.destination_id, version]);
        let execution = &f.stores.execution;
        let existing = execution.get_generation(&shared).await.unwrap().unwrap();
        let legacy = json!({
            "version": 1,
            "kind": "revision-publication-guard",
            "runId": "run",
            "operationId": existing["operationId"],
            "correlation": existing["correlation"],
        });
        let address = guard_address(&["run", "transition", &receipt.revision_id, version]);
        execution.put_generation(&address, legacy).await.unwrap();
        let file = format!("private-execution/{}.generation.json", uri::encode_component(&shared));
        std::fs::remove_file(f.dir.join(&file)).unwrap();
    }
    assert_eq!(
        f.service.read_pending(&target).await.unwrap().state,
        RevisionState::Delivered
    );
    f.rewind(&before);
    refused(f.service.read_pending(&target).await, uncertain(None));
    refused(f.replace(&receipt, "R2 AFTER REWIND").await, uncertain(None));
    let resumed = f.attach().await;
    refused(f.reserve(&resumed, "agent").await, uncertain(None));
    f.release(&resumed).await;
    // Hooks returned earlier also fail closed under a newly acquired actual run fence.
    let lease = f.lease().await;
    first.rc.lease.replace(Some(lease));
    refused(first.claim("Replayed prompt").await, uncertain(None));
    refused(first.hooks.before_send(&handoff).await, uncertain(None));
    f.release(&first.rc).await;
    assert_eq!(f.log_bytes(), before);
}

#[test]
fn refuses_pending_reads_replacement_reservation_and_delivery_after_confirmed_delivery_rewind_with_v2_evidence() {
    local(confirmed_delivery_rewound(Format::V2));
}

#[test]
fn refuses_pending_reads_replacement_reservation_and_delivery_after_confirmed_delivery_rewind_with_v1_evidence() {
    local(confirmed_delivery_rewound(Format::V1));
}

#[test]
fn rejects_an_already_laundered_replacement_marker_that_conflicts_with_a_prior_delivery_guard() {
    local(async {
        let f = Fixture::new().await;
        let receipt = f.submitted().await;
        let before = f.log_bytes();
        let journal = f.adapter.journal();
        let original = with_run(&*journal, "run", async |tx| tx.record(&receipt.revision_id).await).await;
        let original = original.unwrap().expect("the original");
        let destination = f.destination().await;
        let handoff = destination.claim("First prompt").await.unwrap();
        destination.hooks.before_send(&handoff).await.unwrap();
        destination.hooks.confirm(&handoff).await.unwrap();
        f.release(&destination.rc).await;
        f.rewind(&before);

        // The valid but unsafe R2 marker that the old implementation could publish after this rewind. The
        // surviving R1 guard must invalidate this history.
        let (operation_id, revision_id) = (random_uuid(), random_uuid());
        let mut record = to_value(&original);
        record["provenance"]["operationId"] = operation_id.clone().into();
        record["supersedesRevisionId"] = receipt.revision_id.clone().into();
        record["payload"] = json!({ "kind": "text", "text": "LAUNDERED R2" });
        record["receipt"] = to_value(&receipt);
        record["receipt"]["target"]["expectedRevision"] = receipt.expected_revision.clone().into();
        record["receipt"]["revisionId"] = revision_id.clone().into();
        record["receipt"]["currentRevisionId"] = revision_id.clone().into();
        record["receipt"]["expectedRevision"] = random_uuid().into();
        let input: OrreryEventInput = from_value(json!({
            "runId": "run",
            "type": "revision.recorded",
            "journal": { "kind": "revision", "id": digest(&["commit", &operation_id]), "revision": 0 },
            "payload": {
                "destinationId": receipt.target.destination_id,
                "revisionId": revision_id,
                "state": "pending",
                "entry": {
                    "version": 1,
                    "entry": {
                        "kind": "commit",
                        "change": {
                            "operationId": operation_id,
                            "record": record,
                            "supersedesRevisionId": receipt.revision_id,
                        },
                    },
                },
            },
        }))
        .unwrap();
        let leases = &*f.stores.leases;
        let lease = f.lease().await;
        with_ownership(leases, &lease, async || {
            let options = DurableEventAppend {
                expected_seq: f.last_seq().await,
                correlation: input.journal.clone().unwrap(),
                equivalent: Rc::new(|_| Box::pin(async { Ok(false) })),
            };
            f.events.append_durable_unique(input, options).await
        })
        .await
        .unwrap();
        leases.release(&lease).await.unwrap();

        let refusal = || uncertain(Some(&original.provenance.operation_id));
        let mut target = pending(&receipt);
        target.revision_id = revision_id;
        refused(f.service.read_pending(&target).await, refusal());
        refused(f.adapter.read_boundaries("run").await, refusal());
        let resumed = f.attach().await;
        refused(f.reserve(&resumed, "agent").await, refusal());
        f.release(&resumed).await;
    });
}

/// `it.each(["attemptId", "generationId", "workflowRevision"])`
async fn mismatched(field: &str) {
    let f = Fixture::new().await;
    let receipt = f.submitted().await;
    let (destination_id, version) = (&receipt.target.destination_id, &receipt.expected_revision);
    let mut guard = json!({
        "version": 2,
        "kind": "revision-publication-guard",
        "runId": "run",
        "destinationId": destination_id,
        "expectedRevision": version,
        "attemptId": receipt.attempt_id,
        "generationId": f.boundary.generation_id,
        "workflowRevision": f.boundary.workflow_revision,
        "operationId": "prior-operation",
        "correlation": { "kind": "revision", "id": "prior-correlation", "revision": 0 },
    });
    guard[field] = "wrong-binding".into();
    let address = guard_address(&["run", "boundary-version", destination_id, version]);
    f.stores.execution.put_generation(&address, guard).await.unwrap();
    refused(f.adapter.read_boundaries("run").await, unavailable());
    refused(f.service.read_pending(&pending(&receipt)).await, unavailable());
}

#[test]
fn fails_closed_on_a_mismatched_attempt_id_in_surviving_v2_guard_metadata() {
    local(mismatched("attemptId"));
}

#[test]
fn fails_closed_on_a_mismatched_generation_id_in_surviving_v2_guard_metadata() {
    local(mismatched("generationId"));
}

#[test]
fn fails_closed_on_a_mismatched_workflow_revision_in_surviving_v2_guard_metadata() {
    local(mismatched("workflowRevision"));
}

/// `it.each(["malformed", "wrong-run"])`
async fn prior_evidence(field: &str, value: Json) {
    let f = Fixture::new().await;
    let receipt = f.submitted().await;
    let mut guard = json!({
        "version": 1,
        "kind": "revision-publication-guard",
        "runId": "run",
        "operationId": "prior-operation",
        "correlation": { "kind": "revision", "id": "prior-correlation", "revision": 0 },
    });
    guard[field] = value;
    let address = guard_address(&["run", "transition", &receipt.revision_id, &receipt.expected_revision]);
    f.stores.execution.put_generation(&address, guard).await.unwrap();
    refused(f.adapter.read_boundaries("run").await, unavailable());
    refused(f.replace(&receipt, "R2").await, unavailable());
}

#[test]
fn fails_closed_on_malformed_prior_v1_frontier_evidence() {
    local(prior_evidence("extra", true.into()));
}

#[test]
fn fails_closed_on_wrong_run_prior_v1_frontier_evidence() {
    local(prior_evidence("runId", "other-run".into()));
}
