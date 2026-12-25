//! packages/engine/test/feedback-run-evidence.test.ts: only this run's artifacts, the latest version
//! of each, for this batch and head; anything else fails closed (no evidence, or no candidate).

use orrery_base::{Json, json};
use orrery_js::json as js;
use orrery_model::{ArtifactProvenance, FeedbackEventKind, StepOrigin, StepResult};
use pretty_assertions::assert_eq;

use super::*;
use crate::address_feedback::FEEDBACK_PREPARE_KIND;
use crate::publish::gates::feedback_verify_refusal;
use crate::testing::lanes::{batch_for, digest, key_of};

const RUN: &str = "run-1";

fn commit() -> String {
    "c".repeat(40)
}

fn tree() -> String {
    "d".repeat(40)
}

fn batch() -> FeedbackBatch {
    FeedbackBatch {
        batch_id: digest("b"),
        head_sha: "a".repeat(40),
        ..batch_for(&key_of(7))
    }
}

/// `{ ...base, ...patch }`, where a `null` in `patch` stands for a key left out.
fn merged(mut base: Json, patch: Json) -> Json {
    let fields = base.as_object_mut().unwrap();
    for (key, value) in patch.as_object().unwrap() {
        if value.is_null() {
            fields.remove(key);
        } else {
            fields.insert(key.clone(), value.clone());
        }
    }
    base
}

fn artifact(id: &str, kind: &str, name: &str, data: Json) -> Artifact {
    Artifact {
        data: js::from_value(data).unwrap(),
        ..Artifact::new(
            id.to_owned(),
            kind.to_owned(),
            name.to_owned(),
            digest("0"),
            0,
            1,
            ArtifactProvenance::new(RUN.to_owned()),
            "2026-12-10T00:00:00Z".to_owned(),
        )
    }
}

fn report(patch: Json) -> Artifact {
    let data = json!({
        "v": 1,
        "batchId": batch().batch_id,
        "bindingId": "fb_1",
        "repositoryId": 42,
        "prNumber": 7,
        "headSha": batch().head_sha,
        "items": [
            { "eventId": "fev_1", "kind": "review", "nativeId": 11, "status": "addressed", "note": "renamed" },
            { "eventId": "fev_2", "kind": "review_comment", "nativeId": 12, "status": "needs-decision", "note": "" },
        ],
        "verify": [{ "index": 0, "artifactId": "art_v", "name": "verify-1", "exitCode": 0 }],
        "verifyPassed": true,
    });
    artifact("art_r", FEEDBACK_REPORT_KIND, FEEDBACK_REPORT_KIND, merged(data, patch))
}

fn receipt_data() -> Json {
    json!({
        "argv": ["pnpm", "test"],
        "tree": tree(),
        "treeAfter": tree(),
        "exitCode": 0,
        "assurance": "provisional",
        "stdout": "",
        "stderr": "",
    })
}

/// The verify step's receipt for the first vector (B10's `FeedbackVerifyCheck`, marked provisional).
fn receipt(patch: Json) -> Artifact {
    artifact("art_v", FEEDBACK_VERIFY_KIND, "verify-1", merged(receipt_data(), patch))
}

fn candidate(patch: Json) -> Artifact {
    let data = json!({
        "v": 2,
        "batchId": batch().batch_id,
        "runId": RUN,
        "parent": batch().head_sha,
        "tree": tree(),
        "candidate": commit(),
        "assurance": "provisional",
    });
    artifact(
        "art_c",
        FEEDBACK_CANDIDATE_KIND,
        FEEDBACK_CANDIDATE_KIND,
        merged(data, patch),
    )
}

fn by_run(run_id: &str, artifact: Artifact) -> Artifact {
    let mut artifact = artifact;
    run_id.clone_into(&mut artifact.produced_by.run_id);
    artifact
}

fn read(artifacts: &[Artifact]) -> Option<FeedbackRunEvidence> {
    feedback_run_evidence(&batch(), RUN, artifacts, [])
}

fn passed() -> FeedbackVerifyReceipt {
    FeedbackVerifyReceipt {
        argv: vec!["pnpm".to_owned(), "test".to_owned()],
        tree: tree(),
        exit_code: 0,
        assurance: None,
        inputs: None,
    }
}

fn unproven() -> FeedbackVerifyReceipt {
    FeedbackVerifyReceipt {
        argv: vec![],
        tree: String::new(),
        ..passed()
    }
}

fn is_the_candidate() -> Option<FeedbackRunCandidate> {
    Some(FeedbackRunCandidate {
        commit: commit(),
        parent: batch().head_sha,
    })
}

#[test]
fn maps_the_report_and_the_candidate() {
    let none = || json!({});
    let item = |kind, native_id, status, note: Option<&str>| FeedbackCommentItem {
        kind,
        native_id,
        status,
        note: note.map(str::to_owned),
    };
    let expected = FeedbackRunEvidence {
        publication: FeedbackPublicationEvidence {
            verify: vec![passed()],
            candidate: is_the_candidate(),
            inputs_bound: false,
        },
        items: vec![
            item(
                FeedbackEventKind::Review,
                11,
                FeedbackItemStatus::Addressed,
                Some("renamed"),
            ),
            item(
                FeedbackEventKind::ReviewComment,
                12,
                FeedbackItemStatus::NeedsDecision,
                None,
            ),
        ],
        verify_labels: vec!["verify-1".to_owned()],
        candidate_reason: None,
    };
    let found = read(&[report(none()), receipt(none()), candidate(none())]);
    assert_eq!(found, Some(expected));
}

#[test]
fn never_says_verify_inputs_are_bound_for_a_provisional_or_unmarked_candidate() {
    let none = || json!({});
    // The candidate of the checkout path (v2, provisional), and the earlier unmarked shape (v1, no
    // assurance) with an unmarked receipt: both are read as a candidate that is not publication
    // authority.
    let unmarked = json!({ "assurance": null });
    for (receipt, candidate) in [
        (receipt(none()), candidate(none())),
        (receipt(unmarked), candidate(json!({ "v": 1, "assurance": null }))),
    ] {
        let evidence = read(&[report(none()), receipt, candidate]).unwrap().publication;
        assert_eq!(evidence.candidate, is_the_candidate());
        assert!(!evidence.inputs_bound);
        assert_eq!(evidence.verify, [passed()]);
    }
    // A mark this reader does not know, a v2 without one, or a later version: no candidate at all.
    for patch in [
        json!({ "assurance": "bound" }),
        json!({ "assurance": null }),
        json!({ "v": 3 }),
    ] {
        let evidence = read(&[report(none()), receipt(none()), candidate(patch)]).unwrap();
        assert_eq!(evidence.candidate_reason, Some(FeedbackReasonCode::NoCandidate));
        assert_eq!(evidence.publication.candidate, None);
        assert!(!evidence.publication.inputs_bound);
    }
    // A receipt with a mark this reader does not know proves nothing.
    let unknown = receipt(json!({ "assurance": "bound" }));
    let evidence = read(&[report(none()), unknown, candidate(none())]).unwrap();
    assert_eq!(evidence.publication.verify, [unproven()]);
}

#[test]
fn has_no_evidence_without_this_runs_report_for_this_batch_and_head() {
    let candidate = || candidate(json!({}));
    assert_eq!(read(&[candidate()]), None);
    let another = [report(json!({})), candidate()];
    assert_eq!(feedback_run_evidence(&batch(), "run-2", &another, []), None);
    for patch in [
        json!({ "batchId": digest("e") }),
        json!({ "headSha": "f".repeat(40) }),
        json!({ "items": "everything" }),
    ] {
        assert_eq!(read(&[report(patch)]), None);
    }
}

#[test]
fn has_no_candidate_unless_verification_passed_and_the_candidate_is_this_runs_on_the_batchs_head() {
    use FeedbackReasonCode::{CandidateMismatch, NoCandidate, VerifyFailed};
    let reason_of = |artifacts: &[Artifact]| {
        let evidence = read(artifacts).unwrap();
        assert_eq!(evidence.publication.candidate, None);
        evidence.candidate_reason.unwrap()
    };
    let failed = report(json!({ "verifyPassed": false }));
    assert_eq!(reason_of(&[failed, candidate(json!({}))]), VerifyFailed);
    let report = || report(json!({}));
    assert_eq!(reason_of(&[report()]), NoCandidate);
    for patch in [
        json!({ "runId": "run-0" }),
        json!({ "parent": "f".repeat(40) }),
        json!({ "batchId": digest("e") }),
        json!({ "candidate": "--upload-pack=x" }),
    ] {
        assert_eq!(reason_of(&[report(), candidate(patch)]), NoCandidate);
    }
    let another_runs = by_run("run-0", candidate(json!({})));
    assert_eq!(reason_of(&[report(), another_runs]), NoCandidate);
    let mut refused = candidate(json!({ "reason": "candidate-mismatch" }));
    refused.data.insert("candidate".to_owned(), Json::Null);
    assert_eq!(reason_of(&[report(), refused]), CandidateMismatch);
}

#[test]
fn reads_the_latest_version_of_a_step_that_ran_again() {
    let mut later = candidate(json!({ "reason": "no-candidate" }));
    later.data.insert("candidate".to_owned(), Json::Null);
    later.version = 2;
    let evidence = read(&[report(json!({})), later.clone(), candidate(json!({}))]).unwrap();
    assert_eq!(evidence.candidate_reason, Some(FeedbackReasonCode::NoCandidate));
    assert_eq!(evidence.publication.candidate, None);
    // The same version, recorded later.
    later.version = 1;
    let earlier = candidate(json!({}));
    let found = |later: &Artifact| {
        let artifacts = [report(json!({})), later.clone(), earlier.clone()];
        read(&artifacts).unwrap().publication.candidate
    };
    later.created_at = "2026-12-09T00:00:00Z".to_owned();
    assert_eq!(found(&later), is_the_candidate());
    later.created_at = "2026-12-11T00:00:00Z".to_owned();
    assert_eq!(found(&later), None);
}

#[test]
fn maps_a_verify_entry_to_a_receipt_only_from_this_runs_own_verify_artifact_for_that_vector() {
    let verify_of = |artifacts: Vec<Artifact>| {
        let evidence = read(&artifacts).unwrap();
        evidence.publication.verify
    };
    let report_of = |patch| report(patch);
    let report = || report(json!({}));
    let receipt_with = |change: fn(&mut Artifact)| {
        let mut receipt = receipt(json!({}));
        change(&mut receipt);
        receipt
    };
    assert_eq!(verify_of(vec![report(), receipt(json!({}))]), [passed()]);
    // No receipt, or one that is not the verify step's record of this vector in this run.
    assert_eq!(verify_of(vec![report()]), [unproven()]);
    let changes: [fn(&mut Artifact); 3] = [
        |receipt| receipt.kind = FEEDBACK_PREPARE_KIND.to_owned(),
        |receipt| receipt.name = "verify-2".to_owned(),
        |receipt| receipt.produced_by.run_id = "run-0".to_owned(),
    ];
    for change in changes {
        assert_eq!(verify_of(vec![report(), receipt_with(change)]), [unproven()]);
    }
    let second = json!({ "verify": [{ "index": 1, "artifactId": "art_v", "name": "verify-2", "exitCode": 0 }] });
    assert_eq!(verify_of(vec![report_of(second), receipt(json!({}))]), [unproven()]);
    // A receipt that does not say what ran, on what, or that disagrees with the report; and a
    // checkout that changed while the command ran.
    for patch in [
        json!({ "argv": [] }),
        json!({ "tree": "not-a-tree" }),
        json!({ "exitCode": 1 }),
        json!({ "treeAfter": "e".repeat(40) }),
    ] {
        assert_eq!(verify_of(vec![report(), receipt(patch)]), [unproven()]);
    }
    // The checkout could not be read after the command.
    let unread = receipt_with(|receipt| {
        receipt.data.insert("treeAfter".to_owned(), Json::Null);
    });
    assert_eq!(verify_of(vec![report(), unread]), [unproven()]);
}

// ------------------------------------------------------------------ input-bound evidence (#2150), only from the bound verify path's own steps

fn inputs(patch: Json) -> Json {
    let inputs = json!({
        "tree": tree(),
        "work": digest("9"),
        "prepare": [],
        "env": { "PATH": "/usr/bin", "HOME": "/orrery/home", "TMPDIR": "/tmp", "LANG": "C.UTF-8" },
        "hostRoots": ["/usr", "/bin -> usr/bin"],
        "network": "none",
        "isolation": "bubblewrap 0.9.0",
    });
    merged(inputs, patch)
}

fn step(id: &str, node_id: &str, node_type: &str, artifact_ids: &[&str], data: Json) -> StepRun {
    StepRun {
        result: Some(StepResult {
            choice: None,
            outcome: None,
            message: None,
            artifact_ids: artifact_ids.iter().map(|id| (*id).to_owned()).collect(),
            data: js::from_value(data).unwrap(),
        }),
        ..StepRun::new(
            id.to_owned(),
            RUN.to_owned(),
            node_id.to_owned(),
            node_type.to_owned(),
            1,
            StepStatus::Completed,
            "2026-12-10T00:00:00Z".to_owned(),
        )
    }
}

fn verify_data(patch: Json) -> Json {
    let data = json!({ "assurance": "input-bound", "inputs": inputs(json!({})), "tree": tree(), "passed": true });
    merged(data, patch)
}

fn verify_step() -> StepRun {
    step(
        "step_v",
        "verify",
        FEEDBACK_COMMANDS_TYPE,
        &["art_v"],
        verify_data(json!({})),
    )
}

/// What the bound path recorded: the report, the receipt, the candidate, and the two steps.
struct Bound {
    receipt: Artifact,
    candidate: Artifact,
    steps: Vec<StepRun>,
}

impl Bound {
    fn new() -> Self {
        let mut receipt = receipt(json!({ "assurance": "input-bound", "inputs": inputs(json!({})) }));
        receipt.produced_by.step_run_id = Some("step_v".to_owned());
        let mut candidate = candidate(json!({ "assurance": "input-bound" }));
        candidate.produced_by.step_run_id = Some("step_c".to_owned());
        let candidate_step = step("step_c", "candidate", FEEDBACK_CANDIDATE_TYPE, &["art_c"], json!({}));
        Bound {
            receipt,
            candidate,
            steps: vec![verify_step(), candidate_step],
        }
    }

    fn read(&self) -> FeedbackPublicationEvidence {
        let artifacts = [report(json!({})), self.receipt.clone(), self.candidate.clone()];
        let evidence = feedback_run_evidence(&batch(), RUN, &artifacts, &self.steps);
        evidence.unwrap().publication
    }
}

#[test]
fn is_bound_when_the_verify_step_and_its_receipts_and_the_candidate_step_all_recorded_it() {
    let evidence = Bound::new().read();
    let bound = FeedbackVerifyReceipt {
        assurance: Some("input-bound".to_owned()),
        inputs: Some(digest("9")),
        ..passed()
    };
    let expected = FeedbackPublicationEvidence {
        verify: vec![bound.clone()],
        candidate: is_the_candidate(),
        inputs_bound: true,
    };
    assert_eq!(evidence, expected);
    // And the gate's verify check passes it, as it would refuse it with any receipt differing.
    let vector = bound.argv.clone();
    assert_eq!(feedback_verify_refusal(&evidence, std::slice::from_ref(&vector)), None);
    for changed in [
        FeedbackVerifyReceipt {
            inputs: None,
            ..bound.clone()
        },
        FeedbackVerifyReceipt {
            inputs: Some(digest("8")),
            ..bound.clone()
        },
        FeedbackVerifyReceipt {
            assurance: Some("provisional".to_owned()),
            ..bound.clone()
        },
    ] {
        let mut two = evidence.clone();
        two.verify.push(changed);
        let refusal = feedback_verify_refusal(&two, &[vector.clone(), vector.clone()]);
        assert_eq!(refusal, Some(FeedbackReasonCode::VerifyFailed));
    }
}

#[test]
fn reads_scratch_directories_only_as_the_verify_step_and_every_receipt_name_them_alike() {
    let is_bound = |by_step: &Json, by_receipt: &Json| {
        let mut bound = Bound::new();
        bound.steps[0].result.as_mut().unwrap().data =
            js::from_value(verify_data(json!({ "inputs": inputs(by_step.clone()) }))).unwrap();
        bound
            .receipt
            .data
            .insert("inputs".to_owned(), inputs(by_receipt.clone()));
        bound.read().inputs_bound
    };
    let (none, scratch) = (json!({}), json!({ "scratch": ["coverage"] }));
    assert!(is_bound(&scratch, &scratch));
    assert!(!is_bound(&none, &scratch));
    assert!(!is_bound(&scratch, &none));
    assert!(!is_bound(&scratch, &json!({ "scratch": ["coverage", "dist"] })));
    // Shapes this reader does not know, even when both agree: as one older than `scratch` reads it.
    for shape in [
        json!({ "scratch": [] }),
        json!({ "scratch": "coverage" }),
        json!({ "writable": ["coverage"] }),
    ] {
        assert!(!is_bound(&shape, &shape), "{shape}");
    }
}

#[test]
fn is_not_bound_when_anything_but_that_path_says_so() {
    let receipt_inputs = |bound: &mut Bound, patch: Json| {
        bound.receipt.data.insert("inputs".to_owned(), inputs(patch));
    };
    let step_says = |bound: &mut Bound, data: Json| {
        bound.steps[0].result.as_mut().unwrap().data = js::from_value(data).unwrap();
    };
    let changes: [&dyn Fn(&mut Bound); 14] = [
        // No steps to name the producer.
        &|bound| bound.steps.clear(),
        // The verify step does not say input-bound, or says it with other inputs.
        &|bound| step_says(bound, json!({ "assurance": "provisional" })),
        &|bound| {
            let other = inputs(json!({ "work": digest("8") }));
            step_says(bound, json!({ "assurance": "input-bound", "inputs": other }));
        },
        // The receipt's own inputs differ, or are for another tree.
        &|bound| receipt_inputs(bound, json!({ "env": {} })),
        &|bound| receipt_inputs(bound, json!({ "tree": "e".repeat(40) })),
        // The receipt was recorded by another step, or the step does not list it.
        &|bound| {
            bound.receipt.produced_by.step_run_id = Some("step_x".to_owned());
            let agent = step("step_x", "verify", "agent", &["art_v"], verify_data(json!({})));
            bound.steps.insert(
                1,
                StepRun {
                    node_id: "address".to_owned(),
                    ..agent
                },
            );
        },
        &|bound| bound.steps[0].result.as_mut().unwrap().artifact_ids.clear(),
        // The verify step is reused from another run, not the trusted node, or ran twice.
        &|bound| {
            bound.steps[0].reused_from = Some(StepOrigin {
                run_id: "run-0".to_owned(),
                step_run_id: "step_v0".to_owned(),
            });
        },
        &|bound| bound.steps[0].node_type = "agent".to_owned(),
        &|bound| {
            let again = StepRun {
                id: "step_v2".to_owned(),
                ..verify_step()
            };
            bound.steps.insert(1, again);
        },
        // The candidate is provisional, for another tree, or not recorded by the candidate node.
        &|bound| {
            bound
                .candidate
                .data
                .insert("assurance".to_owned(), json!("provisional"));
        },
        &|bound| {
            bound.candidate.data.insert("tree".to_owned(), json!("e".repeat(40)));
        },
        &|bound| bound.steps[1].node_type = "agent".to_owned(),
        &|bound| bound.candidate.produced_by.step_run_id = None,
    ];
    for (i, change) in changes.into_iter().enumerate() {
        let mut bound = Bound::new();
        change(&mut bound);
        let evidence = bound.read();
        assert!(!evidence.inputs_bound, "case {i}");
        assert_eq!(evidence.candidate, is_the_candidate(), "case {i}");
    }
}
