//! What a person is told when a binding may not be paused or resumed, and what a canceller's answer
//! is worth. The method itself is tested over the daemon (orrery-server, tests/it/triggers_control.rs).

use orrery_js::json as js;
use orrery_model::FeedbackReasonCode;
use orrery_schema::Parse;
use orrery_sys::file_lock::{FileLockOptions, with_file_lock};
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

/// The rules hold for what the store has under its lock, not for what was read before it: a file put back
/// by hand has another state at the same revision.
#[tokio::test(flavor = "local")]
async fn a_binding_suspended_by_hand_while_the_store_is_busy_stays_so() {
    let dir = tempfile::tempdir().unwrap();
    let bindings = Rc::new(FileFeedbackBindingStore::for_config_dir(dir.path().to_str().unwrap()));
    let paused = binding(FeedbackBindingState::Disabled, None);
    let file = bindings.file().to_owned();
    let put = |binding: &FeedbackBinding| {
        std::fs::create_dir_all(std::path::Path::new(&file).parent().unwrap()).unwrap();
        std::fs::write(&file, js::stringify(&json!({ "version": 1, "bindings": [binding] }))).unwrap();
    };
    put(&paused);
    let control = Rc::new(TriggersControl::new(TriggersControlSource {
        bindings: bindings.clone(),
        held_runs: None,
        cancel_runs: None,
        settle_effect: None,
    }));
    let resume = TriggersSetEnabledParams {
        binding_id: "fb_1".to_owned(),
        revision: 4,
        enabled: true,
        cancel: None,
    };
    let lock = format!("{file}.lock");
    let suspended = binding(
        FeedbackBindingState::Suspended,
        Some(FeedbackReasonCode::ProfileChanged),
    );
    let options = FileLockOptions::default();
    let resumed = with_file_lock(&lock, &options, async |_| {
        let resumed = tokio::task::spawn_local(async move { control.set_enabled(&resume).await });
        // It has read the paused binding and waits for the lock.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if resumed.is_finished() {
            panic!("it did not wait: {:?}", resumed.await);
        }
        put(&suspended);
        Ok(resumed)
    });
    let refused = resumed.await.unwrap().await.unwrap().unwrap_err();
    assert!(refused.is(ErrorCode::ConfigInvalid), "{refused}");
    assert_eq!(bindings.get("fb_1").await.unwrap(), Some(suspended));
}

/// An effect that is still open after all is no answer, and a source without the act says so.
#[tokio::test(flavor = "local")]
async fn an_effect_that_did_not_settle_is_refused() {
    struct One;
    #[async_trait(?Send)]
    impl TriggerBindings for One {
        async fn get(&self, _: &str) -> Result<Option<FeedbackBinding>> {
            Ok(Some(binding(FeedbackBindingState::Suspended, None)))
        }
        async fn update(&self, _: &str, _: i64, _: BindingChange) -> Result<FeedbackBinding> {
            Err(OrreryError::plain("nothing is changed here"))
        }
    }
    let still_open: SettleEffect = Rc::new(|_, effect, _| {
        let outcome = orrery_model::FeedbackEffectOutcomePush::new(
            effect.effect_id,
            FeedbackEffectOutcomeKind::Uncertain,
            "2026-12-10T12:00:00.000Z".to_owned(),
        );
        let settled = FeedbackSettled {
            by: FeedbackSettledBy::Read,
            outcome: outcome.into(),
        };
        Box::pin(async move { Ok(settled) })
    });
    let params = TriggersSettleEffectParams {
        binding_id: "fb_1".to_owned(),
        effect_id: "push-1".to_owned(),
        reason: "effect-uncertain".to_owned(),
    };
    for (settle_effect, code, message) in [
        (
            Some(still_open),
            ErrorCode::RevisionStale,
            "effect push-1 is still open; read the trigger again",
        ),
        (
            None,
            ErrorCode::NotSupported,
            "this daemon cannot settle a trigger's effect",
        ),
    ] {
        let control = TriggersControl::new(TriggersControlSource {
            bindings: Rc::new(One),
            held_runs: None,
            cancel_runs: None,
            settle_effect,
        });
        let refused = control.settle_effect(&params, Rc::new(|| Ok(()))).await.unwrap_err();
        assert_eq!((refused.code(), refused.message()), (&code, message));
        assert_eq!(refused.details().unwrap()["bindingId"], json!("fb_1"));
    }
}
