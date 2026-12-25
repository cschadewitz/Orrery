//! Feedback triggers end to end (#1852, C10).
//!
//! Without bound verify inputs the run's evidence is provisional and every push is held as
//! `verify-provisional`: the first case asserts that hold. The second runs verify on bound inputs, so the
//! run's own steps record input-bound evidence and publication reads it as the daemon does, with nothing
//! marked in the test: the push and comment path to the end, two rounds, then an approval ends the loop. It
//! needs a host that offers bound verify inputs (Linux with a usable system bubblewrap): elsewhere it does
//! not run, and with `ORRERY_REQUIRE_VERIFY_ISOLATION=1` their absence fails it.
//!
//! From packages/cli/test/feedback-acceptance-1852.test.ts.

use std::rc::Rc;

use orrery_base::{Json, OrreryError, json, silent_logger};
use orrery_core::features::only_features;
use orrery_js::json::to_value;
use orrery_js::regexp;
use orrery_model::{FeedbackBatch, FeedbackEffectOutcome, FeedbackEventKind, FeedbackEventState, RunState};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{EffectState, InMemoryLeaseStore};
use orrery_testkit::assert_includes;
use orrery_triggers::dispatcher::FeedbackDispatchOutcome;
use orrery_triggers::feedback_intake::{FeedbackIntakeWiring, create_feedback_intake};
use orrery_triggers::publish::publication::feedback_effect_ids;
use orrery_triggers::publish::publishing_sweep::{FeedbackPublished, FeedbackPublishingOutcome};
use orrery_triggers::recovery::FeedbackRecovered;
use pretty_assertions::assert_eq;

use crate::daemon::{Cycled, FeedbackDaemon, FeedbackDaemonOptions, pushes_here};
use crate::world::{BRANCH, FeedbackWorld, verify};

/// The one batch a cycle sealed, and nothing else.
#[track_caller]
fn only_batch(cycled: &Cycled) -> &FeedbackBatch {
    let batches = cycled.batches();
    assert_eq!((batches.len(), cycled.sealed.len()), (1, 1), "{:?}", cycled.sealed);
    batches[0]
}

/// The data of the first artifact of `kind`.
#[track_caller]
fn data_of(state: &RunState, kind: &str) -> Json {
    let artifact = state.artifacts.values().find(|artifact| artifact.kind == kind);
    to_value(&artifact.unwrap_or_else(|| panic!("a {kind}")).data)
}

fn ended(published: &[FeedbackPublishingOutcome]) -> bool {
    matches!(published, [only] if matches!(only.kind, FeedbackPublished::Ended))
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "local")]
async fn holds_the_push_as_verify_provisional_through_the_production_evidence_path_and_says_so_once() {
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    // A held push opens no catalog value: one that cannot be read does not stop the hold.
    let unreadable = |_: &str| Err(OrreryError::plain("an unrelated secret file that cannot be read"));
    let options = FeedbackDaemonOptions {
        fence: Some(1),
        catalog_value: Some(Rc::new(unreadable)),
        ..FeedbackDaemonOptions::default()
    };
    let daemon = FeedbackDaemon::open(&world, options).await;
    let head = world.head();

    // Enrollment's baseline, then the binding is enabled; nothing before it is dispatched.
    daemon.cycle().await;
    assert_includes(
        &daemon.binding().await,
        json!({ "state": "enabled", "baseline": { "maxPrNumber": world.pr_number } }),
    );

    let review = world.review("CHANGES_REQUESTED", "Please mark what you addressed in src.txt.", &[]);
    let cycled = daemon.cycle().await;

    // Journal: one accepted observation of the review, its text only in protected storage.
    let mut accepted = daemon.events().await;
    accepted.retain(|event| event.state == FeedbackEventState::Accepted);
    let [accepted] = accepted.try_into().unwrap();
    assert_eq!(
        (accepted.kind, accepted.native_id),
        (FeedbackEventKind::Review, review.id)
    );
    // Batch: sealed against the pull request's head, holding exactly that event.
    let batch = only_batch(&cycled);
    assert_eq!(batch.head_sha, head);
    let events: Vec<_> = batch.events.iter().map(|event| &event.event_id).collect();
    assert_eq!(events, [&accepted.event_id]);
    // Admission: one run, as the trigger principal, from the batch's intent.
    let [FeedbackDispatchOutcome::Running { batch_id, run_id, .. }] = &cycled.dispatched[..] else {
        panic!("one run in {:?}", cycled.dispatched);
    };
    assert_eq!(batch_id, &batch.batch_id);
    let intent = daemon.lanes.get_intent(&batch.batch_id).await.unwrap().unwrap();
    assert_includes(
        &intent,
        json!({
            "idempotencyKey": format!("feedback.{}", batch.batch_id),
            "principalId": format!("feedback-trigger.{}", daemon.binding().await.binding_id),
            "command": { "gitRef": format!("refs/heads/{BRANCH}"), "expectedGitRefObject": head },
            "receipt": { "runId": run_id },
        }),
    );
    let runs = daemon.runs().await;
    assert_eq!((&runs[0].id, runs[0].status.as_str()), (run_id, "completed"));
    let state = daemon.app.orchestrator.get_state(run_id).await.unwrap();
    // An owned root worktree of the pull request's head.
    assert_includes(
        &state.run.workspace,
        json!({ "rootProvisioning": { "ref": format!("refs/heads/{BRANCH}"), "baseCommit": head } }),
    );
    let candidate = data_of(&state, "feedback-candidate");
    assert_includes(
        &candidate,
        json!({ "v": 2, "parent": head, "assurance": "provisional" }),
    );
    assert!(candidate["candidate"].is_string(), "{candidate}");

    // Run ended: the recovery sweep hands it to publication, which holds the push.
    let recovered: Vec<_> = cycled.recovered.iter().map(|outcome| outcome.kind).collect();
    assert_eq!(recovered, [FeedbackRecovered::Publishing]);
    let [published] = &cycled.published[..] else {
        panic!("one publication in {:?}", cycled.published);
    };
    let FeedbackPublished::Held(result) = &published.kind else {
        panic!("a held publication, not {published:?}");
    };
    assert_eq!(result.reason.map(|reason| reason.as_str()), Some("verify-provisional"));
    let ids = feedback_effect_ids(&batch.batch_id);
    let push = daemon.outbox.get(&daemon.outbox_id, &ids.push).await.unwrap().unwrap();
    assert_eq!(push.state, EffectState::Held);
    assert_includes(&push.outcome, json!({ "reason": "verify-provisional" }));
    assert_includes(
        &daemon.lanes.get(&daemon.key()).await.unwrap(),
        json!({ "state": "held", "reason": "verify-provisional" }),
    );
    // Nothing was pushed: the branch was never updated after the pull request opened.
    assert_eq!(world.head(), head);
    assert_eq!(world.branch_log(), [head.as_str()]);
    // One summary comment, tagged, saying why, and claiming no verification.
    let comments = world.tagged();
    assert_eq!(comments.len(), 1);
    let body = &comments[0].body;
    assert!(body.contains("verify-provisional"), "{body}");
    assert!(!regexp!("Verification|passed").test(body), "{body}");

    // Further cycles change nothing: no second run, push or comment.
    daemon.cycle().await;
    daemon.cycle().await;
    assert_eq!(daemon.runs().await.len(), 1);
    assert_eq!(world.tagged().len(), 1);
    assert_eq!(world.branch_log(), [head]);
    assert_eq!(*daemon.failed_executions.borrow(), [""; 0]);
    assert_eq!(daemon.catalog_reads(), 0);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn on_bound_verify_inputs_pushes_and_comments_once_per_round_then_an_approval_ends_the_loop() {
    if !pushes_here() {
        return;
    }
    let _flags = only_features(&["feedback-triggers"]);
    let world = FeedbackWorld::new().await;
    let options = FeedbackDaemonOptions {
        fence: Some(1),
        is_bound: true,
        ..FeedbackDaemonOptions::default()
    };
    let daemon = FeedbackDaemon::open(&world, options).await;
    let head = world.head();
    daemon.cycle().await;

    // Round 1.
    world.review("CHANGES_REQUESTED", "Please mark what you addressed.", &["Here."]);
    let first = daemon.cycle().await;
    let batch = only_batch(&first);
    assert_eq!(batch.head_sha, head);
    // The review and its inline comment, in one batch.
    assert_eq!(batch.events.len(), 2);
    assert!(ended(&first.published), "{:?}", first.published);
    let pushed = world.head();
    assert_ne!(pushed, head);
    let ids = feedback_effect_ids(&batch.batch_id);
    let push = daemon.outbox.get(&daemon.outbox_id, &ids.push).await.unwrap().unwrap();
    assert_eq!(push.state, EffectState::Success);
    assert!(matches!(push.outcome, Some(FeedbackEffectOutcome::Push(_))));
    assert_includes(&push.intent, json!({ "expectedHead": head, "candidate": pushed }));
    // Exactly the run's candidate, on the batch's head, as trusted code.
    let parent = world.remote.git(&["rev-parse", &format!("{pushed}^")]);
    assert_eq!(parent.trim(), head);
    assert_eq!(world.branch_log(), [head.as_str(), &pushed]);
    // The run's own steps recorded the evidence: a receipt and a candidate that say input-bound, with what
    // verify could read; nothing in this test marked it.
    let runs = daemon.runs().await;
    let state = daemon.app.orchestrator.get_state(&runs[0].id).await.unwrap();
    let receipt = data_of(&state, "feedback-verify");
    assert_includes(
        &receipt,
        json!({
            "argv": verify(),
            "exitCode": 0,
            "assurance": "input-bound",
            "inputs": { "network": "none", "prepare": [] },
        }),
    );
    let work = receipt["inputs"]["work"].as_str().unwrap();
    assert!(regexp!("^sha256:[0-9a-f]{64}$").test(work), "{work}");
    assert_includes(
        &data_of(&state, "feedback-candidate"),
        json!({ "assurance": "input-bound", "candidate": pushed }),
    );
    // A push that passed the earlier gates was scanned for the catalog's values.
    assert!(daemon.catalog_reads() > 0);
    let comments = world.tagged();
    assert_eq!(comments.len(), 1);
    assert!(comments[0].body.contains("@cal"), "{}", comments[0].body);
    // On input-bound evidence, the comment says verification passed.
    assert!(comments[0].body.contains("verify-1 passed"), "{}", comments[0].body);
    let lane = async || daemon.lanes.get(&daemon.key()).await.unwrap();
    assert_includes(&lane().await, json!({ "state": "idle", "rounds": 1 }));

    // GitHub moves the pull request's head to the pushed commit. Orrery's own push and comment are not
    // feedback: nothing is journaled as accepted, no batch, no run.
    world.sync_head();
    let quiet = daemon.cycle().await;
    assert_eq!(quiet.batches().len(), 0);
    assert_eq!(daemon.runs().await.len(), 1);

    // Round 2, on the new head.
    world.review("COMMENTED", "One more.", &[]);
    let second = daemon.cycle().await;
    assert_eq!(only_batch(&second).head_sha, pushed);
    assert!(ended(&second.published), "{:?}", second.published);
    let pushed_again = world.head();
    assert_eq!(world.branch_log(), [head.as_str(), &pushed, &pushed_again]);
    assert_eq!(world.tagged().len(), 2);
    assert_eq!(daemon.runs().await.len(), 2);
    assert_includes(&lane().await, json!({ "state": "idle", "rounds": 2 }));

    // An approval from the enrolled reviewer ends the loop: the round count resets, no run.
    world.sync_head();
    world.review("APPROVED", "", &[]);
    daemon.cycle().await;
    daemon.cycle().await;
    assert_includes(&lane().await, json!({ "state": "idle", "rounds": 0 }));
    assert_eq!(daemon.runs().await.len(), 2);
    assert_eq!(world.branch_log(), [head, pushed, pushed_again]);
    assert_eq!(world.tagged().len(), 2);
    assert_eq!(*daemon.failed_executions.borrow(), [""; 0]);
    daemon.close().await;
}

#[tokio::test(flavor = "local")]
async fn with_the_flag_off_builds_no_intake_so_nothing_is_journaled_dispatched_or_published() {
    let _flags = only_features(&[]);
    let world = FeedbackWorld::new().await;
    let daemon = FeedbackDaemon::open(&world, FeedbackDaemonOptions::default()).await;
    let built = create_feedback_intake(&FeedbackIntakeWiring {
        config_dir: world.config_dir.clone(),
        store_dir: world.store_dir(),
        workspace_id: "ws".to_owned(),
        config: daemon.wiring.catalog.clone(),
        credentials: daemon.wiring.credentials.clone(),
        audit: None,
        leases: Rc::new(InMemoryLeaseStore::default()),
        holder: "daemon".to_owned(),
        logger: silent_logger(),
        enabled: None,
        store: None,
        secrets: None,
        base_url: None,
        fetch: None,
        own_effects: None,
        now: None,
        journal: None,
        payloads: None,
    });
    assert!(built.is_none());
    daemon.close().await;
}
