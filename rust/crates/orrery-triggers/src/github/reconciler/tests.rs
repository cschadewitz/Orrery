//! packages/integrations/test/github-reconciler.test.ts and github-baseline.test.ts, against the
//! fake GitHub.
//!
//! A scan: full enumeration by id into the journal with payloads first, edits, dismissals and
//! deletions, forks and strangers dropped, bounds and failures that never imply deletion, and a
//! checkpoint only after a complete scan.
//!
//! A baseline: what exists at enrollment is journaled as `baseline` from any account and never
//! accepted, the highest pull request number covers closed ones, a pull request at or below it that
//! was not in the baseline is adopted on first full read, an interrupted baseline leaves the binding
//! enrolling and resumes, and feedback arriving during the baseline scan is caught in either order.

use std::cell::{Cell, RefCell};

use orrery_base::{Promise, json};
use orrery_store::{InMemoryIntakePayloadStore, JsonlDurableInboxOptions, jsonl_intake_journal};
use pretty_assertions::assert_eq;

use super::*;
use crate::github::GitHubErrorKind;
use crate::testing::fake_github::{
    ClientOptions as _, FakeGitHub, FakeRepository, FakeUser, Fault, Pull, Review, TokenOptions,
};
use crate::testing::intake::{SHA_A, SHA_B, SHA_C, enroll_empty, events, memory_journal, review_states};

use FeedbackEventKind::{IssueComment, ReviewComment};
use FeedbackEventState::{Accepted, Baseline, Suppressed, Tombstoned};

struct World {
    gh: Rc<FakeGitHub>,
    owner: FakeUser,
    reviewer: FakeUser,
    stranger: FakeUser,
    repo: FakeRepository,
    journal: Rc<dyn IntakeJournal>,
    payloads: InMemoryIntakePayloadStore,
    binding: ReconcileBinding,
    routing: Rc<Routing>,
}

/// What the router below knows and saw.
struct Routing {
    enabled: Cell<bool>,
    /// Orrery's own comment ids.
    own: RefCell<HashSet<i64>>,
    /// The texts it was shown.
    routed: RefCell<Vec<String>>,
}

/// A synthetic router with the checks the reconciler must not pre-empt: the binding, Orrery's own
/// comments by id, and the review state (an inline comment's by its review's). Fails closed.
fn router(routing: &Rc<Routing>) -> IntakeRouter {
    let routing = routing.clone();
    Rc::new(move |input| {
        routing.routed.borrow_mut().push(input.body.to_owned());
        let observation = input.observation;
        let state = match observation.kind {
            FeedbackEventKind::Review => observation.review_state,
            _ => input.parent_review_state,
        };
        let submitted = matches!(
            state,
            Some(FeedbackReviewState::ChangesRequested | FeedbackReviewState::Commented)
        );
        let own =
            observation.kind != FeedbackEventKind::Review && routing.own.borrow().contains(&observation.native_id);
        let route = if own {
            IntakeRoute::Suppress(FeedbackReasonCode::OwnEffect)
        } else if !routing.enabled.get() {
            IntakeRoute::Suppress(FeedbackReasonCode::BindingDisabled)
        } else if observation.kind != IssueComment && !submitted {
            IntakeRoute::Suppress(FeedbackReasonCode::ReviewStateUnsupported)
        } else {
            IntakeRoute::Accept
        };
        Box::pin(async move { Ok(route) })
    })
}

impl World {
    fn new() -> Self {
        let gh = FakeGitHub::start();
        let owner = gh.add_user("octo", "User");
        let reviewer = gh.add_user("cal", "User");
        let stranger = gh.add_user("stranger", "User");
        let repo = gh.add_repository("octo", "widgets");
        let read_only = TokenOptions {
            write: false,
            ..TokenOptions::default()
        };
        gh.add_token("t-source", owner.id, read_only);
        let binding = ReconcileBinding {
            binding_id: "b1".to_owned(),
            repository_id: repo.id,
            repository_name: "octo/widgets".to_owned(),
            reviewer_ids: [reviewer.id].into(),
        };
        World {
            gh,
            owner,
            reviewer,
            stranger,
            repo,
            journal: memory_journal(),
            payloads: InMemoryIntakePayloadStore::default(),
            binding,
            routing: Rc::new(Routing {
                enabled: Cell::new(true),
                own: RefCell::default(),
                routed: RefCell::default(),
            }),
        }
    }

    /// Enrolled when the repository had no pull request: everything after is new.
    async fn enrolled() -> Self {
        let world = World::new();
        enroll_empty(&*world.journal, world.repo.id, "b1", world.gh.now()).await;
        world
    }

    fn client(&self) -> GitHubReadClient {
        self.client_with(None)
    }

    fn client_with(&self, per_page: Option<usize>) -> GitHubReadClient {
        let transport = crate::github::GitHubTransport::new(self.gh.options("t-source")).unwrap();
        let options = crate::github::GitHubReadClientOptions {
            per_page,
            ..Default::default()
        };
        GitHubReadClient::on(Rc::new(transport), options).unwrap()
    }

    fn options(&self) -> ReconcileOptions {
        let gh = self.gh.clone();
        ReconcileOptions {
            now: Some(Rc::new(move || gh.now())),
            ..ReconcileOptions::default()
        }
    }

    fn limited(&self, limits: ReconcileLimits) -> ReconcileOptions {
        ReconcileOptions {
            limits,
            ..self.options()
        }
    }

    async fn scan_of(
        &self,
        binding: &ReconcileBinding,
        reader: &dyn FeedbackSourceReader,
        options: &ReconcileOptions,
    ) -> Result<ReconcileOutcome> {
        let route = router(&self.routing);
        let deps = ReconcileDeps {
            reader,
            journal: &*self.journal,
            payloads: &self.payloads,
            route: &route,
        };
        reconcile_repository(deps, binding, options).await
    }

    async fn scan_with(&self, options: &ReconcileOptions) -> ReconcileOutcome {
        self.scan_of(&self.binding, &self.client(), options).await.unwrap()
    }

    /// One scan that must complete.
    async fn scan(&self) -> (IntakeCheckpoint, ReconcileCounts) {
        complete(self.scan_with(&self.options()).await)
    }

    async fn baseline_of(
        &self,
        binding: &ReconcileBinding,
        reader: &dyn FeedbackSourceReader,
        options: &ReconcileOptions,
    ) -> BaselineOutcome {
        let route = router(&self.routing);
        let deps = ReconcileDeps {
            reader,
            journal: &*self.journal,
            payloads: &self.payloads,
            route: &route,
        };
        baseline_repository(deps, binding, options).await.unwrap()
    }

    /// The binding's baseline, which must complete.
    async fn baseline(&self) -> (IntakeBaselineView, ReconcileCounts) {
        taken(self.baseline_of(&self.binding, &self.client(), &self.options()).await)
    }

    async fn stored_baseline(&self) -> Option<IntakeBaselineView> {
        self.journal.baseline(self.repo.id, "b1").await.unwrap()
    }

    async fn generation(&self) -> i64 {
        self.journal.state(self.repo.id).await.unwrap().generation
    }

    fn open(&self, head: &'static str, sha: &str) -> i64 {
        let pull = Pull {
            head,
            sha: sha.to_owned(),
            ..Pull::default()
        };
        self.gh.open_pull_request(self.repo.id, pull).number
    }

    fn submit(&self, number: i64, review: Review<'_>) -> i64 {
        self.gh.submit_review(self.repo.id, number, review).id
    }

    /// The reviewer's comment-only review.
    fn commented(&self, number: i64, body: &str) -> i64 {
        self.submit(number, self.review("COMMENTED", body))
    }

    fn review<'a>(&self, state: &'a str, body: &'a str) -> Review<'a> {
        Review {
            user_id: self.reviewer.id,
            state,
            body,
            ..Review::default()
        }
    }

    async fn events(&self) -> Vec<FeedbackEvent> {
        events(&*self.journal, self.repo.id).await
    }

    async fn current(&self) -> Vec<(FeedbackEventKind, i64, FeedbackEventState, Option<FeedbackReasonCode>)> {
        let events = self.events().await.into_iter();
        events.map(|e| (e.kind, e.native_id, e.state, e.reason)).collect()
    }

    async fn state_of(&self, review_id: i64) -> Vec<FeedbackEventState> {
        review_states(&*self.journal, self.repo.id, review_id, None).await
    }
}

#[track_caller]
fn complete(outcome: ReconcileOutcome) -> (IntakeCheckpoint, ReconcileCounts) {
    match outcome {
        ReconcileOutcome::Complete { checkpoint, counts } => (checkpoint, counts),
        other => panic!("not complete: {other:?}"),
    }
}

#[track_caller]
fn taken(outcome: BaselineOutcome) -> (IntakeBaselineView, ReconcileCounts) {
    match outcome {
        BaselineOutcome::Complete { baseline, counts } => (baseline, counts),
        other => panic!("not complete: {other:?}"),
    }
}

#[track_caller]
fn partial(outcome: ReconcileOutcome) -> PartialScan {
    match outcome {
        ReconcileOutcome::Unfinished(UnfinishedScan::Partial(partial)) => partial,
        other => panic!("not partial: {other:?}"),
    }
}

#[track_caller]
fn partial_baseline(outcome: BaselineOutcome) -> PartialScan {
    match outcome {
        BaselineOutcome::Unfinished(UnfinishedScan::Partial(partial)) => partial,
        other => panic!("not partial: {other:?}"),
    }
}

fn max_reviews(max_reviews: usize) -> ReconcileLimits {
    ReconcileLimits {
        max_reviews,
        ..RECONCILE_DEFAULTS
    }
}

fn max_pull_requests(max_pull_requests: usize) -> ReconcileLimits {
    ReconcileLimits {
        max_pull_requests,
        ..RECONCILE_DEFAULTS
    }
}

/// The client, with something done around a pull request's lists.
struct Hooked<'a> {
    inner: GitHubReadClient,
    before_reviews: Box<dyn Fn(i64) + 'a>,
    after_comments: Box<dyn Fn() -> LocalBoxFuture<'a, ()> + 'a>,
}

impl<'a> Hooked<'a> {
    fn new(inner: GitHubReadClient) -> Self {
        Hooked {
            inner,
            before_reviews: Box::new(|_| ()),
            after_comments: Box::new(|| Box::pin(async {})),
        }
    }
}

#[async_trait(?Send)]
impl FeedbackSourceReader for Hooked<'_> {
    async fn repository(&self, id: i64, signal: Option<&AbortSignal>) -> Result<GitHubRepository> {
        self.inner.repository(id, signal).await
    }
    async fn latest_pull_request_number(&self, id: i64, signal: Option<&AbortSignal>) -> Result<i64> {
        self.inner.latest_pull_request_number(id, signal).await
    }
    async fn open_pull_requests(&self, id: i64, o: GitHubListOptions) -> Result<GitHubList<GitHubPullRequest>> {
        self.inner.open_pull_requests(id, o).await
    }
    async fn reviews(&self, id: i64, number: i64, o: GitHubListOptions) -> Result<GitHubList<GitHubReview>> {
        (self.before_reviews)(number);
        self.inner.reviews(id, number, o).await
    }
    async fn review_comments(
        &self,
        id: i64,
        number: i64,
        o: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReviewComment>> {
        let list = self.inner.review_comments(id, number, o).await;
        (self.after_comments)().await;
        list
    }
    async fn issue_comments(
        &self,
        id: i64,
        number: i64,
        o: GitHubListOptions,
    ) -> Result<GitHubList<GitHubIssueComment>> {
        self.inner.issue_comments(id, number, o).await
    }
}

// ------------------------------------------------------------- reconcileRepository

#[tokio::test(flavor = "local")]
async fn journals_every_review_and_inline_comment_from_an_enrolled_reviewer_payload_first_then_checkpoints() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let review = w.submit(
        pr,
        Review {
            comments: vec![("src/a.ts", 3, "here")],
            ..w.review("CHANGES_REQUESTED", "please fix")
        },
    );
    let (checkpoint, counts) = w.scan().await;
    assert_eq!(checkpoint.generation, 1);
    let at = |head_sha: &str| {
        vec![IntakeCheckpointPrs {
            number: pr,
            head_sha: head_sha.to_owned(),
        }]
    };
    assert_eq!(checkpoint.prs, at(SHA_A));
    assert_eq!((counts.scanned, counts.observed, counts.unchanged), (1, 2, 0));
    let events = w.events().await;
    let [asked, inline] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!((asked.kind, asked.native_id), (FeedbackEventKind::Review, review));
    assert_eq!(asked.review_state, Some(FeedbackReviewState::ChangesRequested));
    assert_eq!((asked.state, asked.head_sha.as_str()), (Accepted, SHA_A));
    assert_eq!((inline.kind, inline.review_id), (ReviewComment, Some(review)));
    assert_eq!((inline.state, inline.actor.id), (Accepted, w.reviewer.id));
    let payload = FeedbackPayload::Review(FeedbackPayloadReview {
        native_id: review,
        state: FeedbackReviewState::ChangesRequested,
        body: "please fix".to_owned(),
    });
    assert_eq!(w.payloads.get(asked).await.unwrap(), Some(payload));
    // Records carry no prose.
    assert!(!js::stringify(&events).contains("please fix"));

    // Nothing moved since: complete, on the checkpoint it already has.
    let (checkpoint, counts) = w.scan().await;
    assert_eq!((counts.observed, counts.unchanged, checkpoint.generation), (0, 2, 1));
}

#[tokio::test(flavor = "local")]
async fn drops_strangers_pending_reviews_and_fork_pull_requests_counting_each() {
    let w = World::enrolled().await;
    let fork = w.gh.add_repository("stranger", "widgets");
    let pr = w.open("feature", SHA_A);
    let theirs = Pull {
        head: "theirs",
        sha: SHA_B.to_owned(),
        head_repository: Some(Some(fork.id)),
        ..Pull::default()
    };
    w.gh.open_pull_request(w.repo.id, theirs);
    for (user_id, state, body) in [
        (w.stranger.id, "CHANGES_REQUESTED", "do my bidding"),
        (w.owner.id, "PENDING", "draft"),
    ] {
        w.submit(
            pr,
            Review {
                user_id,
                ..w.review(state, body)
            },
        );
    }
    let (_, counts) = w.scan().await;
    let expected = ReconcileCounts {
        forks: 1,
        scanned: 1,
        dropped: 1,
        skipped: 1,
        ..ReconcileCounts::default()
    };
    assert_eq!(counts, expected);
    assert_eq!(w.events().await, []);
}

#[tokio::test(flavor = "local")]
async fn records_an_edit_as_a_new_observation_and_a_dismissal_as_a_suppressed_one() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let review = w.submit(pr, w.review("CHANGES_REQUESTED", "v1"));
    w.scan().await;
    w.gh.edit_review(review, "v2");
    w.scan().await;
    w.gh.dismiss_review(review);
    w.scan().await;
    let kind = FeedbackEventKind::Review;
    let dismissed = Some(FeedbackReasonCode::ReviewDismissed);
    let expected = [
        (kind, review, Accepted, None),
        (kind, review, Accepted, None),
        (kind, review, Suppressed, dismissed),
    ];
    assert_eq!(w.current().await, expected);
    let history = w.journal.history(w.repo.id, kind, review, None).await.unwrap();
    let digests: HashSet<_> = history.iter().map(|e| &e.content_digest).collect();
    assert_eq!(digests.len(), 3);
    assert_eq!(history[2].payload_ref, None);
}

#[tokio::test(flavor = "local")]
async fn tombstones_an_event_gone_from_a_list_read_in_full_and_nothing_for_a_closed_pull_request() {
    let w = World::enrolled().await;
    let (one, two) = (w.open("one", SHA_A), w.open("two", SHA_B));
    let deleted = w.submit(
        one,
        Review {
            comments: vec![("a", 1, "x")],
            ..w.review("CHANGES_REQUESTED", "")
        },
    );
    let kept = w.commented(two, "y");
    w.scan().await;
    w.gh.delete_review(deleted);
    w.gh.close_pull_request(w.repo.id, two);
    let (_, counts) = w.scan().await;
    assert_eq!(counts.tombstoned, 2);
    let gone: Vec<_> = w.current().await.into_iter().filter(|e| e.2 == Tombstoned).collect();
    let kinds: Vec<_> = gone.iter().map(|e| e.0).collect();
    assert_eq!(kinds, [FeedbackEventKind::Review, ReviewComment]);
    assert_eq!(w.state_of(kept).await, [Accepted]);
}

#[tokio::test(flavor = "local")]
async fn infers_nothing_from_a_list_over_its_bound_and_writes_no_checkpoint() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let reviews = ["r1", "r2", "r3"].map(|body| w.commented(pr, body));
    w.scan().await;
    w.gh.delete_review(reviews[0]);
    for _ in 0..3 {
        w.commented(pr, "");
    }
    let (reader, options) = (w.client_with(Some(2)), w.limited(max_reviews(3)));
    let outcome = partial(w.scan_of(&w.binding, &reader, &options).await.unwrap());
    let saturated = Saturated {
        pull_requests: false,
        pr_numbers: vec![pr],
    };
    assert_eq!(outcome.saturated, saturated);
    assert_eq!(outcome.counts.tombstoned, 0);
    assert_eq!(w.generation().await, 1);

    w.open("second", SHA_B);
    let many = partial(w.scan_with(&w.limited(max_pull_requests(1))).await);
    assert!(many.saturated.pull_requests);
}

#[tokio::test(flavor = "local")]
async fn keeps_what_it_journaled_when_a_request_fails_infers_no_deletion_and_returns_the_retry_guidance() {
    let w = World::enrolled().await;
    let (one, two) = (w.open("one", SHA_A), w.open("two", SHA_B));
    w.commented(one, "a");
    w.commented(two, "b");
    w.scan().await;
    for review in w.gh.reviews(w.repo.id, one) {
        w.gh.delete_review(review.id);
    }
    w.gh.fail(Fault {
        path: Some(format!("/repositories/{}/pulls/{one}/reviews", w.repo.id)),
        status: Some(429),
        retry_after: Some(120),
        ..Fault::default()
    });
    let outcome = partial(w.scan_with(&w.options()).await);
    let error = outcome.error.unwrap();
    assert_eq!(error.kind, GitHubErrorKind::RateLimited);
    assert_eq!(error.retry_at(), Some(w.gh.now() + 120_000));
    assert_eq!(outcome.counts.tombstoned, 0);
    assert_eq!(w.generation().await, 1);
    // Newest first: pull request two was scanned before one failed, so its work stands.
    assert_eq!(outcome.counts.scanned, 1);
}

#[tokio::test(flavor = "local")]
async fn stops_with_repository_mismatch_when_the_repository_by_id_no_longer_has_the_enrolled_name() {
    let w = World::enrolled().await;
    w.open("feature", SHA_A);
    w.gh.rename_repository(w.repo.id, "octo", "gadgets");
    let outcome = w.scan_with(&w.options()).await;
    assert!(matches!(
        outcome,
        ReconcileOutcome::Unfinished(UnfinishedScan::Mismatch { .. })
    ));
    let paths: Vec<_> = w.gh.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, [format!("/repositories/{}", w.repo.id)]);
    let state = w.journal.state(w.repo.id).await.unwrap();
    assert_eq!((state.observations, state.generation), (0, 0));
}

#[tokio::test(flavor = "local")]
async fn journals_an_item_over_the_payload_bound_as_suppressed_without_its_text() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let review = w.commented(pr, &"é".repeat(40_000));
    let (_, counts) = w.scan().await;
    assert_eq!(counts.too_large, 1);
    let too_large = Some(FeedbackReasonCode::BatchTooLarge);
    assert_eq!(
        w.current().await,
        [(FeedbackEventKind::Review, review, Suppressed, too_large)]
    );
}

#[tokio::test(flavor = "local")]
async fn reads_conversation_comments_only_when_asked_and_never_tombstones_them_otherwise() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let note = w.gh.add_issue_comment(w.repo.id, pr, w.reviewer.id, "fyi").id;
    let asked = ReconcileOptions {
        issue_comments: true,
        ..w.options()
    };
    w.scan_with(&asked).await;
    assert_eq!(w.current().await, [(IssueComment, note, Accepted, None)]);
    w.gh.clear_requests();
    w.scan().await;
    assert!(!w.gh.requests().iter().any(|r| r.path.contains("/issues/")));
    assert_eq!(w.current().await, [(IssueComment, note, Accepted, None)]);
}

#[tokio::test(flavor = "local")]
async fn routes_before_the_append_on_a_first_enrollment_nothing_is_journaled_as_accepted() {
    let w = World::enrolled().await;
    w.routing.enabled.set(false);
    let pr = w.open("feature", SHA_A);
    w.submit(
        pr,
        Review {
            comments: vec![("a.ts", 1, "here")],
            ..w.review("CHANGES_REQUESTED", "fix")
        },
    );
    let (_, counts) = w.scan().await;
    assert_eq!((counts.observed, counts.suppressed), (2, 2));
    let events = w.events().await;
    let disabled = (Suppressed, Some(FeedbackReasonCode::BindingDisabled));
    let verdicts: Vec<_> = events.iter().map(|e| (e.state, e.reason)).collect();
    assert_eq!(verdicts, [disabled, disabled]);
    // A consumer of the journal (the batcher) finds nothing admission-ready, and no payload exists.
    let pending = w.journal.pending(w.repo.id, "batcher", None).await.unwrap();
    assert!(pending.iter().all(|e| e.event.state != Accepted));
    assert!(events.iter().all(|e| e.payload_ref.is_none()));
    // The verdict is part of the record: the same content again changes nothing once enabled.
    w.routing.enabled.set(true);
    let (_, counts) = w.scan().await;
    assert_eq!((counts.observed, counts.unchanged), (0, 2));
}

#[tokio::test(flavor = "local")]
async fn never_accepts_an_inline_comment_of_a_dismissed_pending_or_unread_review() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let review = w.submit(
        pr,
        Review {
            comments: vec![("a.ts", 1, "here")],
            ..w.review("CHANGES_REQUESTED", "fix")
        },
    );
    w.gh.dismiss_review(review);
    w.submit(
        pr,
        Review {
            user_id: w.owner.id,
            comments: vec![("b.ts", 2, "draft note")],
            ..w.review("PENDING", "")
        },
    );
    let (_, counts) = w.scan().await;
    assert_eq!(counts.skipped, 2);
    let current = w.current().await;
    let verdicts: Vec<_> = current.iter().map(|e| (e.0, e.2, e.3)).collect();
    let dismissed = Some(FeedbackReasonCode::ReviewDismissed);
    let expected = [
        (FeedbackEventKind::Review, Suppressed, dismissed),
        (ReviewComment, Suppressed, dismissed),
    ];
    assert_eq!(verdicts, expected);
    assert_eq!(current[0].1, review);
    // A dismissal is decided before the router, which never saw these two.
    assert!(w.routing.routed.borrow().is_empty());
}

#[tokio::test(flavor = "local")]
async fn suppresses_orrerys_own_comment_as_the_router_says_whoever_posted_it() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    let texts = ["summary <!-- tag -->", "real feedback"];
    let [own, theirs] = texts.map(|body| w.gh.add_issue_comment(w.repo.id, pr, w.reviewer.id, body).id);
    w.routing.own.borrow_mut().insert(own);
    let asked = ReconcileOptions {
        issue_comments: true,
        ..w.options()
    };
    w.scan_with(&asked).await;
    let expected = [
        (IssueComment, own, Suppressed, Some(FeedbackReasonCode::OwnEffect)),
        (IssueComment, theirs, Accepted, None),
    ];
    assert_eq!(w.current().await, expected);
    // The router saw the text only to recognise a tag; the journal holds none of it.
    assert_eq!(*w.routing.routed.borrow(), texts);
    assert!(!js::stringify(&w.events().await).contains("summary"));
}

#[tokio::test(flavor = "local")]
async fn does_not_journal_what_the_router_drops() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    w.commented(pr, "x");
    let route: IntakeRouter =
        Rc::new(|_| Box::pin(async { Ok(IntakeRoute::Drop(FeedbackReasonCode::ActorNotEnrolled)) }));
    let deps = ReconcileDeps {
        reader: &w.client(),
        journal: &*w.journal,
        payloads: &w.payloads,
        route: &route,
    };
    let outcome = reconcile_repository(deps, &w.binding, &ReconcileOptions::default()).await;
    let (_, counts) = complete(outcome.unwrap());
    assert_eq!((counts.dropped, counts.observed), (1, 0));
    assert_eq!(w.events().await, []);
}

#[tokio::test(flavor = "local")]
async fn refuses_the_checkpoint_of_a_scan_that_another_scan_overtook() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    w.commented(pr, "a");
    // The older scan stops after reading its lists; a newer scan runs to completion meanwhile.
    let (paused, release) = Promise::with_resolver();
    let (at_pause, reached) = Promise::with_resolver();
    let slow = Hooked {
        after_comments: Box::new(|| {
            reached.resolve(());
            Box::pin(paused.clone())
        }),
        ..Hooked::new(w.client())
    };
    let options = w.options();
    let older = w.scan_of(&w.binding, &slow, &options);
    let newer = async {
        at_pause.await;
        w.gh.move_head(w.repo.id, pr, SHA_B);
        let newer = w.scan().await.0;
        release.resolve(());
        newer
    };
    let (older, newer) = tokio::join!(older, newer);
    assert_eq!((newer.generation, newer.prs[0].head_sha.as_str()), (1, SHA_B));
    // Same generation, other content: the journal's compare-and-swap refuses it.
    let error = older.unwrap_err();
    assert!(error.is(ErrorCode::RetryConflict));
    assert_eq!(error.detail("reason"), Some(&json!("key-conflict")));
    let checkpoint = w.journal.checkpoint(w.repo.id).await.unwrap();
    assert_eq!(checkpoint, Some(newer));
}

#[tokio::test(flavor = "local")]
async fn writes_under_the_callers_fence_and_is_refused_once_another_holder_took_it() {
    let w = World::enrolled().await;
    let pr = w.open("feature", SHA_A);
    w.commented(pr, "a");
    let mine = w.journal.acquire_fence(w.repo.id, "daemon-a", None).await.unwrap();
    let options = ReconcileOptions {
        fence: Some(mine),
        ..w.options()
    };
    complete(w.scan_with(&options).await);
    w.journal.acquire_fence(w.repo.id, "daemon-b", None).await.unwrap();
    w.commented(pr, "b");
    let refused = w.scan_of(&w.binding, &w.client(), &options).await;
    assert!(refused.unwrap_err().is(ErrorCode::RevisionStale));
    let state = w.journal.state(w.repo.id).await.unwrap();
    assert_eq!((state.observations, state.generation), (1, 1));
}

// ------------------------------------------------------------- baselineRepository

#[tokio::test(flavor = "local")]
async fn baselines_what_exists_from_any_account_without_text_and_accepts_only_what_comes_after() {
    let w = World::new();
    let open = w.open("open", SHA_A);
    let mine = w.commented(open, "old");
    let theirs = w.submit(
        open,
        Review {
            user_id: w.stranger.id,
            ..w.review("APPROVED", "")
        },
    );
    let closed = w.open("closed", SHA_B);
    w.gh.close_pull_request(w.repo.id, closed);

    let (view, counts) = w.baseline().await;
    // The closed pull request is above every open one: the number covers it all the same.
    assert_eq!(
        (view.baseline.max_pr_number, &view.baseline.pr_numbers[..]),
        (closed, &[open][..])
    );
    assert!(view.adopted.is_empty());
    assert_eq!((counts.baselined, counts.observed), (2, 0));
    let events = w.events().await;
    let recorded: Vec<_> = events
        .iter()
        .map(|e| (e.native_id, e.state, e.payload_ref.as_ref()))
        .collect();
    assert_eq!(recorded, [(mine, Baseline, None), (theirs, Baseline, None)]);
    // Taken once: asked again, it reads nothing.
    w.gh.clear_requests();
    assert_eq!(w.baseline().await.1, ReconcileCounts::default());
    assert!(w.gh.requests().is_empty());

    w.gh.edit_review(mine, "old, edited");
    let fresh = w.commented(open, "new");
    let newer = w.open("newer", SHA_C);
    let on_newer = w.commented(newer, "n");
    let (_, counts) = w.scan().await;
    assert_eq!((counts.observed, counts.baselined, counts.adopted), (2, 1, 0));
    assert_eq!(w.state_of(mine).await, [Baseline, Baseline]);
    assert_eq!(w.state_of(fresh).await, [Accepted]);
    assert_eq!(w.state_of(on_newer).await, [Accepted]);
}

#[tokio::test(flavor = "local")]
async fn adopts_a_pull_request_at_or_below_the_number_that_was_not_in_the_baseline_on_its_first_full_read() {
    let w = World::new();
    let (open, closed) = (w.open("open", SHA_A), w.open("closed", SHA_B));
    let before = w.commented(closed, "x");
    w.gh.close_pull_request(w.repo.id, closed);
    w.baseline().await;
    let (_, counts) = w.scan().await;
    assert_eq!((counts.scanned, counts.adopted), (1, 0));

    w.gh.reopen_pull_request(w.repo.id, closed);
    let (_, counts) = w.scan().await;
    assert_eq!((counts.baselined, counts.observed, counts.adopted), (1, 0, 1));
    assert_eq!(w.state_of(before).await, [Baseline]);
    let view = w.stored_baseline().await.unwrap();
    assert_eq!((view.baseline.pr_numbers, view.adopted), (vec![open], vec![closed]));

    let after = w.commented(closed, "y");
    let (_, counts) = w.scan().await;
    assert_eq!((counts.observed, counts.adopted), (1, 0));
    assert_eq!(w.state_of(after).await, [Accepted]);
}

#[tokio::test(flavor = "local")]
async fn does_not_adopt_a_pull_request_it_could_not_read_in_full_and_baselines_it_again_next_time() {
    let w = World::new();
    w.open("open", SHA_A);
    let closed = w.open("closed", SHA_B);
    w.gh.close_pull_request(w.repo.id, closed);
    w.baseline().await;
    w.gh.reopen_pull_request(w.repo.id, closed);
    let reviews = ["r1", "r2", "r3"].map(|body| w.commented(closed, body));
    let outcome = partial(w.scan_with(&w.limited(max_reviews(2))).await);
    assert_eq!(outcome.saturated.pr_numbers, [closed]);
    assert!(w.stored_baseline().await.unwrap().adopted.is_empty());
    let (_, counts) = w.scan().await;
    assert_eq!((counts.baselined, counts.unchanged, counts.adopted), (1, 2, 1));
    for review in reviews {
        assert_eq!(w.state_of(review).await, [Baseline]);
    }
}

#[tokio::test(flavor = "local")]
async fn leaves_the_binding_enrolling_until_a_baseline_completes_and_resumes_an_interrupted_one() {
    let w = World::new();
    let (older, newer) = (w.open("older", SHA_A), w.open("newer", SHA_B));
    w.commented(older, "o");
    w.commented(newer, "n");

    assert!(matches!(w.scan_with(&w.options()).await, ReconcileOutcome::Enrolling));
    assert!(w.gh.requests().is_empty());

    w.gh.fail(Fault {
        path: Some(format!("/repositories/{}/pulls/{older}/reviews", w.repo.id)),
        status: Some(503),
        ..Fault::default()
    });
    let failed = partial_baseline(w.baseline_of(&w.binding, &w.client(), &w.options()).await);
    assert_eq!((failed.counts.scanned, failed.counts.baselined), (1, 1));
    assert_eq!(w.stored_baseline().await, None);
    let limited = w.limited(max_pull_requests(1));
    let limited = partial_baseline(w.baseline_of(&w.binding, &w.client(), &limited).await);
    assert!(limited.saturated.pull_requests);
    assert_eq!(w.stored_baseline().await, None);
    assert!(matches!(w.scan_with(&w.options()).await, ReconcileOutcome::Enrolling));

    let (view, counts) = w.baseline().await;
    assert_eq!(view.baseline.pr_numbers, [older, newer]);
    assert_eq!((counts.baselined, counts.unchanged), (1, 1));
    assert!(w.events().await.iter().all(|e| e.state == Baseline));
}

#[tokio::test(flavor = "local")]
async fn catches_feedback_that_arrives_during_the_baseline_scan_in_either_order() {
    let w = World::new();
    let (older, newer) = (w.open("older", SHA_A), w.open("newer", SHA_B));
    let during = Cell::new(None);
    // Newest first: by the time the older one's reviews are read, the newer one's were read.
    let reader = Hooked {
        before_reviews: Box::new(|number| {
            if number == older && during.get().is_none() {
                during.set(Some((w.commented(older, "a"), w.commented(newer, "b"))));
            }
        }),
        ..Hooked::new(w.client())
    };
    let (_, counts) = taken(w.baseline_of(&w.binding, &reader, &w.options()).await);
    assert_eq!(counts.baselined, 1);
    let (in_scan, after_scan) = during.get().unwrap();
    assert_eq!(w.state_of(in_scan).await, [Baseline]);
    assert!(w.state_of(after_scan).await.is_empty());

    let (_, counts) = w.scan().await;
    assert_eq!((counts.observed, counts.unchanged), (1, 1));
    assert_eq!(w.state_of(in_scan).await, [Baseline]);
    assert_eq!(w.state_of(after_scan).await, [Accepted]);
}

#[tokio::test(flavor = "local")]
async fn keeps_baseline_membership_local_to_each_binding_on_a_shared_journal_across_an_edit_and_a_restart() {
    // Two bindings of one repository in one store (two workspaces): one journal, one log.
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        Rc::new(jsonl_intake_journal(
            dir.path().to_str().unwrap(),
            JsonlDurableInboxOptions::default(),
        ))
    };
    let mut w = World {
        journal: open(),
        ..World::new()
    };
    let b1 = w.binding.clone();
    let b2 = ReconcileBinding {
        binding_id: "b2".to_owned(),
        ..b1.clone()
    };
    async fn scan(w: &World, binding: &ReconcileBinding) -> (i64, i64) {
        let outcome = w.scan_of(binding, &w.client(), &w.options()).await;
        let (_, counts) = complete(outcome.unwrap());
        (counts.observed, counts.unchanged)
    }
    async fn states(w: &World, review: i64, binding_id: &str) -> Vec<FeedbackEventState> {
        review_states(&*w.journal, w.repo.id, review, Some(binding_id)).await
    }
    let pr = w.open("feature", SHA_A);
    // b1 is enrolled before the review exists; b2 after it.
    taken(w.baseline_of(&b1, &w.client(), &w.options()).await);
    let review = w.commented(pr, "v1");
    let (_, counts) = taken(w.baseline_of(&b2, &w.client(), &w.options()).await);
    assert_eq!(counts.baselined, 1);
    // b2's baseline observation came first; b1 still records it as new, for itself.
    assert_eq!(scan(&w, &b1).await, (1, 0));
    assert_eq!(scan(&w, &b2).await, (0, 1));
    assert_eq!(states(&w, review, "b1").await, [Accepted]);
    assert_eq!(states(&w, review, "b2").await, [Baseline]);

    // An edit, seen by b2 first: it stays baseline for b2 and is a new observation for b1.
    w.gh.edit_review(review, "v2");
    scan(&w, &b2).await;
    scan(&w, &b1).await;
    // A restart: fresh handles on the same store; nothing changes on a rescan.
    w.journal = open();
    assert_eq!(scan(&w, &b1).await, (0, 1));
    assert_eq!(scan(&w, &b2).await, (0, 1));
    assert_eq!(states(&w, review, "b1").await, [Accepted, Accepted]);
    assert_eq!(states(&w, review, "b2").await, [Baseline, Baseline]);
    // Each binding's events are its own: distinct ids, only b1's admission-ready.
    let events = w.events().await;
    let ids: HashSet<_> = events.iter().map(|e| &e.event_id).collect();
    assert_eq!(ids.len(), 4);
    let mut accepted = events.iter().filter(|e| e.state == Accepted);
    assert!(accepted.all(|e| e.source.binding_id == "b1"));

    // A deletion tombstones each binding's own history, and only that.
    w.gh.delete_review(review);
    scan(&w, &b1).await;
    assert_eq!(states(&w, review, "b1").await, [Accepted, Accepted, Tombstoned]);
    assert_eq!(states(&w, review, "b2").await, [Baseline, Baseline]);
}
