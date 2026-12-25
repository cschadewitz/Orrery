//! packages/engine/test/feedback-comment-publisher.test.ts: the rendered text, and publishing once
//! through the outbox with reconciliation by tag. The provider is a scripted port here;
//! `crate::github::write_client`'s tests run the same publisher against the fake GitHub.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use orrery_base::OrreryError;
use orrery_model::FeedbackEffectOutcome;
use orrery_store::{DurableInbox as _, EffectOutbox, EffectState, FeedbackEffectOutbox, InboxFenceOptions};
use pretty_assertions::assert_eq;

use super::*;
use crate::testing::publishing::{OUTBOX, lane, memory_inbox, memory_outbox};

use FeedbackReasonCode as Reason;

const KEY: [u8; 32] = [7; 32];
const PUBLISHER: i64 = 4242;
const TARGET: CommentTarget = CommentTarget {
    repository_id: 42,
    pr_number: 7,
};

fn granted() -> FeedbackCommentAuthority {
    FeedbackCommentAuthority {
        repository_id: 42,
        pr_number: 7,
        binding_revision: 1,
        publisher_account_id: PUBLISHER,
        refusal: None,
    }
}

/// The batch's binding revision is 1; `now` is the authority at each read.
fn scope_of(now: impl Fn() -> Option<FeedbackCommentAuthority> + 'static) -> CommentScope {
    CommentScope {
        binding_revision: 1,
        authority: Rc::new(move |_| {
            let now = now();
            Box::pin(async move { Ok(now) })
        }),
    }
}

fn scope() -> CommentScope {
    scope_of(|| Some(granted()))
}

fn item(
    kind: FeedbackEventKind,
    native_id: i64,
    status: FeedbackItemStatus,
    note: impl Into<String>,
) -> FeedbackCommentItem {
    FeedbackCommentItem {
        kind,
        native_id,
        status,
        note: Some(note.into()),
    }
}

fn reviewer(id: i64, login: &str) -> FeedbackCommentReviewer {
    FeedbackCommentReviewer {
        id,
        login: login.to_owned(),
    }
}

fn report() -> FeedbackCommentReport {
    let passed = |label: &str| FeedbackCommentVerify {
        label: label.to_owned(),
        passed: true,
    };
    use FeedbackEventKind::{Review, ReviewComment};
    use FeedbackItemStatus::{Addressed, NeedsDecision, Unaddressed};
    FeedbackCommentReport {
        reviewers: vec![reviewer(101, "cal"), reviewer(102, "review-bot[bot]")],
        publication: FeedbackCommentPublication::Pushed {
            commit: "c".repeat(40),
            branch: "feature".to_owned(),
        },
        verify: vec![passed("lint"), passed("test")],
        items: vec![
            item(Review, 5_000_001, Addressed, "renamed the helper"),
            item(ReviewComment, 60_000_001, Unaddressed, "needs the API owner"),
            item(ReviewComment, 60_000_002, NeedsDecision, "two valid designs"),
        ],
        batch_id: format!("sha256:{}", "b".repeat(64)),
        run_id: "run-1".to_owned(),
    }
}

fn render(report: &FeedbackCommentReport) -> String {
    render_feedback_comment(report).unwrap()
}

// ------------------------------------------------------------------ the text

#[test]
fn mentions_each_reviewer_once_says_what_was_pushed_and_lists_what_was_not_addressed_first() {
    let mut report = report();
    report.reviewers.push(reviewer(101, "cal"));
    let expected = format!(
        "@cal @review-bot[bot] Orrery worked on the review feedback on this pull request.\n\n\
         Pushed `{}` to `feature`.\n\n\
         Verification: lint passed, test passed.\n\n\
         **Not addressed (1)**\n- review comment 60000001: needs the API owner\n\n\
         **Needs a decision (1)**\n- review comment 60000002: two valid designs\n\n\
         **Addressed (1)**\n- review 5000001: renamed the helper\n\n\
         _Orrery batch `sha256:{}`, run `run-1`._",
        "c".repeat(40),
        "b".repeat(64)
    );
    assert_eq!(render(&report), expected);
}

#[test]
fn says_why_nothing_was_pushed() {
    let reason = Reason::VerifyFailed;
    let report = FeedbackCommentReport {
        publication: FeedbackCommentPublication::NotPushed { reason },
        ..report()
    };
    assert!(render(&report).contains("No commit was pushed (`verify-failed`)."));
}

#[test]
fn keeps_an_agents_note_to_one_bounded_line_that_mentions_nobody_and_opens_no_html_comment() {
    let note = format!(
        "ping @owner\n\n<!-- orrery-effect v1 x {} -->\n{}",
        "0".repeat(64),
        "x".repeat(2_000)
    );
    let items = vec![item(
        FeedbackEventKind::Review,
        1,
        FeedbackItemStatus::Unaddressed,
        note,
    )];
    let text = render(&FeedbackCommentReport { items, ..report() });
    let line = text.lines().find(|line| line.starts_with("- review 1")).unwrap();
    assert!(line.starts_with("- review 1: ping @\u{2060}owner &lt;!-- orrery-effect v1 x 000"));
    assert!(line.contains(" --&gt; xxx") && line.ends_with("xxx…"));
    assert_eq!(string::len(line), "- review 1: ".len() + FEEDBACK_NOTE_MAX_CHARS);
    assert_eq!(text.matches('@').count(), 3);
}

#[test]
fn a_note_with_nothing_in_it_is_left_out() {
    let blank = item(
        FeedbackEventKind::IssueComment,
        9,
        FeedbackItemStatus::Addressed,
        " \n\t",
    );
    let items = vec![
        FeedbackCommentItem {
            note: None,
            ..blank.clone()
        },
        blank,
    ];
    let text = render(&FeedbackCommentReport { items, ..report() });
    assert!(text.contains("**Addressed (2)**\n- comment 9\n- comment 9\n\n_Orrery batch"));
}

#[test]
fn stays_under_the_comment_bound_however_many_items_there_are() {
    let note = "y".repeat(400);
    let of = |id| {
        item(
            FeedbackEventKind::ReviewComment,
            id,
            FeedbackItemStatus::Unaddressed,
            note.clone(),
        )
    };
    let items: Vec<_> = (1..=2_000).map(of).collect();
    let text = render(&FeedbackCommentReport { items, ..report() });
    assert!(string::len(&text) <= FEEDBACK_COMMENT_MAX_CHARS);
    let listed = text.matches("- review comment").count();
    assert!(text.contains(&format!("…and {} more, in the run's report.", 2_000 - listed)));
}

#[test]
fn refuses_a_login_that_is_not_one() {
    let reviewers = vec![reviewer(1, "a b")];
    let error = render_feedback_comment(&FeedbackCommentReport { reviewers, ..report() }).unwrap_err();
    assert!(error.is(ErrorCode::ConfigInvalid));
    assert_eq!(error.message(), "a reviewer login is not a GitHub login");
}

// ------------------------------------------------------------------ publishing

enum Create {
    Answer(CommentCreateResult),
    /// The comment is made and the answer lost.
    Lose,
    Fail,
}

/// A provider double: comments in a list, and scripted answers for `create` and `list`.
#[derive(Default)]
struct ScriptedPort {
    comments: RefCell<Vec<ListedComment>>,
    creates: RefCell<VecDeque<Create>>,
    lists: RefCell<VecDeque<CommentListResult>>,
    posted: RefCell<Vec<CommentTarget>>,
    listed: Cell<usize>,
}

impl ScriptedPort {
    fn add(&self, id: i64, body: impl Into<String>, author_id: Option<i64>) {
        let body = body.into();
        self.comments.borrow_mut().push(ListedComment { id, body, author_id });
    }

    fn count(&self) -> usize {
        self.comments.borrow().len()
    }

    fn next_create(&self, answer: Create) {
        self.creates.borrow_mut().push_back(answer);
    }
}

#[async_trait(?Send)]
impl FeedbackCommentPort for ScriptedPort {
    async fn create(&self, target: CommentTarget, body: &str) -> Result<CommentCreateResult> {
        self.posted.borrow_mut().push(target);
        let scripted = self.creates.borrow_mut().pop_front();
        match scripted {
            Some(Create::Answer(answer)) => return Ok(answer),
            Some(Create::Fail) => return Err(OrreryError::plain("socket hang up")),
            Some(Create::Lose) | None => {}
        }
        let comment_id = 901 + self.count() as i64;
        self.add(comment_id, body, Some(PUBLISHER));
        Ok(match scripted {
            Some(_) => CommentCreateResult::Unknown,
            None => CommentCreateResult::Created { comment_id },
        })
    }

    async fn list(&self, _target: CommentTarget) -> Result<CommentListResult> {
        self.listed.set(self.listed.get() + 1);
        let scripted = self.lists.borrow_mut().pop_front();
        Ok(scripted.unwrap_or_else(|| listing(&self.comments.borrow(), true)))
    }
}

fn listing(comments: &[ListedComment], complete: bool) -> CommentListResult {
    CommentListResult::Listed {
        comments: comments.to_vec(),
        complete,
    }
}

struct World {
    outbox: FeedbackEffectOutbox,
    provider: Rc<ScriptedPort>,
    publisher: CommentPublisher,
    intent: FeedbackCommentIntent,
    body: String,
}

impl World {
    fn new() -> Self {
        Self::with(memory_outbox(), None)
    }

    fn with(outbox: FeedbackEffectOutbox, write_options: Option<EffectWriteOptions>) -> Self {
        let provider = Rc::new(ScriptedPort::default());
        let publisher = CommentPublisher::new(CommentPublisherOptions {
            outbox: outbox.clone(),
            outbox_id: OUTBOX.to_owned(),
            port: provider.clone(),
            effect_key: KEY.into(),
            write_options,
            clock: orrery_base::system_clock(),
        });
        let effect = FeedbackCommentEffect {
            effect_id: "comment-1".to_owned(),
            batch_id: report().batch_id,
            run_id: "run-1".to_owned(),
            lane: lane(),
        };
        let PreparedComment { intent, body } = publisher.prepare(effect, &render(&report())).unwrap();
        World {
            outbox,
            provider,
            publisher,
            intent,
            body,
        }
    }

    async fn publish(&self, scope: &CommentScope) -> PublishResult {
        self.publisher.publish(&self.intent, &self.body, scope).await.unwrap()
    }

    async fn reconcile(&self, scope: &CommentScope) -> PublishResult {
        self.publisher.reconcile(&self.intent, &self.body, scope).await.unwrap()
    }

    async fn states(&self) -> Vec<EffectState> {
        let views = self.outbox.list(OUTBOX).await.unwrap();
        views.iter().map(|view| view.state).collect()
    }
}

/// The state, the reason and the comment of a result.
fn verdict(result: &PublishResult) -> (EffectState, Option<Reason>, Option<i64>) {
    match &result.outcome {
        Some(FeedbackEffectOutcome::Comment(comment)) => (result.state, comment.reason, comment.comment_id),
        other => panic!("not a comment's outcome: {other:?}"),
    }
}

const UNCERTAIN: (EffectState, Option<Reason>, Option<i64>) =
    (EffectState::Uncertain, Some(Reason::EffectUncertain), None);

fn posted_as(id: i64) -> (EffectState, Option<Reason>, Option<i64>) {
    (EffectState::Success, None, Some(id))
}

#[tokio::test(flavor = "local")]
async fn posts_once_a_duplicate_publication_calls_nothing_and_returns_the_stored_outcome() {
    let world = World::new();
    let first = world.publish(&scope()).await;
    assert_eq!(verdict(&first), posted_as(901));
    assert_eq!(world.publish(&scope()).await, first);
    assert_eq!(world.provider.count(), 1);
    let view = world.outbox.get(OUTBOX, "comment-1").await.unwrap().unwrap();
    assert_eq!(view.intent, FeedbackEffectIntent::Comment(world.intent));
}

#[tokio::test(flavor = "local")]
async fn refuses_a_body_that_is_not_the_one_the_intent_names_recording_nothing() {
    let world = World::new();
    let untagged = FeedbackCommentIntent {
        body_digest: digest_of("plain"),
        ..world.intent.clone()
    };
    for (intent, body, reason) in [
        (&world.intent, format!("{} ", world.body), "body-digest"),
        (&untagged, "plain".to_owned(), "effect-tag"),
    ] {
        let error = world.publisher.publish(intent, &body, &scope()).await.unwrap_err();
        assert!(error.is(ErrorCode::RetryConflict));
        assert_eq!(error.detail("reason"), Some(&reason.into()));
    }
    assert_eq!(world.states().await, []);
}

#[tokio::test(flavor = "local")]
async fn settles_a_lost_response_by_finding_its_own_tagged_comment_never_posting_twice() {
    let world = World::new();
    world.provider.next_create(Create::Lose);
    assert_eq!(verdict(&world.publish(&scope()).await), UNCERTAIN);
    assert_eq!(world.provider.count(), 1);
    assert_eq!(verdict(&world.reconcile(&scope()).await), posted_as(901));
    assert_eq!(world.provider.count(), 1);
}

#[tokio::test(flavor = "local")]
async fn never_posts_again_on_reconcile_a_comment_that_is_not_listed_leaves_the_effect_uncertain() {
    let world = World::new();
    world.provider.next_create(Create::Answer(CommentCreateResult::Unknown));
    world.publish(&scope()).await;
    // A complete list without it is not proof the lost post did not happen (a list can lag).
    for list in [CommentListResult::Failed, listing(&[], false), listing(&[], true)] {
        world.provider.lists.borrow_mut().push_back(list);
        assert_eq!(verdict(&world.reconcile(&scope()).await), UNCERTAIN);
    }
    assert_eq!(verdict(&world.reconcile(&scope()).await), UNCERTAIN);
    assert_eq!((world.provider.count(), world.provider.posted.borrow().len()), (0, 1));
}

#[tokio::test(flavor = "local")]
async fn counts_only_its_own_accounts_comment_with_the_exact_stored_body_as_the_effect() {
    let world = World::new();
    let (provider, body) = (&world.provider, &world.body);
    provider.next_create(Create::Answer(CommentCreateResult::Unknown));
    world.publish(&scope()).await;
    // The exact tagged body under another account (a shared token, a copy), a quote, another
    // effect's tag, the body with no author, and a body tagged for another pull request.
    let ours = tag_scope(&lane());
    let elsewhere = EffectTagScope { pr_number: 8, ..ours };
    provider.add(500, body, Some(777));
    provider.add(501, format!("> {body}"), Some(PUBLISHER));
    let other = tag_comment(&KEY, "comment-other", ours, "x").unwrap();
    provider.add(502, other, Some(PUBLISHER));
    provider.add(503, body, None);
    let elsewhere = tag_comment(&KEY, "comment-1", elsewhere, &render(&report())).unwrap();
    provider.add(504, elsewhere, Some(PUBLISHER));
    assert_eq!(verdict(&world.reconcile(&scope()).await), UNCERTAIN);
    provider.add(506, body, Some(PUBLISHER));
    provider.add(505, body.replace('\n', "\r\n"), Some(PUBLISHER));
    assert_eq!(verdict(&world.reconcile(&scope()).await), posted_as(505));
}

#[tokio::test(flavor = "local")]
async fn settles_a_stored_intent_without_its_body() {
    let world = World::new();
    world.provider.next_create(Create::Lose);
    world.publish(&scope()).await;
    let publisher = &world.publisher;
    let settled = publisher.reconcile_stored("comment-1", &scope(), None).await.unwrap();
    assert_eq!(verdict(&settled), posted_as(901));
    let error = publisher
        .reconcile_stored("comment-2", &scope(), None)
        .await
        .unwrap_err();
    assert_eq!(error.message(), "no intent for effect comment-2");
}

#[tokio::test(flavor = "local")]
async fn fails_a_comment_the_provider_refuses_a_rate_limit_included_posting_nothing_more() {
    for retry_at in [None, Some(1_000)] {
        let world = World::new();
        let refusal = CommentCreateResult::Refused { retry_at };
        world.provider.next_create(Create::Answer(refusal));
        let failed = (EffectState::Failed, Some(Reason::ProviderRefused), None);
        assert_eq!(verdict(&world.publish(&scope()).await), failed);
        assert_eq!(verdict(&world.reconcile(&scope()).await), failed);
        assert_eq!(world.provider.posted.borrow().len(), 1);
    }
}

#[tokio::test(flavor = "local")]
async fn treats_a_port_that_fails_as_an_unknown_answer() {
    let world = World::new();
    world.provider.next_create(Create::Fail);
    assert_eq!(verdict(&world.publish(&scope()).await), UNCERTAIN);
}

// ------------------------------------------------- authority at the effect boundary

#[tokio::test(flavor = "local")]
async fn holds_a_new_comment_whose_authority_is_gone_changed_or_refusing_posting_nothing() {
    let changed = |change: fn(&mut FeedbackCommentAuthority)| {
        let mut now = granted();
        change(&mut now);
        Some(now)
    };
    for (now, reason) in [
        (None, Reason::BindingNotCurrent),
        (changed(|now| now.pr_number = 8), Reason::RepositoryMismatch),
        (changed(|now| now.repository_id = 43), Reason::RepositoryMismatch),
        (changed(|now| now.binding_revision = 2), Reason::BindingNotCurrent),
        (changed(|now| now.refusal = Some(Reason::PrNotOpen)), Reason::PrNotOpen),
        (
            changed(|now| now.publisher_account_id = 0),
            Reason::PublisherSecretUnavailable,
        ),
    ] {
        let world = World::new();
        let result = world.publish(&scope_of(move || now.clone())).await;
        assert_eq!(verdict(&result), (EffectState::Held, Some(reason), None));
        assert_eq!(world.provider.count(), 0);
    }
}

#[tokio::test(flavor = "local")]
async fn reads_the_authority_again_right_before_the_post_a_change_since_the_first_read_holds_it() {
    let changes: [(fn(&mut FeedbackCommentAuthority), Reason); 3] = [
        (|now| now.binding_revision = 2, Reason::BindingNotCurrent),
        (|now| now.publisher_account_id = 9, Reason::BindingNotCurrent),
        (
            |now| now.refusal = Some(Reason::BindingDisabled),
            Reason::BindingDisabled,
        ),
    ];
    for (change, reason) in changes {
        let world = World::new();
        let reads = Rc::new(Cell::new(0));
        let reading = reads.clone();
        let changing = scope_of(move || {
            reading.set(reading.get() + 1);
            let mut now = granted();
            if reading.get() > 1 {
                change(&mut now);
            }
            Some(now)
        });
        let result = world.publish(&changing).await;
        assert_eq!(verdict(&result), (EffectState::Held, Some(reason), None));
        assert_eq!((reads.get(), world.provider.count()), (2, 0));
    }
}

#[tokio::test(flavor = "local")]
async fn posts_only_to_the_intents_own_pull_request() {
    let world = World::new();
    world.publish(&scope()).await;
    assert_eq!(*world.provider.posted.borrow(), [TARGET]);
}

#[tokio::test(flavor = "local")]
async fn does_not_read_another_pull_request_for_an_open_comment_and_leaves_it_open() {
    let world = World::new();
    world
        .publisher
        .record(&world.intent, InboxWriteOptions::default())
        .await
        .unwrap();
    let elsewhere = FeedbackCommentAuthority {
        pr_number: 8,
        ..granted()
    };
    for (now, reason) in [
        (None, Reason::BindingNotCurrent),
        (Some(elsewhere), Reason::RepositoryMismatch),
    ] {
        let result = world.reconcile(&scope_of(move || now.clone())).await;
        assert_eq!((result.state, result.blocked), (EffectState::Pending, Some(reason)));
    }
    assert_eq!(world.provider.listed.get(), 0);
    // It may have been posted, so it can no longer be held.
    let error = world
        .publisher
        .hold(&world.intent, Reason::BindingDisabled)
        .await
        .unwrap_err();
    assert!(error.is(ErrorCode::RevisionStale));
    assert_eq!(error.message(), "effect comment-1 may have been sent; reconcile it");
}

#[tokio::test(flavor = "local")]
async fn refuses_the_post_when_the_outbox_fence_was_lost_after_the_intent() {
    let inbox = memory_inbox();
    let any = InboxFenceOptions::default;
    let mine = inbox.acquire_fence(OUTBOX, "publisher-a", any()).await.unwrap();
    let options = move || InboxWriteOptions {
        fence: Some(mine.clone()),
        ..InboxWriteOptions::default()
    };
    let world = World::with(EffectOutbox::new(inbox.clone()), Some(Rc::new(options)));
    let reads = Rc::new(Cell::new(0));
    let stolen = CommentScope {
        binding_revision: 1,
        authority: Rc::new(move |_| {
            let (inbox, reads) = (inbox.clone(), reads.clone());
            Box::pin(async move {
                reads.set(reads.get() + 1);
                // Another daemon takes the lease once the intent is durable, before the post.
                if reads.get() == 2 {
                    inbox.acquire_fence(OUTBOX, "publisher-b", any()).await?;
                }
                Ok(Some(granted()))
            })
        }),
    };
    let error = world
        .publisher
        .publish(&world.intent, &world.body, &stolen)
        .await
        .unwrap_err();
    assert!(error.is(ErrorCode::RevisionStale));
    assert_eq!(error.detail("reason"), Some(&"fence-stale".into()));
    assert_eq!(world.provider.count(), 0);
    assert_eq!(world.states().await, [EffectState::Pending]);
}

#[tokio::test(flavor = "local")]
async fn refuses_the_post_when_the_callers_guard_fails_after_the_intent() {
    let leased = Rc::new(Cell::new(true));
    let holding = leased.clone();
    let options = move || {
        let held = holding.clone();
        InboxWriteOptions {
            guard: Some(Rc::new(move || {
                let held = held.get();
                Box::pin(async move {
                    if held {
                        Ok(())
                    } else {
                        Err(OrreryError::plain("publisher lease lost"))
                    }
                })
            })),
            ..InboxWriteOptions::default()
        }
    };
    let world = World::with(memory_outbox(), Some(Rc::new(options)));
    let reads = Cell::new(0);
    let losing = scope_of(move || {
        reads.set(reads.get() + 1);
        leased.set(reads.get() < 2);
        Some(granted())
    });
    let error = world
        .publisher
        .publish(&world.intent, &world.body, &losing)
        .await
        .unwrap_err();
    assert_eq!(error.message(), "publisher lease lost");
    assert_eq!(world.provider.count(), 0);
}
