//! What a person is told when a binding may not be paused or resumed, and what a canceller's answer
//! is worth. The method itself is tested over the daemon (orrery-server, tests/it/triggers_control.rs).

use orrery_model::FeedbackReasonCode;
use orrery_schema::Parse;
use pretty_assertions::assert_eq;

use super::*;

fn binding(state: FeedbackBindingState, reason: Option<FeedbackReasonCode>) -> FeedbackBinding {
    let enabled = FeedbackBinding::parse(&json!({
        "v": 1,
        "bindingId": "fb_1",
        "revision": 4,
        "provider": "github",
        "repositoryId": 7001,
        "repositoryName": "acme/widgets",
        "workspaceId": "ws",
        "state": "enabled",
        "reviewers": [{ "id": 5001, "login": "reviewer-one" }],
        "tokenAccountId": 5999,
        "sourceSecret": "source",
        "publishSecret": "publish",
        "workflowId": "address-feedback",
        "agentId": "codex",
        "verify": [["verify"]],
        "profileDigest": format!("sha256:{}", "d".repeat(64)),
        "baseline": { "maxPrNumber": 40, "completedAt": "2026-12-10T12:00:00.000Z" },
    }));
    FeedbackBinding {
        state,
        reason,
        ..enabled.unwrap()
    }
}

#[test]
fn an_enrolling_or_suspended_binding_says_what_to_do_instead() {
    use FeedbackBindingState::{Enrolling, Suspended};
    let changed = Some(FeedbackReasonCode::ProfileChanged);
    for (state, reason, enabled, message) in [
        (
            Enrolling,
            None,
            true,
            "fb_1 is still enrolling (its baseline is not complete); it is enabled once the baseline is taken",
        ),
        (
            Enrolling,
            None,
            false,
            "fb_1 is still enrolling (its baseline is not complete); unenroll it instead",
        ),
        (
            Suspended,
            changed,
            false,
            "fb_1 is suspended (profile-changed) and stays so until it is remediated; re-verify it with orrery \
             triggers enroll --update fb_1",
        ),
        (
            Suspended,
            None,
            true,
            "fb_1 is suspended (unknown reason) and stays so until it is remediated; re-verify it with orrery \
             triggers enroll --update fb_1",
        ),
    ] {
        let refused = check_transition(&binding(state, reason), enabled).unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::ConfigInvalid);
        assert_eq!(refused.message(), message);
        let details = refused.details().unwrap();
        assert_eq!(details["bindingId"], json!("fb_1"));
        assert_eq!(details["revision"], json!(4));
        assert_eq!(details["state"], json!(state.as_str()));
    }
}

/// A run it says it both stopped and could not stop is stopped, as in the TypeScript.
#[test]
fn a_cancellers_answer_counts_only_for_the_runs_asked_of_it() {
    let refusal = |run_id: &str, reason: &str| TriggerNotCancelled {
        run_id: run_id.to_owned(),
        reason: reason.to_owned(),
    };
    let snapshot = ["run-1", "run-2", "run-3"].map(str::to_owned).into();
    let answered = TriggerCancelOutcome {
        cancelled: vec!["run-9".to_owned(), "run-2".to_owned()],
        not_cancelled: vec![
            refusal("run-2", "late"),
            refusal("run-8", "unknown"),
            refusal("run-1", "RUN_STATE"),
        ],
    };
    assert_eq!(
        settled(snapshot, answered),
        TriggerCancelOutcome {
            cancelled: vec!["run-2".to_owned()],
            not_cancelled: vec![refusal("run-1", "RUN_STATE"), refusal("run-3", "not-answered")],
        }
    );
}
