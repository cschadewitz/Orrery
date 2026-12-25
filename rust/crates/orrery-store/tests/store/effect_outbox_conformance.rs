//! Conformance for the effect outbox (#1852): one immutable intent per effect, at most one settled
//! outcome, `uncertain` kept but never settling. Two `outbox()` handles on one durable root stand in
//! for two processes.

use std::rc::Rc;

use futures_util::future::join;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_model::{
    FeedbackEffectIntent, FeedbackEffectIntentComment, FeedbackEffectIntentPush, FeedbackEffectOutcome,
    FeedbackEffectOutcomeComment, FeedbackEffectOutcomeKind, FeedbackEffectOutcomePush, FeedbackLaneKey,
    FeedbackReasonCode, HookEventName, HookHttpEffectIntent, HookHttpEffectOutcome, HookHttpEffectOutcomeOutcome,
    HookHttpEffectOutcomeReason,
};
use orrery_store::{
    EffectOutbox, EffectState, EffectView, FeedbackEffectOutbox, FeedbackEffectRecord, InMemoryDurableInbox,
    InboxFence, InboxFenceOptions, InboxGuard, InboxWriteOptions, RecordedIntent, RecordedOutcome,
    feedback_effect_record_schema, feedback_outbox_id, hook_http_effect_record_schema,
};
use pretty_assertions::assert_eq;

use crate::inboxes::InboxRoot;
use crate::refusal::assert_refused;
use crate::support::{read, write};

type Root = InboxRoot<FeedbackEffectRecord>;

fn on_file() -> Root {
    Root::file("effects", feedback_effect_record_schema)
}

/// Run `test` on every backend.
async fn each(test: impl AsyncFn(&Root)) {
    test(&Root::memory("effects", feedback_effect_record_schema)).await;
    test(&on_file()).await;
}

fn outbox(b: &Root) -> FeedbackEffectOutbox {
    EffectOutbox::new(b.inbox())
}

const ID: &str = "github-42";
const AT: &str = "2026-12-10T00:01:00.000Z";

fn lane() -> FeedbackLaneKey {
    FeedbackLaneKey {
        workspace_id: "ws".to_owned(),
        repository_id: 42,
        pr_number: 7,
    }
}

fn push_intent(effect_id: &str) -> FeedbackEffectIntentPush {
    FeedbackEffectIntentPush {
        effect_id: effect_id.to_owned(),
        batch_id: format!("sha256:{}", "b".repeat(64)),
        run_id: "run-1".to_owned(),
        lane: lane(),
        created_at: "2026-12-10T00:00:00.000Z".to_owned(),
        r#ref: "refs/heads/feature".to_owned(),
        expected_head: "a".repeat(40),
        candidate: "c".repeat(40),
    }
}

pub fn push(effect_id: &str) -> FeedbackEffectIntent {
    push_intent(effect_id).into()
}

fn comment() -> FeedbackEffectIntent {
    let push = push_intent("comment-1");
    FeedbackEffectIntentComment {
        effect_id: push.effect_id,
        batch_id: push.batch_id,
        run_id: push.run_id,
        lane: push.lane,
        created_at: push.created_at,
        body_digest: format!("sha256:{}", "d".repeat(64)),
    }
    .into()
}

fn outcome(effect_id: &str, kind: FeedbackEffectOutcomeKind) -> FeedbackEffectOutcomePush {
    FeedbackEffectOutcomePush::new(effect_id.to_owned(), kind, AT.to_owned())
}

pub fn pushed(effect_id: &str) -> FeedbackEffectOutcome {
    FeedbackEffectOutcomePush {
        remote_head: Some("c".repeat(40)),
        ..outcome(effect_id, FeedbackEffectOutcomeKind::Success)
    }
    .into()
}

fn failed(effect_id: &str) -> FeedbackEffectOutcome {
    FeedbackEffectOutcomePush {
        reason: Some(FeedbackReasonCode::HeadMoved),
        ..outcome(effect_id, FeedbackEffectOutcomeKind::Failed)
    }
    .into()
}

pub fn uncertain(effect_id: &str) -> FeedbackEffectOutcome {
    FeedbackEffectOutcomePush {
        reason: Some(FeedbackReasonCode::EffectUncertain),
        ..outcome(effect_id, FeedbackEffectOutcomeKind::Uncertain)
    }
    .into()
}

fn any() -> InboxWriteOptions {
    InboxWriteOptions::default()
}

fn at(seq: i64) -> InboxWriteOptions {
    InboxWriteOptions {
        expected_seq: Some(seq),
        ..any()
    }
}

fn under(fence: &InboxFence) -> InboxWriteOptions {
    InboxWriteOptions {
        fence: Some(fence.clone()),
        ..any()
    }
}

async fn acquire(b: &Root, holder: &str) -> InboxFence {
    let options = InboxFenceOptions::default();
    b.inbox().acquire_fence(ID, holder, options).await.unwrap()
}

fn intent_recorded(intent: FeedbackEffectIntent, fresh: bool) -> RecordedIntent<FeedbackEffectIntent> {
    RecordedIntent { intent, fresh }
}

fn outcome_recorded(outcome: FeedbackEffectOutcome, fresh: bool) -> RecordedOutcome<FeedbackEffectOutcome> {
    RecordedOutcome { outcome, fresh }
}

fn pending(intent: FeedbackEffectIntent, seq: i64) -> EffectView<FeedbackEffectIntent, FeedbackEffectOutcome> {
    EffectView {
        intent,
        state: EffectState::Pending,
        outcome: None,
        uncertain: None,
        seq,
    }
}

async fn states(b: &Root) -> Vec<(String, EffectState)> {
    let views = outbox(b).list(ID).await.unwrap();
    views
        .iter()
        .map(|view| (view.intent.effect_id().to_owned(), view.state))
        .collect()
}

async fn state_of(b: &Root, effect_id: &str) -> EffectState {
    outbox(b).get(ID, effect_id).await.unwrap().unwrap().state
}

#[track_caller]
fn assert_stale<T: std::fmt::Debug>(result: Result<T>, reason: &str) {
    assert_refused(result, ErrorCode::RevisionStale, json!({ "reason": reason }));
}

#[tokio::test(flavor = "local")]
async fn keeps_one_immutable_intent_per_effect_the_same_intent_replays_another_is_a_conflict() {
    each(async |b| {
        let first = outbox(b).record_intent(ID, push("push-1"), any()).await.unwrap();
        assert_eq!(first, intent_recorded(push("push-1"), true));
        // A replay after a crash rebuilds the intent with a new time: the stored one is returned.
        let later = FeedbackEffectIntentPush {
            created_at: "2026-12-11T00:00:00.000Z".to_owned(),
            ..push_intent("push-1")
        };
        let again = outbox(b).record_intent(ID, later.into(), any()).await.unwrap();
        assert_eq!(again, intent_recorded(push("push-1"), false));
        let other = FeedbackEffectIntentPush {
            candidate: "e".repeat(40),
            ..push_intent("push-1")
        };
        let conflict = outbox(b).record_intent(ID, other.into(), any()).await;
        assert_refused(conflict, ErrorCode::RetryConflict, json!({ "reason": "key-conflict" }));
        assert_eq!(
            outbox(b).get(ID, "push-1").await.unwrap(),
            Some(pending(push("push-1"), 0))
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn settles_an_effect_once_the_same_outcome_replays_another_is_a_conflict() {
    each(async |b| {
        outbox(b).record_intent(ID, push("push-1"), any()).await.unwrap();
        let first = outbox(b).record_outcome(ID, pushed("push-1"), any()).await.unwrap();
        assert_eq!(first, outcome_recorded(pushed("push-1"), true));
        let FeedbackEffectOutcome::Push(later) = pushed("push-1") else {
            unreachable!()
        };
        let later = FeedbackEffectOutcomePush {
            at: "2026-12-12T00:00:00.000Z".to_owned(),
            ..later
        };
        let again = outbox(b).record_outcome(ID, later.into(), any()).await.unwrap();
        assert_eq!(again, outcome_recorded(pushed("push-1"), false));
        let conflict = outbox(b).record_outcome(ID, failed("push-1"), any()).await;
        assert_refused(conflict, ErrorCode::RetryConflict, json!({}));
        let view = outbox(b).get(ID, "push-1").await.unwrap().unwrap();
        assert_eq!(
            (view.state, view.outcome),
            (EffectState::Success, Some(pushed("push-1")))
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_an_outcome_with_no_intent_or_of_another_kind_writing_nothing() {
    each(async |b| {
        let unknown = outbox(b).record_outcome(ID, pushed("push-1"), any()).await;
        assert_refused(unknown, ErrorCode::InboxInvalid, json!({ "reason": "effect-unknown" }));
        outbox(b).record_intent(ID, comment(), any()).await.unwrap();
        let other = outbox(b).record_outcome(ID, pushed("comment-1"), any()).await;
        let error = assert_refused(other, ErrorCode::InboxInvalid, json!({ "reason": "effect-kind" }));
        assert_eq!(error.message(), "outbox github-42: a push outcome for a comment effect");
        assert_eq!(outbox(b).list(ID).await.unwrap(), [pending(comment(), 0)]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_the_first_uncertain_record_lets_the_effect_settle_after_it_and_not_before_it() {
    each(async |b| {
        let outbox = outbox(b);
        outbox.record_intent(ID, push("push-1"), any()).await.unwrap();
        let first = outbox.record_outcome(ID, uncertain("push-1"), any()).await.unwrap();
        assert_eq!(first, outcome_recorded(uncertain("push-1"), true));
        let later = FeedbackEffectOutcomePush {
            reason: Some(FeedbackReasonCode::ProviderRefused),
            ..self::outcome("push-1", FeedbackEffectOutcomeKind::Uncertain)
        };
        let again = self::outbox(b).record_outcome(ID, later.into(), any()).await.unwrap();
        assert_eq!(again, outcome_recorded(uncertain("push-1"), false));
        let view = outbox.get(ID, "push-1").await.unwrap().unwrap();
        assert_eq!(
            (view.state, &view.uncertain),
            (EffectState::Uncertain, &Some(uncertain("push-1")))
        );
        assert!(view.state.is_open());

        outbox.record_outcome(ID, pushed("push-1"), any()).await.unwrap();
        let view = outbox.get(ID, "push-1").await.unwrap().unwrap();
        assert_eq!(
            (view.state, view.outcome),
            (EffectState::Success, Some(pushed("push-1")))
        );
        assert_eq!(view.uncertain, Some(uncertain("push-1")));
        assert!(!view.state.is_open());

        outbox.record_intent(ID, push("push-2"), any()).await.unwrap();
        outbox.record_outcome(ID, failed("push-2"), any()).await.unwrap();
        assert_stale(
            outbox.record_outcome(ID, uncertain("push-2"), any()).await,
            "effect-settled",
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn lists_effects_in_intent_order() {
    each(async |b| {
        let outbox = outbox(b);
        outbox.record_intent(ID, push("push-1"), any()).await.unwrap();
        outbox.record_intent(ID, comment(), any()).await.unwrap();
        outbox.record_outcome(ID, pushed("push-1"), any()).await.unwrap();
        let expected = [
            ("push-1".to_owned(), EffectState::Success),
            ("comment-1".to_owned(), EffectState::Pending),
        ];
        assert_eq!(states(b).await, expected);
        assert_eq!(outbox.list(&feedback_outbox_id(43).unwrap()).await.unwrap(), []);
        assert_eq!(outbox.outboxes().await.unwrap(), [ID]);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn writes_only_under_the_current_fence_once_the_outbox_has_one() {
    each(async |b| {
        let outbox = outbox(b);
        let a = acquire(b, "publisher-a").await;
        outbox.record_intent(ID, push("push-1"), under(&a)).await.unwrap();
        acquire(b, "publisher-b").await;
        assert_stale(outbox.record_intent(ID, comment(), under(&a)).await, "fence-stale");
        for outcome in [pushed("push-1"), uncertain("push-1")] {
            assert_stale(outbox.record_outcome(ID, outcome, under(&a)).await, "fence-stale");
        }
        assert_eq!(state_of(b, "push-1").await, EffectState::Pending);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn keeps_a_callers_expected_seq_on_an_uncertain_record_a_stale_one_writes_nothing() {
    each(async |b| {
        let outbox = outbox(b);
        outbox.record_intent(ID, push("push-1"), any()).await.unwrap();
        // The caller checked the outbox at seq 1; another effect landed since.
        self::outbox(b).record_intent(ID, comment(), any()).await.unwrap();
        let moved = outbox.record_outcome(ID, uncertain("push-1"), at(1)).await;
        let details = json!({ "reason": "moved", "expectedSeq": 1, "nextSeq": 2 });
        assert_refused(moved, ErrorCode::RevisionStale, details);
        assert_eq!(state_of(b, "push-1").await, EffectState::Pending);
        // At the current revision it writes, exactly there.
        let written = outbox.record_outcome(ID, uncertain("push-1"), at(2)).await.unwrap();
        assert_eq!(written, outcome_recorded(uncertain("push-1"), true));
        assert_eq!(b.inbox().state(ID).await.unwrap().next_seq, 3);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn replays_an_uncertain_record_only_at_the_callers_revision() {
    each(async |b| {
        let outbox = outbox(b);
        outbox.record_intent(ID, push("push-1"), any()).await.unwrap();
        outbox.record_outcome(ID, uncertain("push-1"), at(1)).await.unwrap();
        // The same call again (a lost acknowledgement): the marker is the write that revision
        // described. At the current revision, too.
        for seq in [1, 2] {
            let replay = outbox.record_outcome(ID, uncertain("push-1"), at(seq)).await.unwrap();
            assert_eq!(replay, outcome_recorded(uncertain("push-1"), false));
        }
        // A caller that checked before the marker, or one that is behind later writes, is stale.
        assert_stale(outbox.record_outcome(ID, uncertain("push-1"), at(0)).await, "moved");
        outbox.record_intent(ID, comment(), any()).await.unwrap();
        assert_stale(outbox.record_outcome(ID, uncertain("push-1"), at(2)).await, "moved");
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn refuses_an_uncertain_record_on_a_settled_effect_even_at_the_callers_revision() {
    each(async |b| {
        let outbox = outbox(b);
        outbox.record_intent(ID, push("push-1"), any()).await.unwrap();
        outbox.record_outcome(ID, pushed("push-1"), any()).await.unwrap();
        assert_stale(
            outbox.record_outcome(ID, uncertain("push-1"), at(2)).await,
            "effect-settled",
        );
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn checks_the_fence_on_an_uncertain_replay_as_on_a_write() {
    each(async |b| {
        let outbox = outbox(b);
        let record = async |options| outbox.record_outcome(ID, uncertain("push-1"), options).await;
        let a = acquire(b, "publisher-a").await;
        outbox.record_intent(ID, push("push-1"), under(&a)).await.unwrap();
        assert!(record(under(&a)).await.unwrap().fresh);
        assert!(!record(under(&a)).await.unwrap().fresh);
        // No fence, and a fence lost to another publisher, are both refused on the replay.
        assert_stale(record(any()).await, "fence-required");
        let next = acquire(b, "publisher-b").await;
        assert_stale(record(under(&a)).await, "fence-stale");
        assert!(!record(under(&next)).await.unwrap().fresh);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn lets_exactly_one_of_two_concurrent_different_settled_outcomes_win_across_handles() {
    each(async |b| {
        outbox(b).record_intent(ID, push("push-1"), any()).await.unwrap();
        let (first, second) = (outbox(b), outbox(b));
        let (first, second) = join(
            first.record_outcome(ID, pushed("push-1"), any()),
            second.record_outcome(ID, failed("push-1"), any()),
        )
        .await;
        assert_ne!(first.is_ok(), second.is_ok());
        let expected = if first.is_ok() {
            EffectState::Success
        } else {
            EffectState::Failed
        };
        assert_eq!(state_of(b, "push-1").await, expected);
    })
    .await;
}

#[test]
fn refuses_an_outbox_id_that_is_not_a_repository_id() {
    assert_eq!(feedback_outbox_id(42).unwrap(), ID);
    for id in [0, -1, 1 << 60] {
        assert_refused(
            feedback_outbox_id(id),
            ErrorCode::InboxInvalid,
            json!({ "reason": "inbox-id" }),
        );
    }
}

#[tokio::test(flavor = "local")]
async fn keeps_the_effects_of_hooks_too() {
    let inbox = InMemoryDurableInbox::new(hook_http_effect_record_schema, None);
    let outbox = EffectOutbox::new(Rc::new(inbox));
    let delivery_id = format!("hd_{}", "0".repeat(26));
    let effect_id = format!("{delivery_id}.1");
    let intent = HookHttpEffectIntent {
        effect_id: effect_id.clone(),
        delivery_id,
        attempt: 1,
        hook_ref: "hook".to_owned(),
        event: HookEventName::ALL[0],
        body_digest: format!("sha256:{}", "a".repeat(64)),
        body_bytes: 2,
        created_at: AT.to_owned(),
    };
    outbox.record_intent("hooks", intent.clone(), any()).await.unwrap();
    let outcome = HookHttpEffectOutcome {
        reason: Some(HookHttpEffectOutcomeReason::Interrupted),
        ..HookHttpEffectOutcome::new(effect_id.clone(), HookHttpEffectOutcomeOutcome::Held, AT.to_owned())
    };
    outbox.record_outcome("hooks", outcome.clone(), any()).await.unwrap();
    let view = outbox.get("hooks", &effect_id).await.unwrap().unwrap();
    assert_eq!(
        (view.intent, view.state, view.outcome),
        (intent, EffectState::Held, Some(outcome))
    );
}

#[tokio::test(flavor = "local")]
async fn settles_a_comment_with_its_own_outcome() {
    let b = on_file();
    outbox(&b).record_intent(ID, comment(), any()).await.unwrap();
    let posted = FeedbackEffectOutcomeComment {
        comment_id: Some(9),
        ..FeedbackEffectOutcomeComment::new(
            "comment-1".to_owned(),
            FeedbackEffectOutcomeKind::Success,
            AT.to_owned(),
        )
    };
    outbox(&b).record_outcome(ID, posted.into(), any()).await.unwrap();
    assert_eq!(state_of(&b, "comment-1").await, EffectState::Success);
}

// Another writer wrote its whole record and lost the newline (and its acknowledgement). The inbox
// refuses to append behind it (`tail-unsettled`); the outbox settles it under the caller's own fence
// and guard and decides the write again against it.

/// Take the newline off the last record.
fn unsettle_tail(b: &Root) {
    let text = read(&b.path(ID));
    write(&b.path(ID), text.strip_suffix('\n').unwrap());
}

/// A pushed effect whose outcome is not committed.
async fn unsettled_push(b: &Root) {
    outbox(b).record_intent(ID, push("push-1"), any()).await.unwrap();
    outbox(b).record_outcome(ID, pushed("push-1"), any()).await.unwrap();
    unsettle_tail(b);
}

#[tokio::test(flavor = "local")]
async fn settles_another_writers_unterminated_outcome_then_replays_the_same_outcome() {
    let b = on_file();
    unsettled_push(&b).await;
    // Not committed: readers do not see it yet.
    assert_eq!(state_of(&b, "push-1").await, EffectState::Pending);
    let replay = outbox(&b).record_outcome(ID, pushed("push-1"), any()).await.unwrap();
    assert_eq!(replay, outcome_recorded(pushed("push-1"), false));
    assert!(read(&b.path(ID)).ends_with('\n'));
    assert_eq!(state_of(&b, "push-1").await, EffectState::Success);
}

#[tokio::test(flavor = "local")]
async fn refuses_a_conflicting_outcome_once_the_unterminated_one_is_settled_and_an_uncertain_behind_it() {
    let b = on_file();
    unsettled_push(&b).await;
    let conflict = outbox(&b).record_outcome(ID, failed("push-1"), any()).await;
    assert_refused(conflict, ErrorCode::RetryConflict, json!({}));
    assert_eq!(state_of(&b, "push-1").await, EffectState::Success);

    let c = on_file();
    unsettled_push(&c).await;
    assert_stale(
        outbox(&c).record_outcome(ID, uncertain("push-1"), any()).await,
        "effect-settled",
    );
}

#[tokio::test(flavor = "local")]
async fn settles_only_under_the_current_fence_and_guard_a_refused_settle_changes_no_byte() {
    let b = on_file();
    let stale = acquire(&b, "old").await;
    let current = acquire(&b, "new").await;
    outbox(&b)
        .record_intent(ID, push("push-1"), under(&current))
        .await
        .unwrap();
    outbox(&b)
        .record_outcome(ID, pushed("push-1"), under(&current))
        .await
        .unwrap();
    unsettle_tail(&b);
    let before = read(&b.path(ID));
    assert_stale(
        outbox(&b).record_intent(ID, comment(), under(&stale)).await,
        "fence-stale",
    );
    let refuse: InboxGuard = Rc::new(|| Box::pin(async { Err(OrreryError::plain("lease lost")) }));
    let guarded = InboxWriteOptions {
        guard: Some(refuse),
        ..under(&current)
    };
    let refused = outbox(&b).record_intent(ID, comment(), guarded).await.unwrap_err();
    assert_eq!(refused.to_string(), "lease lost");
    assert_eq!(read(&b.path(ID)), before);
    // The holder settles it and appends behind it.
    assert!(
        outbox(&b)
            .record_intent(ID, comment(), under(&current))
            .await
            .unwrap()
            .fresh
    );
    let expected = [
        ("push-1".to_owned(), EffectState::Success),
        ("comment-1".to_owned(), EffectState::Pending),
    ];
    assert_eq!(states(&b).await, expected);
}
