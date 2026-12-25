//! From packages/daemon/test/feedback-trigger-publication.test.ts.

use orrery_base::{ErrorCode, Json, json};
use orrery_js::json::from_value;
use orrery_model::{
    Artifact, ArtifactProvenance, ArtifactRecorded, ErrorInfo, FeedbackDispatchIntentReceipt, OrreryEventPayload,
    RunCancelled, RunCompleted, RunFailed, RunOutcome, RunPaused, StepScheduled, StepStarted,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::*;
use crate::address_feedback::{FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND};
use crate::address_feedback_candidate::FEEDBACK_CANDIDATE_KIND;
use crate::testing::intake::SHA_A;
use crate::testing::lanes::{batch_for, digest, intent_for, key_of};
use crate::trigger_recovery::testing::Runs;

fn runs() -> (Runs, TriggerPublicationRuns) {
    let runs = Runs::new();
    let orchestrator = runs.orchestrator.clone();
    (runs, TriggerPublicationRuns { orchestrator })
}

fn intent(run_id: Option<&str>) -> FeedbackDispatchIntent {
    FeedbackDispatchIntent {
        receipt: run_id.map(|run_id| FeedbackDispatchIntentReceipt {
            run_id: Some(run_id.to_owned()),
            ..FeedbackDispatchIntentReceipt::new("op_1".to_owned())
        }),
        ..intent_for(&batch_for(&key_of(42)))
    }
}

#[test]
fn reads_a_terminal_runs_end_and_anything_else_as_not_known() {
    local(async {
        let (runs, r) = runs();
        let error = ErrorInfo::new("INTERNAL".to_owned(), "failed".to_owned());
        let last: [(&str, Option<OrreryEventPayload>, Option<FeedbackRunEndStatus>); 5] = [
            (
                "a",
                Some(RunCompleted::new(RunOutcome::Success).into()),
                Some(FeedbackRunEndStatus::Completed),
            ),
            (
                "b",
                Some(RunFailed { error }.into()),
                Some(FeedbackRunEndStatus::Failed),
            ),
            (
                "c",
                Some(RunCancelled::default().into()),
                Some(FeedbackRunEndStatus::Cancelled),
            ),
            ("d", None, None),
            ("e", Some(RunPaused { reason: None }.into()), None),
        ];
        for (run_id, event, end) in last {
            runs.started(run_id).await;
            if let Some(event) = event {
                runs.record(run_id, event).await;
            }
            assert_eq!(r.run_end(&intent(Some(run_id))).await, end, "{run_id}");
        }
        assert_eq!(r.run_end(&intent(Some("gone"))).await, None);
        assert_eq!(r.run_end(&intent(None)).await, None);
    });
}

fn artifact(id: &str, kind: &str, name: &str, data: Json) -> Artifact {
    let by = ArtifactProvenance::new("run_1".to_owned());
    let at = "2026-12-10T00:00:00Z".to_owned();
    Artifact {
        data: from_value(data).unwrap(),
        ..Artifact::new(
            id.to_owned(),
            kind.to_owned(),
            name.to_owned(),
            digest("0"),
            0,
            1,
            by,
            at,
        )
    }
}

#[test]
fn maps_the_runs_artifacts_and_fails_when_the_run_cannot_be_read() {
    local(async {
        let (runs, r) = runs();
        let batch = FeedbackBatch {
            batch_id: digest("b"),
            ..batch_for(&key_of(42))
        };
        let (commit, tree) = ("c".repeat(40), "d".repeat(40));
        let report = json!({
            "v": 1,
            "batchId": batch.batch_id,
            "headSha": SHA_A,
            "items": [{ "eventId": "fev_1", "kind": "review", "nativeId": 1, "status": "addressed", "note": "" }],
            "verify": [{ "index": 0, "artifactId": "art_v", "name": "verify-1", "exitCode": 0 }],
            "verifyPassed": true,
        });
        let argv = json!(["pnpm", "test"]);
        let verify = json!({
            "argv": argv, "tree": tree, "treeAfter": tree, "exitCode": 0, "stdout": "", "stderr": "",
        });
        let candidate = json!({
            "v": 1, "batchId": batch.batch_id, "runId": "run_1", "parent": SHA_A, "candidate": commit,
        });
        runs.started("run_1").await;
        let step = "step_1".to_owned();
        let scheduled = StepScheduled::new(step.clone(), "report".to_owned(), "custom:report".to_owned(), 1);
        runs.record("run_1", scheduled).await;
        runs.record("run_1", StepStarted::new(step.clone())).await;
        for artifact in [
            artifact("art_r", FEEDBACK_REPORT_KIND, FEEDBACK_REPORT_KIND, report),
            artifact("art_v", FEEDBACK_VERIFY_KIND, "verify-1", verify),
            artifact("art_c", FEEDBACK_CANDIDATE_KIND, FEEDBACK_CANDIDATE_KIND, candidate),
        ] {
            let recorded = ArtifactRecorded {
                step_run_id: step.clone(),
                artifact,
            };
            runs.record("run_1", recorded).await;
        }
        let evidence = r.evidence("run_1", &batch).await.unwrap().unwrap().publication;
        let [receipt] = &evidence.verify[..] else {
            panic!("one receipt: {:?}", evidence.verify)
        };
        assert_eq!(receipt.argv, ["pnpm", "test"]);
        assert_eq!((receipt.tree.as_str(), receipt.exit_code), (tree.as_str(), 0));
        let candidate = evidence.candidate.unwrap();
        assert_eq!((candidate.commit, candidate.parent), (commit, SHA_A.to_owned()));
        // An unmarked (v1) candidate is no more bound than a provisional one: the gates hold it.
        assert!(!evidence.inputs_bound);
        let gone = r.evidence("gone", &batch).await.unwrap_err();
        assert!(gone.is(ErrorCode::RunNotFound), "{gone}");
    });
}
