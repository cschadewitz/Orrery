//! packages/integrations/test/github-poller.test.ts, against the fake GitHub: baseline then enable,
//! one poller per store through the lease and the journal fence, round-robin within a cycle budget,
//! backoff on the provider's guidance, a token refused before any request, saturation, and fail
//! closed on a renamed repository or a lost baseline.

use orrery_base::{Clock, Resolver, iso_from_ms};
use orrery_model::FeedbackEventState::{self, Accepted, Baseline};
use orrery_store::{InMemoryIntakePayloadStore, InMemoryLeaseStore, InboxIntakeJournal};
use pretty_assertions::assert_eq;

use super::*;
use crate::github::{
    GitHubIssueComment, GitHubList, GitHubListOptions, GitHubPullRequest, GitHubReadClient, GitHubReadClientOptions,
    GitHubRepository, GitHubReview, GitHubReviewComment, GitHubTransport, IntakeRoute, RECONCILE_DEFAULTS,
};
use crate::testing::fake_github::{
    ClientOptions as _, FakeGitHub, FakeRepository, FakeUser, Fault, Pull, Review, TokenOptions, fixed_token,
};
use crate::testing::intake::{SHA_A, enroll_empty, memory_journal, states};

const MINUTE: i64 = 60_000;

/// The fake GitHub's clock, for the lease store.
struct GitHubClock(Rc<FakeGitHub>);

impl Clock for GitHubClock {
    fn now(&self) -> i64 {
        self.0.now()
    }
}

#[derive(Default)]
struct Sources {
    bindings: RefCell<Vec<IntakeSource>>,
    suspended: RefCell<Vec<(String, FeedbackReasonCode)>>,
}

impl Sources {
    fn get(&self, binding_id: &str) -> IntakeSource {
        let bindings = self.bindings.borrow();
        let found = bindings.iter().find(|b| b.binding_id == binding_id);
        found.expect("no such binding").clone()
    }

    /// `(state, revision)`.
    fn at(&self, binding_id: &str) -> (FeedbackBindingState, i64) {
        let binding = self.get(binding_id);
        (binding.state, binding.revision)
    }

    fn change(&self, source: &IntakeSource, state: FeedbackBindingState) {
        let mut bindings = self.bindings.borrow_mut();
        let found = bindings.iter_mut().find(|b| b.binding_id == source.binding_id);
        let binding = found.expect("no such binding");
        binding.state = state;
        binding.revision += 1;
    }
}

#[async_trait(?Send)]
impl IntakeSources for Sources {
    async fn list(&self) -> Result<Vec<IntakeSource>> {
        Ok(self.bindings.borrow().clone())
    }

    async fn enable(&self, source: &IntakeSource, _: &IntakeBaselineView) -> Result<()> {
        if self.at(&source.binding_id) != (FeedbackBindingState::Enrolling, source.revision) {
            return Err(OrreryError::plain("stale"));
        }
        self.change(source, FeedbackBindingState::Enabled);
        Ok(())
    }

    async fn suspend(&self, source: &IntakeSource, reason: FeedbackReasonCode) -> Result<()> {
        self.change(source, FeedbackBindingState::Suspended);
        self.suspended.borrow_mut().push((source.binding_id.clone(), reason));
        Ok(())
    }
}

struct World {
    gh: Rc<FakeGitHub>,
    reviewer: FakeUser,
    repos: [FakeRepository; 3],
    journal: Rc<InboxIntakeJournal>,
    leases: Rc<InMemoryLeaseStore>,
    sources: Rc<Sources>,
}

impl World {
    fn new() -> Self {
        let gh = FakeGitHub::start();
        let owner = gh.add_user("octo", "User");
        let reviewer = gh.add_user("cal", "User");
        let repos = ["one", "two", "three"].map(|name| gh.add_repository("octo", name));
        let read_only = TokenOptions {
            write: false,
            ..TokenOptions::default()
        };
        gh.add_token("t-source", owner.id, read_only);
        World {
            leases: Rc::new(InMemoryLeaseStore::new(Rc::new(GitHubClock(gh.clone())))),
            gh,
            reviewer,
            repos,
            journal: memory_journal(),
            sources: Rc::default(),
        }
    }

    fn add(&self, binding_id: &str, repo: &FakeRepository, state: FeedbackBindingState) {
        self.sources.bindings.borrow_mut().push(IntakeSource {
            binding_id: binding_id.to_owned(),
            revision: 1,
            repository_id: repo.id,
            repository_name: format!("{}/{}", repo.owner, repo.name),
            state,
            reviewer_ids: vec![self.reviewer.id],
        });
    }

    fn enrolling(&self, binding_id: &str, repo: &FakeRepository) {
        self.add(binding_id, repo, FeedbackBindingState::Enrolling);
    }

    fn options(&self, holder: &str) -> FeedbackIntakePollerOptions {
        let gh = self.gh.clone();
        FeedbackIntakePollerOptions {
            sources: self.sources.clone(),
            journal: self.journal.clone(),
            payloads: Rc::new(InMemoryIntakePayloadStore::default()),
            token: Rc::new(|_| Box::pin(async { Ok(fixed_token("t-source")) })),
            reader: reader(&self.gh),
            route: Rc::new(|_| Rc::new(|_| Box::pin(async { Ok(IntakeRoute::Accept) }))),
            leases: self.leases.clone(),
            holder: holder.to_owned(),
            logger: None,
            timings: INTAKE_POLL_DEFAULTS,
            limits: RECONCILE_DEFAULTS,
            issue_comments: false,
            now: Rc::new(move || gh.now()),
            random: Rc::new(|| 0.5),
        }
    }

    fn poller(&self, holder: &str) -> FeedbackIntakePoller {
        FeedbackIntakePoller::new(self.options(holder))
    }

    fn open(&self, repo: &FakeRepository) -> i64 {
        self.open_at(repo, "feature")
    }

    fn open_at(&self, repo: &FakeRepository, head: &'static str) -> i64 {
        let pull = Pull {
            head,
            sha: SHA_A.to_owned(),
            ..Pull::default()
        };
        self.gh.open_pull_request(repo.id, pull).number
    }

    fn review(&self, repo: &FakeRepository, number: i64, body: &str) {
        let review = Review {
            user_id: self.reviewer.id,
            state: "COMMENTED",
            body,
            ..Review::default()
        };
        self.gh.submit_review(repo.id, number, review);
    }

    async fn states(&self, repo: &FakeRepository) -> Vec<FeedbackEventState> {
        states(&*self.journal, repo.id).await
    }

    async fn state(&self, repo: &FakeRepository) -> IntakeState {
        self.journal.state(repo.id).await.unwrap()
    }

    async fn lease_holder(&self) -> Option<String> {
        let lease = self.leases.get(FEEDBACK_INTAKE_LEASE).await.unwrap();
        lease.map(|lease| lease.holder)
    }

    /// An operator breaks the lease, or it lapsed.
    async fn break_lease(&self) {
        self.leases.force_release(FEEDBACK_INTAKE_LEASE).await.unwrap();
    }
}

fn client(gh: &Rc<FakeGitHub>, token: GitHubToken, etags: Rc<dyn GitHubEtagCache>) -> Result<GitHubReadClient> {
    let options = crate::github::GitHubTransportOptions {
        token,
        ..gh.options("")
    };
    let options_of = GitHubReadClientOptions {
        etags: Some(etags),
        ..GitHubReadClientOptions::default()
    };
    GitHubReadClient::on(Rc::new(GitHubTransport::new(options)?), options_of)
}

fn reader(gh: &Rc<FakeGitHub>) -> SourceReader {
    let gh = gh.clone();
    Rc::new(move |_, token, etags| Ok(Rc::new(client(&gh, token, etags)?)))
}

async fn take_lease(leases: &dyn LeaseStore, holder: &str) {
    let request = LeaseRequest {
        resource: FEEDBACK_INTAKE_LEASE.to_owned(),
        holder: holder.to_owned(),
        ttl_ms: Some(180_000),
        note: None,
    };
    leases.acquire(request).await.unwrap();
}

fn ran(scanned: &[&str]) -> IntakeTick {
    IntakeTick::Ran {
        scanned: scanned.iter().map(|&id| id.to_owned()).collect(),
    }
}

async fn tick(poller: &FeedbackIntakePoller) -> IntakeTick {
    poller.tick().await.unwrap()
}

fn health_of(poller: &FeedbackIntakePoller, binding_id: &str) -> IntakeHealth {
    let mut health = poller.health().into_iter();
    health.find(|h| h.binding_id == binding_id).expect("no health")
}

#[track_caller]
fn assert_refused(moved: Result<()>, reason: Option<&str>) {
    let error = moved.unwrap_err();
    assert!(error.is(ErrorCode::RevisionStale), "{error:?}");
    if let Some(reason) = reason {
        assert_eq!(error.detail("reason"), Some(&json!(reason)));
    }
}

/// Poll until `ready`, on the real clock.
async fn until(mut ready: impl AsyncFnMut() -> bool) {
    let waiting = async {
        while !ready().await {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("it never happened");
}

#[tokio::test(flavor = "local")]
async fn takes_the_baseline_of_an_enrolling_binding_enables_it_then_journals_what_comes_after() {
    let w = World::new();
    let repo = &w.repos[0];
    let pr = w.open(repo);
    w.review(repo, pr, "before");
    w.enrolling("b1", repo);
    let p = w.poller("daemon-a");
    assert_eq!(tick(&p).await, ran(&["b1"]));
    assert_eq!(w.sources.at("b1"), (FeedbackBindingState::Enabled, 2));
    assert_eq!(w.states(repo).await, [Baseline]);
    let health = health_of(&p, "b1");
    assert_eq!((health.state, health.failures), (IntakeHealthState::Ok, 0));
    assert_eq!(health.counts.unwrap().baselined, 1);

    w.review(repo, pr, "after");
    assert_eq!(tick(&p).await, ran(&[])); // not due yet
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&p).await, ran(&["b1"]));
    assert_eq!(w.states(repo).await, [Baseline, Accepted]);
    let health = health_of(&p, "b1");
    assert_eq!(health.state, IntakeHealthState::Ok);
    assert_eq!(health.last_complete_at, Some(iso_from_ms(w.gh.now())));
    assert_eq!(health.next_scan_at, iso_from_ms(w.gh.now() + MINUTE));
}

#[tokio::test(flavor = "local")]
async fn does_not_grow_a_quiet_sources_journal_however_long_it_is_polled() {
    // #2256
    let w = World::new();
    let repo = &w.repos[0];
    let pr = w.open(repo);
    w.review(repo, pr, "before");
    w.enrolling("b1", repo);
    let p = w.poller("daemon-a");
    tick(&p).await;
    w.gh.advance_clock(MINUTE);
    tick(&p).await;
    let before = w.state(repo).await;
    assert_eq!(before.generation, 1);
    for _ in 0..20 {
        w.gh.advance_clock(MINUTE);
        assert_eq!(tick(&p).await, ran(&["b1"]));
    }
    // Every scan was complete and says so in the health; none wrote a checkpoint.
    let health = health_of(&p, "b1");
    assert_eq!(health.state, IntakeHealthState::Ok);
    assert_eq!(health.last_complete_at, Some(iso_from_ms(w.gh.now())));
    // (The test's clock outruns the lease's heartbeat, so a new tenure's fence may be there.)
    let after = w.state(repo).await;
    let quiet = |state: &IntakeState| (state.observations, state.generation);
    assert_eq!(quiet(&after), quiet(&before));
    // A review after them is still journaled.
    w.review(repo, pr, "after");
    w.gh.advance_clock(MINUTE);
    tick(&p).await;
    assert_eq!(w.states(repo).await, [Baseline, Accepted]);
}

#[tokio::test(flavor = "local")]
async fn lets_one_poller_per_store_run_one_that_lost_the_lease_is_refused_at_the_journal_and_stands_by() {
    let w = World::new();
    let repo = &w.repos[0];
    let pr = w.open(repo);
    w.enrolling("b1", repo);
    let (a, b) = (w.poller("daemon-a"), w.poller("daemon-b"));
    assert_eq!(tick(&a).await, ran(&["b1"]));
    assert_eq!(tick(&b).await, IntakeTick::Standby);

    // The lease is taken from a (an operator broke it, or it lapsed) and b takes it and the fence.
    w.break_lease().await;
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&b).await, ran(&["b1"]));
    w.review(repo, pr, "new");
    w.gh.advance_clock(MINUTE);
    // a still believes it holds the lease until its next heartbeat; the journal refuses its write.
    assert_eq!(tick(&a).await, IntakeTick::Standby);
    assert!(w.states(repo).await.is_empty());
    assert_eq!(tick(&b).await, ran(&["b1"]));
    assert_eq!(w.states(repo).await, [Accepted]);
    assert_eq!(w.lease_holder().await.as_deref(), Some("daemon-b"));
}

#[tokio::test(flavor = "local")]
async fn keeps_a_worker_whose_tenure_ended_during_a_delayed_token_lookup_from_fencing_or_committing() {
    let w = World::new();
    let repo = &w.repos[0];
    let pr = w.open(repo);
    w.review(repo, pr, "before");
    w.enrolling("b1", repo);
    // a's token lookup waits; meanwhile its lease is broken and b takes over.
    let (lookup, release) = Promise::with_resolver();
    let (waiting, reached): (_, Resolver<()>) = Promise::with_resolver();
    let requested = Rc::new(Cell::new(0));
    let (gh, counted) = (w.gh.clone(), requested.clone());
    let a = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        token: Rc::new(move |_| {
            let (lookup, reached) = (lookup.clone(), reached.clone());
            Box::pin(async move {
                reached.resolve(());
                lookup.await;
                Ok(fixed_token("t-source"))
            })
        }),
        reader: Rc::new(move |_, token, etags| {
            let counted = counted.clone();
            let counting: GitHubToken = Rc::new(move |usage| {
                counted.set(counted.get() + 1);
                token(usage)
            });
            Ok(Rc::new(client(&gh, counting, etags)?))
        }),
        ..w.options("daemon-a")
    });
    let b = w.poller("daemon-b");
    let taken_over = async {
        waiting.await;
        w.break_lease().await;
        assert_eq!(tick(&b).await, ran(&["b1"]));
        assert_eq!(w.sources.at("b1"), (FeedbackBindingState::Enabled, 2));
        let before = w.state(repo).await;
        assert_eq!(before.fence.as_ref().unwrap().holder, "daemon-b");
        // a resumes with a stale tenure: it takes no fence, sends nothing, writes nothing, commits
        // nothing.
        release.resolve(());
        before
    };
    let (ticked, before) = tokio::join!(tick(&a), taken_over);
    assert_eq!(ticked, IntakeTick::Standby);
    assert_eq!(requested.get(), 0);
    assert_eq!(w.state(repo).await, before);
    assert_eq!(w.sources.at("b1"), (FeedbackBindingState::Enabled, 2));
    assert_eq!(w.lease_holder().await.as_deref(), Some("daemon-b"));
    // b goes on with its fence.
    w.review(repo, pr, "after");
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&b).await, ran(&["b1"]));
    assert_eq!(w.states(repo).await, [Baseline, Accepted]);
}

/// A client that has the lease taken from its poller before it first lists reviews.
struct Broken {
    inner: GitHubReadClient,
    leases: Rc<InMemoryLeaseStore>,
    broke: Rc<Cell<bool>>,
}

#[async_trait(?Send)]
impl FeedbackSourceReader for Broken {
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
        // The lease is broken while the scan is between requests.
        if !self.broke.replace(true) {
            self.leases.force_release(FEEDBACK_INTAKE_LEASE).await?;
            take_lease(&*self.leases, "daemon-b").await;
        }
        self.inner.reviews(id, number, o).await
    }
    async fn review_comments(
        &self,
        id: i64,
        number: i64,
        o: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReviewComment>> {
        self.inner.review_comments(id, number, o).await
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

#[tokio::test(flavor = "local")]
async fn aborts_a_scans_requests_and_refuses_its_commit_when_the_tenure_ends_mid_scan() {
    let w = World::new();
    let repo = &w.repos[0];
    w.open(repo);
    w.enrolling("b1", repo);
    let (gh, leases, broke) = (w.gh.clone(), w.leases.clone(), Rc::new(Cell::new(false)));
    let a = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        reader: Rc::new(move |_, token, etags| {
            Ok(Rc::new(Broken {
                inner: client(&gh, token, etags)?,
                leases: leases.clone(),
                broke: broke.clone(),
            }))
        }),
        ..w.options("daemon-a")
    });
    assert_eq!(tick(&a).await, IntakeTick::Standby);
    assert_eq!(w.sources.at("b1"), (FeedbackBindingState::Enrolling, 1));
    assert_eq!(w.journal.baseline(repo.id, "b1").await.unwrap(), None);
    assert!(w.states(repo).await.is_empty());
}

/// The journal, with a first observation that waits, once its guard has passed (the proof), for the
/// lease to be broken and taken by another daemon, before it goes on to persist.
struct Racing {
    inner: Rc<InboxIntakeJournal>,
    leases: Rc<InMemoryLeaseStore>,
    takeover: Rc<RefCell<Option<Promise<()>>>>,
    /// The order in which a's journal records became durable and b took the lease.
    order: Rc<RefCell<Vec<&'static str>>>,
}

#[async_trait(?Send)]
impl IntakeJournal for Racing {
    async fn observe(&self, observation: IntakeObservation, options: IntakeWriteOptions) -> Result<IntakeObserved> {
        let guard = options.guard.clone();
        let (leases, takeover, order) = (self.leases.clone(), self.takeover.clone(), self.order.clone());
        let after_proof: InboxGuard = Rc::new(move || {
            let (guard, leases, takeover, order) = (guard.clone(), leases.clone(), takeover.clone(), order.clone());
            Box::pin(async move {
                if let Some(guard) = guard {
                    guard().await?;
                }
                if takeover.borrow().is_some() {
                    return Ok(());
                }
                let taking = Promise::spawn(async move {
                    leases.force_release(FEEDBACK_INTAKE_LEASE).await.unwrap();
                    take_lease(&*leases, "daemon-b").await;
                    order.borrow_mut().push("b-took-lease");
                });
                *takeover.borrow_mut() = Some(taking.clone());
                let _ = tokio::time::timeout(Duration::from_millis(25), taking).await;
                Ok(())
            })
        });
        let options = IntakeWriteOptions {
            guard: Some(after_proof),
            ..options
        };
        let written = self.inner.observe(observation, options).await?;
        self.order.borrow_mut().push("a-persisted");
        Ok(written)
    }
    async fn tombstone(&self, target: IntakeTombstone, o: IntakeWriteOptions) -> Result<Option<IntakeObserved>> {
        self.inner.tombstone(target, o).await
    }
    async fn events(&self, id: i64, query: IntakeQuery) -> Result<Vec<IntakeEntry>> {
        self.inner.events(id, query).await
    }
    async fn pending(&self, id: i64, consumer: &str, limit: Option<i64>) -> Result<Vec<IntakeEntry>> {
        self.inner.pending(id, consumer, limit).await
    }
    async fn advance(&self, id: i64, consumer: &str, seq: i64, o: IntakeWriteOptions) -> Result<()> {
        self.inner.advance(id, consumer, seq, o).await
    }
    async fn history(
        &self,
        id: i64,
        kind: FeedbackEventKind,
        native_id: i64,
        binding_id: Option<&str>,
    ) -> Result<Vec<FeedbackEvent>> {
        self.inner.history(id, kind, native_id, binding_id).await
    }
    async fn checkpoint(&self, id: i64) -> Result<Option<IntakeCheckpoint>> {
        self.inner.checkpoint(id).await
    }
    async fn write_checkpoint(&self, scan: IntakeScan, last: i64, o: IntakeWriteOptions) -> Result<IntakeCheckpoint> {
        self.inner.write_checkpoint(scan, last, o).await
    }
    async fn baseline(&self, id: i64, binding_id: &str) -> Result<Option<IntakeBaselineView>> {
        self.inner.baseline(id, binding_id).await
    }
    async fn write_baseline(&self, baseline: IntakeBaseline, o: IntakeWriteOptions) -> Result<IntakeBaselined> {
        self.inner.write_baseline(baseline, o).await
    }
    async fn adopt(&self, target: IntakeAdoption, o: IntakeWriteOptions) -> Result<bool> {
        self.inner.adopt(target, o).await
    }
    async fn acquire_fence(&self, id: i64, holder: &str, guard: Option<InboxGuard>) -> Result<InboxFence> {
        self.inner.acquire_fence(id, holder, guard).await
    }
    async fn state(&self, id: i64) -> Result<IntakeState> {
        self.inner.state(id).await
    }
    async fn sources(&self) -> Result<Vec<i64>> {
        self.inner.sources().await
    }
}

#[tokio::test(flavor = "local")]
async fn never_commits_a_journal_record_after_the_lease_changed_hands_between_its_proof_and_its_write() {
    let w = World::new();
    let repo = &w.repos[0];
    let pr = w.open(repo);
    w.review(repo, pr, "before");
    w.enrolling("b1", repo);
    let racing = Rc::new(Racing {
        inner: w.journal.clone(),
        leases: w.leases.clone(),
        takeover: Rc::default(),
        order: Rc::default(),
    });
    let a = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        journal: racing.clone(),
        ..w.options("daemon-a")
    });
    assert_eq!(tick(&a).await, IntakeTick::Standby);
    let takeover = racing.takeover.borrow().clone();
    takeover.unwrap().await;
    // Whatever a persisted, it persisted while its tenure was proven current: b's takeover waited
    // for the write it would otherwise have overtaken, and a wrote nothing after it.
    assert_eq!(*racing.order.borrow(), ["a-persisted", "b-took-lease"]);
    assert_eq!(w.sources.at("b1"), (FeedbackBindingState::Enrolling, 1));
    assert_eq!(w.journal.baseline(repo.id, "b1").await.unwrap(), None);
    // b fences a out and goes on from what is durable.
    let b = w.poller("daemon-b");
    assert_eq!(tick(&b).await, ran(&["b1"]));
    assert_eq!(w.state(repo).await.fence.unwrap().holder, "daemon-b");
    assert_eq!(w.sources.at("b1"), (FeedbackBindingState::Enabled, 2));
}

#[tokio::test(flavor = "local")]
async fn scans_at_most_its_budget_of_due_sources_per_cycle_round_robin() {
    let w = World::new();
    for (repo, id) in w.repos.iter().zip(["b1", "b2", "b3"]) {
        w.add(id, repo, FeedbackBindingState::Enabled);
        enroll_empty(&*w.journal, repo.id, id, w.gh.now()).await;
    }
    let p = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        timings: IntakePollTimings {
            sources_per_cycle: 2,
            ..INTAKE_POLL_DEFAULTS
        },
        ..w.options("daemon-a")
    });
    assert_eq!(tick(&p).await, ran(&["b1", "b2"]));
    assert_eq!(tick(&p).await, ran(&["b3"]));
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&p).await, ran(&["b1", "b2"]));
    assert_eq!(tick(&p).await, ran(&["b3"]));
}

#[tokio::test(flavor = "local")]
async fn waits_for_the_providers_retry_at_after_a_rate_limit_and_backs_off_exponentially_otherwise() {
    let w = World::new();
    let [one, two, _] = &w.repos;
    w.enrolling("b1", one);
    w.enrolling("b2", two);
    w.gh.fail(Fault {
        path: Some(format!("/repositories/{}", one.id)),
        status: Some(429),
        retry_after: Some(600),
        ..Fault::default()
    });
    w.gh.fail(Fault {
        path: Some(format!("/repositories/{}", two.id)),
        status: Some(503),
        times: 2,
        ..Fault::default()
    });
    let p = w.poller("daemon-a");
    tick(&p).await;
    let start = w.gh.now();
    let failed = |id: &str| {
        let health = health_of(&p, id);
        (health.state, health.error_kind, health.failures, health.next_scan_at)
    };
    let backoff = |kind, failures, next| {
        let kind = Some(IntakeErrorKind::GitHub(kind));
        (IntakeHealthState::Backoff, kind, failures, iso_from_ms(next))
    };
    let limited = backoff(GitHubErrorKind::RateLimited, 1, start + 600_000);
    assert_eq!(failed("b1"), limited);
    assert_eq!(failed("b2"), backoff(GitHubErrorKind::Unavailable, 1, start + MINUTE));
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&p).await, ran(&["b2"]));
    let doubled = w.gh.now() + 2 * MINUTE;
    assert_eq!(failed("b2"), backoff(GitHubErrorKind::Unavailable, 2, doubled));
    w.gh.advance_clock(2 * MINUTE);
    assert_eq!(tick(&p).await, ran(&["b2"]));
    let health = health_of(&p, "b2");
    assert_eq!((health.state, health.failures), (IntakeHealthState::Ok, 0));
    assert_eq!(w.sources.at("b1").0, FeedbackBindingState::Enrolling);
    w.gh.advance_clock(10 * MINUTE);
    assert_eq!(tick(&p).await, ran(&["b1", "b2"]));
    assert_eq!(w.sources.at("b1").0, FeedbackBindingState::Enabled);
}

#[tokio::test(flavor = "local")]
async fn blocks_a_source_whose_token_is_refused_without_sending_a_request() {
    let w = World::new();
    w.enrolling("b1", &w.repos[0]);
    let blocked = |poller: &FeedbackIntakePoller| {
        let health = health_of(poller, "b1");
        let unavailable = Some(FeedbackReasonCode::SourceSecretUnavailable);
        assert_eq!((health.state, health.reason), (IntakeHealthState::Blocked, unavailable));
        assert_eq!(health.failures, 1);
        assert!(w.gh.requests().is_empty());
        assert_eq!(w.sources.at("b1").0, FeedbackBindingState::Enrolling);
    };
    let p = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        token: Rc::new(|_| Box::pin(async { Err(OrreryError::plain("no grant")) })),
        ..w.options("daemon-a")
    });
    assert_eq!(tick(&p).await, ran(&["b1"]));
    blocked(&p);

    // Refused by the reader the transport calls: nothing is sent either.
    let q = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        token: Rc::new(|_| {
            let refusing: GitHubToken = Rc::new(|_| Box::pin(async { Err(OrreryError::plain("wrong destination")) }));
            Box::pin(async { Ok(refusing) })
        }),
        ..w.options("daemon-a")
    });
    w.gh.advance_clock(10 * MINUTE);
    p.close().await;
    assert_eq!(tick(&q).await, ran(&["b1"]));
    blocked(&q);
}

#[tokio::test(flavor = "local")]
async fn shows_a_scan_over_its_bound_as_saturated_and_a_baseline_over_it_as_incomplete() {
    let w = World::new();
    let [one, two, _] = &w.repos;
    for repo in [one, two] {
        for head in ["x", "y"] {
            w.open_at(repo, head);
        }
    }
    w.enrolling("b1", one);
    enroll_empty(&*w.journal, two.id, "b2", w.gh.now()).await;
    w.add("b2", two, FeedbackBindingState::Enabled);
    let p = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        limits: ReconcileLimits {
            max_pull_requests: 1,
            ..RECONCILE_DEFAULTS
        },
        ..w.options("daemon-a")
    });
    tick(&p).await;
    let baseline = health_of(&p, "b1");
    let incomplete = Some(FeedbackReasonCode::BaselineIncomplete);
    assert_eq!(
        (baseline.state, baseline.reason),
        (IntakeHealthState::Enrolling, incomplete)
    );
    assert_eq!(baseline.failures, 0);
    assert!(baseline.saturated.unwrap().pull_requests);
    let scan = health_of(&p, "b2");
    let saturated = Some(FeedbackReasonCode::ScanSaturated);
    assert_eq!((scan.state, scan.reason), (IntakeHealthState::Saturated, saturated));
    assert_eq!(w.sources.at("b1").0, FeedbackBindingState::Enrolling);
}

#[tokio::test(flavor = "local")]
async fn suspends_a_binding_whose_repository_was_renamed_or_whose_journal_lost_its_baseline() {
    let w = World::new();
    let [one, two, _] = &w.repos;
    w.enrolling("b1", one);
    // Enabled, but the journal has no baseline for it.
    w.add("b2", two, FeedbackBindingState::Enabled);
    w.gh.rename_repository(one.id, "octo", "renamed");
    let p = w.poller("daemon-a");
    tick(&p).await;
    let expected = [
        ("b1".to_owned(), FeedbackReasonCode::RepositoryMismatch),
        ("b2".to_owned(), FeedbackReasonCode::BaselineIncomplete),
    ];
    assert_eq!(*w.sources.suspended.borrow(), expected);
    let health = health_of(&p, "b1");
    let renamed = Some(FeedbackReasonCode::RepositoryMismatch);
    assert_eq!((health.state, health.reason), (IntakeHealthState::Blocked, renamed));
    // Suspended bindings are not read again, their health is dropped, and with nothing left to poll
    // the lease is released.
    w.gh.clear_requests();
    assert_eq!(tick(&p).await, IntakeTick::Idle);
    assert!(w.gh.requests().is_empty());
    assert_eq!(p.health(), []);
    assert_eq!(w.lease_holder().await, None);
}

#[tokio::test(flavor = "local")]
async fn moves_a_consumers_cursor_only_under_its_own_tenure_and_journal_fence() {
    // #2152
    let w = World::new();
    let repo = &w.repos[0];
    let pr = w.open(repo);
    w.enrolling("b1", repo);
    let (a, b) = (w.poller("daemon-a"), w.poller("daemon-b"));
    // Before any tenure: nothing moves.
    assert_refused(a.advance_cursor(repo.id, "batcher:x", 0).await, Some("fenced"));
    assert_eq!(tick(&a).await, ran(&["b1"]));
    w.review(repo, pr, "new");
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&a).await, ran(&["b1"]));
    let seq = w.journal.pending(repo.id, "batcher:x", None).await.unwrap()[0].seq;
    // The holder moves it, with the fence its scans present.
    a.advance_cursor(repo.id, "batcher:x", seq).await.unwrap();
    let state = w.state(repo).await;
    assert_eq!(state.cursors["batcher:x"], seq);
    assert_eq!(state.fence.unwrap().holder, "daemon-a");
    // A poller standing by moves nothing.
    assert_eq!(tick(&b).await, IntakeTick::Standby);
    assert_refused(b.advance_cursor(repo.id, "batcher:y", seq).await, Some("fenced"));

    // b takes the lease and the fence; a, which still believes it holds its tenure, is refused.
    w.break_lease().await;
    w.gh.advance_clock(MINUTE);
    assert_eq!(tick(&b).await, ran(&["b1"]));
    assert_refused(a.advance_cursor(repo.id, "batcher:a", seq).await, None);
    b.advance_cursor(repo.id, "batcher:b", seq).await.unwrap();
    let cursors: Vec<_> = w.state(repo).await.cursors.into_iter().collect();
    assert_eq!(cursors, [("batcher:x".to_owned(), seq), ("batcher:b".to_owned(), seq)]);
}

#[tokio::test(flavor = "local")]
async fn takes_one_journal_fence_for_a_scan_and_a_cursor_write_that_ask_together() {
    // #2152
    let w = World::new();
    let repo = &w.repos[0];
    w.enrolling("b1", repo);
    tick(&w.poller("daemon-a")).await;
    let before = w.state(repo).await.fence.unwrap().token;
    w.break_lease().await;
    // A new tenure whose scan waits on its token while the cursor write takes the fence.
    let (gate, release) = Promise::with_resolver();
    let c = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        token: Rc::new(move |_| {
            let gate = gate.clone();
            Box::pin(async move {
                gate.await;
                Ok(fixed_token("t-source"))
            })
        }),
        ..w.options("daemon-c")
    });
    let writing = async {
        until(async || w.lease_holder().await.as_deref() == Some("daemon-c")).await;
        // There is no entry 0 to move to; the fence is taken all the same.
        let _ = c.advance_cursor(repo.id, "batcher:x", 0).await;
        release.resolve(());
    };
    let (ticked, ()) = tokio::join!(tick(&c), writing);
    // The scan presents the same fence: it is not refused as stale, and no second fence was taken.
    assert_eq!(ticked, ran(&["b1"]));
    let expected = InboxFence {
        holder: "daemon-c".to_owned(),
        token: before + 1,
    };
    assert_eq!(w.state(repo).await.fence, Some(expected));
}

#[tokio::test(flavor = "local")]
async fn runs_cycles_on_its_own_from_start_until_close_and_then_releases_the_lease() {
    let w = World::new();
    w.enrolling("b1", &w.repos[0]);
    let p = FeedbackIntakePoller::new(FeedbackIntakePollerOptions {
        timings: IntakePollTimings {
            interval_ms: 5,
            ..INTAKE_POLL_DEFAULTS
        },
        ..w.options("daemon-a")
    });
    p.start();
    until(async || w.sources.at("b1").0 == FeedbackBindingState::Enabled).await;
    p.close().await;
    assert_eq!(w.lease_holder().await, None);
    assert_eq!(tick(&p).await, IntakeTick::Closed);
}
