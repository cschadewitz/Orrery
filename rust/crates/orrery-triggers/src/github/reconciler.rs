//! The intake reconciler (#451; feedback triggers #1852, experimental flag `feedback-triggers`): one
//! scan of one enrolled repository, from the provider into the intake journal. It is the pure core
//! of the poller: no timers, no leases, no retries; the client, the journal and the payload store
//! are injected.
//!
//! One scan:
//! 1. Read the repository by id. If its full name is not the one the binding expects, stop with
//!    `repository-mismatch` (the caller suspends the binding). Names decide nothing else.
//! 2. List the open pull requests. Only those whose head is in this repository are scanned; a fork's
//!    is skipped (its head repository id differs).
//! 3. For each, list its reviews, review comments and (when asked) conversation comments, and
//!    normalize each one from an enrolled reviewer into an observation. Anything else from another
//!    account is counted and dropped, never journaled.
//!    **Route before the append.** Outside the baseline, an observation is journaled `accepted`
//!    (admission-ready, with its payload first) only when the injected router accepts it: the
//!    binding, the pull request's eligibility, the author, the kind and review state, the parent
//!    review of an inline comment, and Orrery's own effects. Otherwise it is journaled `suppressed`
//!    with the router's reason, or dropped. A consumer of `accepted` rows (the batcher) therefore
//!    never sees one whose routing decision is not already durable in the same record. The verdict
//!    is recorded once per observation: the same content seen again is the same record.
//! 4. Compare with what the journal holds for that pull request: an edit is a new observation (a new
//!    content digest), a dismissal a new observation suppressed as `review-dismissed`, and an item
//!    that is gone from a list read in full is tombstoned (`event-deleted`). A list that was not
//!    read in full (over its bound, or failed) never implies that anything is gone.
//! 5. Only when every step succeeded and nothing was over a bound: write the checkpoint, last, as
//!    the successor of the generation read **before** the scan began. A scan that another scan
//!    overtook is refused (`RETRY_CONFLICT`: `key-conflict` or `checkpoint-moved`, an error), so an
//!    older scan never writes over a newer checkpoint.
//!
//! Baseline without backfill (design 6.2): [`baseline_repository`] takes the same scan at enrollment
//! and records every item on every open pull request, from any account, as `baseline` (ids and
//! digests, no payload, never dispatched). Then it writes the binding's baseline record: the pull
//! requests it read in full and the highest pull request number of any state. Until that record
//! exists the binding is enrolling, and [`reconcile_repository`] refuses to scan it. A resumed
//! baseline rescans and journals only what is missing. Afterwards:
//! - an item already observed as `baseline` stays `baseline` when it is edited;
//! - on a pull request in the baseline, or numbered above it, new items are observed as usual;
//! - a pull request at or below the number and not in the baseline (closed or not yet open at
//!   enrollment) is adopted the first time a scan reads it in full: what it holds then is baselined,
//!   and the adoption is recorded after it.
//!
//! Everything a scan compares against is the binding's own: observations are journaled per binding
//! (the journal's identity includes the binding id), so a second binding on the same repository in
//! the same store neither inherits nor hides this one's baseline or history.
//!
//! Time never decides whether something is new; identity and content digests do.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{AbortSignal, ErrorCode, LocalBoxFuture, OrreryError, Result, iso_from_ms};
use orrery_js::json as js;
use orrery_model::{
    FeedbackActor, FeedbackActorType, FeedbackEvent, FeedbackEventKind, FeedbackEventSource, FeedbackEventState,
    FeedbackEventSubject, FeedbackProvider, FeedbackReasonCode, FeedbackReviewState,
};
use orrery_store::{
    FeedbackPayload, FeedbackPayloadIssueComment, FeedbackPayloadReview, FeedbackPayloadReviewComment,
    INTAKE_PAYLOAD_MAX_BYTES, InboxFence, InboxGuard, IntakeAdoption, IntakeBaseline, IntakeBaselineView,
    IntakeCheckpoint, IntakeCheckpointPrs, IntakeJournal, IntakeObservation, IntakePayloadStore, IntakeQuery,
    IntakeScan, IntakeTombstone, IntakeWriteOptions, feedback_content_digest, observe_with_payload,
};

use super::read_client::{
    GitHubAccount, GitHubAccountType, GitHubIssueComment, GitHubList, GitHubListOptions, GitHubPullRequest,
    GitHubReadClient, GitHubRepository, GitHubReview, GitHubReviewComment,
};
use super::transport::{GitHubRequestError, NowMs};

/// What the reconciler reads. [`GitHubReadClient`] is one; a test may hand in another.
#[async_trait(?Send)]
pub trait FeedbackSourceReader {
    async fn repository(&self, repository_id: i64, signal: Option<&AbortSignal>) -> Result<GitHubRepository>;
    async fn latest_pull_request_number(&self, repository_id: i64, signal: Option<&AbortSignal>) -> Result<i64>;
    async fn open_pull_requests(
        &self,
        repository_id: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubPullRequest>>;
    async fn reviews(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReview>>;
    async fn review_comments(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReviewComment>>;
    async fn issue_comments(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubIssueComment>>;
}

#[async_trait(?Send)]
impl FeedbackSourceReader for GitHubReadClient {
    async fn repository(&self, repository_id: i64, signal: Option<&AbortSignal>) -> Result<GitHubRepository> {
        self.repository(repository_id, signal).await
    }

    async fn latest_pull_request_number(&self, repository_id: i64, signal: Option<&AbortSignal>) -> Result<i64> {
        self.latest_pull_request_number(repository_id, signal).await
    }

    async fn open_pull_requests(
        &self,
        repository_id: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubPullRequest>> {
        self.open_pull_requests(repository_id, options).await
    }

    async fn reviews(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReview>> {
        self.reviews(repository_id, number, options).await
    }

    async fn review_comments(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubReviewComment>> {
        self.review_comments(repository_id, number, options).await
    }

    async fn issue_comments(
        &self,
        repository_id: i64,
        number: i64,
        options: GitHubListOptions,
    ) -> Result<GitHubList<GitHubIssueComment>> {
        self.issue_comments(repository_id, number, options).await
    }
}

/// The scan bounds (docs/feedback-triggers.md). Over one, the scan reports it and writes no checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconcileLimits {
    pub max_pull_requests: usize,
    /// Per pull request.
    pub max_reviews: usize,
    /// Per pull request and list.
    pub max_comments: usize,
}

pub const RECONCILE_DEFAULTS: ReconcileLimits = ReconcileLimits {
    max_pull_requests: 50,
    max_reviews: 100,
    max_comments: 1_000,
};

impl Default for ReconcileLimits {
    fn default() -> Self {
        RECONCILE_DEFAULTS
    }
}

/// What a scan needs to know about the binding. Every decision binds to the ids.
#[derive(Clone, Debug)]
pub struct ReconcileBinding {
    pub binding_id: String,
    pub repository_id: i64,
    /// `owner/name` as enrolled; compared, case-insensitively, with what the provider reports now.
    pub repository_name: String,
    /// Enrolled reviewers by numeric id. Only their feedback is journaled outside the baseline.
    pub reviewer_ids: HashSet<i64>,
}

/// The router's verdict on one observation, decided before it is journaled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntakeRoute {
    Accept,
    Suppress(FeedbackReasonCode),
    Drop(FeedbackReasonCode),
}

/// What the router decides on: the observation and the provider's facts from the same scan.
pub struct IntakeRouteInput<'a> {
    /// The observation as it would be journaled. Its digest, payload, state and reason are not
    /// decided yet and mean nothing here.
    pub observation: &'a IntakeObservation,
    pub repository: &'a GitHubRepository,
    pub pr: &'a GitHubPullRequest,
    /// For an inline comment: the state of its review as this scan read it.
    pub parent_review_state: Option<FeedbackReviewState>,
    /// The item's text as read now, only to recognise Orrery's own comments by their effect tag.
    /// Never journaled and never a reason to accept.
    pub body: &'a str,
}

/// Decides whether an observation is admission-ready (`Accept`), kept but never dispatched
/// (`Suppress`) or not journaled (`Drop`). The engine's `route_feedback_event` is one, adapted by
/// the poller; it must fail closed. Required: without one nothing could be accepted safely.
pub type IntakeRouter = Rc<dyn for<'a> Fn(IntakeRouteInput<'a>) -> LocalBoxFuture<'a, Result<IntakeRoute>>>;

#[derive(Clone, Default)]
pub struct ReconcileOptions {
    /// Read conversation comments too. Off by default: they do not trigger in v1.
    pub issue_comments: bool,
    pub limits: ReconcileLimits,
    /// The intake fence the caller holds.
    pub fence: Option<InboxFence>,
    /// Runs under the journal's lock before every write (the poller checks its lease tenure there).
    /// Fail to refuse; nothing is written.
    pub guard: Option<InboxGuard>,
    pub signal: Option<AbortSignal>,
    /// The writer's clock, for the checkpoint's and the baseline's `completedAt`.
    pub now: Option<NowMs>,
}

impl ReconcileOptions {
    fn completed_at(&self) -> String {
        iso_from_ms(self.now.as_ref().map_or_else(orrery_js::date::now, |now| now()))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileCounts {
    /// Pull requests whose lists were read.
    pub scanned: i64,
    /// Open pull requests from forks, not scanned.
    pub forks: i64,
    /// New observations written (new events, edits, dismissals), baseline ones excepted.
    pub observed: i64,
    /// New `baseline` observations written.
    pub baselined: i64,
    /// Observations already in the journal.
    pub unchanged: i64,
    pub tombstoned: i64,
    /// Pull requests adopted into the baseline by this scan.
    pub adopted: i64,
    /// Items from accounts that are not enrolled: counted, never journaled.
    pub dropped: i64,
    /// Items over the payload bound: journaled as `suppressed` without a payload.
    pub too_large: i64,
    /// Pending reviews, inline comments that name no review, and inline comments whose review this
    /// scan did not read as submitted: not feedback yet.
    pub skipped: i64,
    /// New observations the router suppressed (kept, never dispatched), dismissals and size included.
    pub suppressed: i64,
    /// Items seen again after their tombstone: refused by the journal, counted here.
    pub after_tombstone: i64,
}

/// Where a list was over its bound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saturated {
    pub pull_requests: bool,
    pub pr_numbers: Vec<i64>,
}

/// Some of it was journaled, but not all of it was read: a list over its bound (`saturated` names
/// where) or a request that failed. Nothing was inferred from what was missing, and no checkpoint
/// or baseline was written.
#[derive(Clone, Debug)]
pub struct PartialScan {
    pub counts: ReconcileCounts,
    pub saturated: Saturated,
    pub error: Option<GitHubRequestError>,
}

/// Why a scan ended before its last record.
#[derive(Clone, Debug)]
pub enum UnfinishedScan {
    Partial(PartialScan),
    /// The repository is not the enrolled one (renamed or transferred, by name): the reason is
    /// `repository-mismatch`. Nothing was journaled.
    Mismatch {
        counts: ReconcileCounts,
    },
}

#[derive(Clone, Debug)]
pub enum ReconcileOutcome {
    /// Everything was read in full and journaled; the checkpoint was written.
    Complete {
        checkpoint: IntakeCheckpoint,
        counts: ReconcileCounts,
    },
    /// The binding has no baseline yet: nothing was read or written. Take the baseline first.
    Enrolling,
    Unfinished(UnfinishedScan),
}

#[derive(Clone, Debug)]
pub enum BaselineOutcome {
    /// The baseline is complete: taken now, or earlier (then nothing was read).
    Complete {
        baseline: IntakeBaselineView,
        counts: ReconcileCounts,
    },
    Unfinished(UnfinishedScan),
}

#[derive(Clone, Copy)]
pub struct ReconcileDeps<'a> {
    pub reader: &'a dyn FeedbackSourceReader,
    pub journal: &'a dyn IntakeJournal,
    pub payloads: &'a dyn IntakePayloadStore,
    pub route: &'a IntakeRouter,
}

struct Lists {
    reviews: GitHubList<GitHubReview>,
    comments: GitHubList<GitHubReviewComment>,
    issue_comments: Option<GitHubList<GitHubIssueComment>>,
}

type ItemKey = (FeedbackEventKind, i64);

fn actor_of(account: &GitHubAccount) -> FeedbackActor {
    FeedbackActor {
        id: account.id,
        login: account.login.clone(),
        r#type: match account.r#type {
            GitHubAccountType::User => FeedbackActorType::User,
            GitHubAccountType::Bot => FeedbackActorType::Bot,
            GitHubAccountType::Other => FeedbackActorType::Other,
        },
    }
}

/// A state decided without the router: part of the baseline, or a dismissal.
#[derive(Clone, Copy)]
enum Decided {
    Baseline,
    Suppressed(FeedbackReasonCode),
}

/// One normalized item: its observation (its digest, payload ref and state still open) and its
/// payload, with a state already decided or left to the router.
struct Normalized {
    observation: IntakeObservation,
    payload: FeedbackPayload,
    decided: Option<Decided>,
    parent_review_state: Option<FeedbackReviewState>,
}

fn body_of(payload: &FeedbackPayload) -> &str {
    match payload {
        FeedbackPayload::Review(review) => &review.body,
        FeedbackPayload::ReviewComment(comment) => &comment.body,
        FeedbackPayload::IssueComment(comment) => &comment.body,
    }
}

fn too_large(payload: &FeedbackPayload) -> bool {
    js::stringify(payload).len() > INTAKE_PAYLOAD_MAX_BYTES
}

/// Scan one enrolled repository once. An error is only a journal's or a payload store's failure (the
/// caller treats the scan as failed); provider failures come back as a partial outcome with the
/// error.
pub async fn reconcile_repository(
    deps: ReconcileDeps<'_>,
    binding: &ReconcileBinding,
    options: &ReconcileOptions,
) -> Result<ReconcileOutcome> {
    let journal = deps.journal;
    let baseline = journal.baseline(binding.repository_id, &binding.binding_id).await?;
    let Some(baseline) = baseline else {
        return Ok(ReconcileOutcome::Enrolling);
    };
    // The generation this scan follows, read before anything else: a checkpoint written by another
    // scan meanwhile refuses this one's, instead of this one writing over it.
    let last = journal.checkpoint(binding.repository_id).await?;
    let generation = last.map_or(0, |last| last.generation);
    let read = match scan_repository(deps, binding, options, Plan::Watch(&baseline)).await? {
        ScanResult::Read(read) => read,
        ScanResult::Unfinished(unfinished) => return Ok(ReconcileOutcome::Unfinished(unfinished)),
    };
    let scan = IntakeScan {
        repository_id: binding.repository_id,
        binding_id: binding.binding_id.clone(),
        completed_at: options.completed_at(),
        prs: read.prs,
    };
    let checkpoint = journal
        .write_checkpoint(scan, generation, write_options(options))
        .await?;
    let counts = read.counts;
    Ok(ReconcileOutcome::Complete { checkpoint, counts })
}

/// Take the binding's baseline (design 6.2), or return the one it has. Resumable: a scan that was
/// interrupted, over a bound or failed wrote no baseline record, and the next one journals only
/// what is missing. The caller enables the binding only on `Complete`.
pub async fn baseline_repository(
    deps: ReconcileDeps<'_>,
    binding: &ReconcileBinding,
    options: &ReconcileOptions,
) -> Result<BaselineOutcome> {
    let journal = deps.journal;
    if let Some(baseline) = journal.baseline(binding.repository_id, &binding.binding_id).await? {
        let counts = ReconcileCounts::default();
        return Ok(BaselineOutcome::Complete { baseline, counts });
    }
    let read = match scan_repository(deps, binding, options, Plan::Baseline).await? {
        ScanResult::Read(read) => read,
        ScanResult::Unfinished(unfinished) => return Ok(BaselineOutcome::Unfinished(unfinished)),
    };
    let pr_numbers: Vec<i64> = read.prs.iter().map(|pr| pr.number).collect();
    let taken = IntakeBaseline {
        repository_id: binding.repository_id,
        binding_id: binding.binding_id.clone(),
        max_pr_number: pr_numbers.iter().copied().fold(read.latest, i64::max),
        pr_numbers,
        completed_at: options.completed_at(),
    };
    let baselined = journal.write_baseline(taken, write_options(options)).await?;
    let baseline = IntakeBaselineView {
        baseline: baselined.baseline,
        adopted: vec![],
    };
    let counts = read.counts;
    Ok(BaselineOutcome::Complete { baseline, counts })
}

fn write_options(options: &ReconcileOptions) -> IntakeWriteOptions {
    IntakeWriteOptions {
        fence: options.fence.clone(),
        guard: options.guard.clone(),
        ..IntakeWriteOptions::default()
    }
}

/// How the pull requests' items are recorded.
#[derive(Clone, Copy)]
enum Plan<'a> {
    /// As usual, or as `baseline` on a pull request this baseline still has to adopt.
    Watch(&'a IntakeBaselineView),
    /// All as `baseline`, with the highest pull request number read first.
    Baseline,
}

impl Plan<'_> {
    /// Whether all of `pr`'s items are recorded as `baseline`.
    fn baselines(self, pr: &GitHubPullRequest) -> bool {
        match self {
            Plan::Baseline => true,
            Plan::Watch(IntakeBaselineView { baseline, adopted }) => {
                let known = baseline.pr_numbers.contains(&pr.number) || adopted.contains(&pr.number);
                pr.number <= baseline.max_pr_number && !known
            }
        }
    }
}

struct ReadScan {
    counts: ReconcileCounts,
    prs: Vec<IntakeCheckpointPrs>,
    latest: i64,
}

enum ScanResult {
    Unfinished(UnfinishedScan),
    Read(ReadScan),
}

/// A provider's failure as the value a partial scan carries; any other failure stays one.
fn provider<T>(read: Result<T>) -> Result<std::result::Result<T, GitHubRequestError>> {
    match read {
        Ok(value) => Ok(Ok(value)),
        Err(error) => match GitHubRequestError::of(&error) {
            Some(refused) => Ok(Err(refused.clone())),
            None => Err(error),
        },
    }
}

/// A scan in progress.
struct Scan<'a> {
    deps: ReconcileDeps<'a>,
    binding: &'a ReconcileBinding,
    options: &'a ReconcileOptions,
    write: IntakeWriteOptions,
    counts: ReconcileCounts,
    saturated: Saturated,
}

/// What every scan reads first.
struct Opened {
    repository: GitHubRepository,
    latest: i64,
    pulls: GitHubList<GitHubPullRequest>,
}

async fn scan_repository(
    deps: ReconcileDeps<'_>,
    binding: &ReconcileBinding,
    options: &ReconcileOptions,
    plan: Plan<'_>,
) -> Result<ScanResult> {
    let mut scan = Scan {
        deps,
        binding,
        options,
        write: write_options(options),
        counts: ReconcileCounts::default(),
        saturated: Saturated::default(),
    };
    let Opened {
        repository,
        latest,
        pulls,
    } = match provider(scan.open(plan).await)? {
        Ok(Some(opened)) => opened,
        Ok(None) => {
            let counts = scan.counts;
            return Ok(ScanResult::Unfinished(UnfinishedScan::Mismatch { counts }));
        }
        Err(error) => return Ok(scan.partial(Some(error))),
    };
    scan.saturated.pull_requests = !pulls.complete;
    let current = scan.current().await?;

    let mut prs = vec![];
    let mut failure = None;
    for pr in &pulls.items {
        if pr.head.repository_id != Some(binding.repository_id) {
            scan.counts.forks += 1;
            continue;
        }
        let lists = match provider(scan.lists(pr).await)? {
            Ok(lists) => lists,
            // Keep what earlier pull requests journaled; infer nothing about this one.
            Err(error) => {
                failure = Some(error);
                break;
            }
        };
        scan.counts.scanned += 1;
        scan.pull_request(&repository, pr, &lists, current.get(&pr.number), plan)
            .await?;
        prs.push(IntakeCheckpointPrs {
            number: pr.number,
            head_sha: pr.head.sha.clone(),
        });
    }

    if failure.is_some() || scan.saturated != Saturated::default() {
        return Ok(scan.partial(failure));
    }
    let counts = scan.counts;
    Ok(ScanResult::Read(ReadScan { counts, prs, latest }))
}

impl Scan<'_> {
    fn partial(self, error: Option<GitHubRequestError>) -> ScanResult {
        ScanResult::Unfinished(UnfinishedScan::Partial(PartialScan {
            counts: self.counts,
            saturated: self.saturated,
            error,
        }))
    }

    /// The repository and its open pull requests; `None` when it is not the enrolled one.
    async fn open(&self, plan: Plan<'_>) -> Result<Option<Opened>> {
        let (reader, repository_id) = (self.deps.reader, self.binding.repository_id);
        let signal = self.options.signal.as_ref();
        let repository = reader.repository(repository_id, signal).await?;
        let expected = self.binding.repository_name.to_lowercase();
        if repository.id != repository_id || repository.full_name.to_lowercase() != expected {
            return Ok(None);
        }
        // Before the list: a pull request opened after this read is numbered above it, so it is new.
        let latest = match plan {
            Plan::Baseline => reader.latest_pull_request_number(repository_id, signal).await?,
            Plan::Watch(_) => 0,
        };
        let limit = self.list(self.options.limits.max_pull_requests);
        let pulls = reader.open_pull_requests(repository_id, limit).await?;
        Ok(Some(Opened {
            repository,
            latest,
            pulls,
        }))
    }

    fn list(&self, limit: usize) -> GitHubListOptions {
        GitHubListOptions {
            limit: Some(limit),
            signal: self.options.signal.clone(),
        }
    }

    /// This binding's current observation of every event, per pull request. Another binding's
    /// observations of the same repository decide nothing here.
    async fn current(&self) -> Result<HashMap<i64, IndexMap<ItemKey, FeedbackEvent>>> {
        let repository_id = self.binding.repository_id;
        let mut current: HashMap<i64, IndexMap<ItemKey, FeedbackEvent>> = HashMap::new();
        for entry in self.deps.journal.events(repository_id, IntakeQuery::default()).await? {
            let event = entry.event;
            if event.source.binding_id == self.binding.binding_id {
                let by_pr = current.entry(event.subject.pr_number).or_default();
                by_pr.insert((event.kind, event.native_id), event);
            }
        }
        Ok(current)
    }

    async fn lists(&self, pr: &GitHubPullRequest) -> Result<Lists> {
        let (reader, repository_id, limits) = (self.deps.reader, self.binding.repository_id, self.options.limits);
        let reviews = reader.reviews(repository_id, pr.number, self.list(limits.max_reviews));
        let reviews = reviews.await?;
        let comments = reader.review_comments(repository_id, pr.number, self.list(limits.max_comments));
        let comments = comments.await?;
        let mut issue_comments = None;
        if self.options.issue_comments {
            let read = reader.issue_comments(repository_id, pr.number, self.list(limits.max_comments));
            issue_comments = Some(read.await?);
        }
        Ok(Lists {
            reviews,
            comments,
            issue_comments,
        })
    }

    /// Record one pull request's items, then what is gone, then its adoption.
    async fn pull_request(
        &mut self,
        repository: &GitHubRepository,
        pr: &GitHubPullRequest,
        lists: &Lists,
        known: Option<&IndexMap<ItemKey, FeedbackEvent>>,
        plan: Plan<'_>,
    ) -> Result<()> {
        let all = plan.baselines(pr);
        let baselined = |kind: FeedbackEventKind, native_id: i64| {
            let event = known.and_then(|known| known.get(&(kind, native_id)));
            all || event.is_some_and(|event| event.state == FeedbackEventState::Baseline)
        };
        for item in normalize(self.binding, pr, lists, &mut self.counts, &baselined) {
            self.record(item, repository, pr).await?;
        }

        // Deletions, only from lists read in full: an event the journal holds that is gone now.
        let issue_comments = lists.issue_comments.as_ref();
        let complete = |kind: FeedbackEventKind| match kind {
            FeedbackEventKind::Review => lists.reviews.complete,
            FeedbackEventKind::ReviewComment => lists.comments.complete,
            FeedbackEventKind::IssueComment => issue_comments.is_some_and(|list| list.complete),
        };
        let full = lists.reviews.complete && lists.comments.complete && issue_comments.is_none_or(|list| list.complete);
        if !full {
            self.saturated.pr_numbers.push(pr.number);
        }
        let reviews = lists.reviews.items.iter().map(|r| (FeedbackEventKind::Review, r.id));
        let comments = lists.comments.items.iter();
        let comments = comments.map(|c| (FeedbackEventKind::ReviewComment, c.id));
        let conversation = issue_comments.iter().flat_map(|list| &list.items);
        let conversation = conversation.map(|c| (FeedbackEventKind::IssueComment, c.id));
        let present: HashSet<ItemKey> = reviews.chain(comments).chain(conversation).collect();
        for (key, event) in known.into_iter().flatten() {
            if event.state == FeedbackEventState::Tombstoned || !complete(event.kind) || present.contains(key) {
                continue;
            }
            let target = IntakeTombstone {
                repository_id: self.binding.repository_id,
                binding_id: self.binding.binding_id.clone(),
                kind: event.kind,
                native_id: event.native_id,
                reason: FeedbackReasonCode::EventDeleted,
            };
            let gone = self.deps.journal.tombstone(target, self.write.clone()).await?;
            if gone.is_some_and(|gone| gone.fresh) {
                self.counts.tombstoned += 1;
            }
        }
        // Adopted after what it held was baselined: a crash in between baselines it again, never less.
        if full && all && matches!(plan, Plan::Watch(_)) {
            let target = IntakeAdoption {
                repository_id: self.binding.repository_id,
                binding_id: self.binding.binding_id.clone(),
                pr_number: pr.number,
            };
            if self.deps.journal.adopt(target, self.write.clone()).await? {
                self.counts.adopted += 1;
            }
        }
        Ok(())
    }

    async fn record(&mut self, item: Normalized, repository: &GitHubRepository, pr: &GitHubPullRequest) -> Result<()> {
        let Normalized {
            mut observation,
            payload,
            decided,
            parent_review_state,
        } = item;
        let (state, reason) = match decided {
            Some(Decided::Baseline) => (FeedbackEventState::Baseline, None),
            Some(Decided::Suppressed(reason)) => (FeedbackEventState::Suppressed, Some(reason)),
            None => {
                let input = IntakeRouteInput {
                    observation: &observation,
                    repository,
                    pr,
                    parent_review_state,
                    body: body_of(&payload),
                };
                match (self.deps.route)(input).await? {
                    IntakeRoute::Drop(_) => {
                        self.counts.dropped += 1;
                        return Ok(());
                    }
                    IntakeRoute::Suppress(reason) => (FeedbackEventState::Suppressed, Some(reason)),
                    IntakeRoute::Accept if too_large(&payload) => {
                        self.counts.too_large += 1;
                        (FeedbackEventState::Suppressed, Some(FeedbackReasonCode::BatchTooLarge))
                    }
                    IntakeRoute::Accept => (FeedbackEventState::Accepted, None),
                }
            }
        };
        observation.state = state;
        observation.reason = reason;
        let (journal, write) = (self.deps.journal, self.write.clone());
        let observed = if state == FeedbackEventState::Accepted {
            observe_with_payload(journal, self.deps.payloads, observation, &payload, write).await
        } else {
            observation.content_digest = feedback_content_digest(&payload);
            journal.observe(observation, write).await
        };
        match observed {
            Ok(observed) if !observed.fresh => self.counts.unchanged += 1,
            Ok(_) if state == FeedbackEventState::Baseline => self.counts.baselined += 1,
            Ok(_) => {
                self.counts.observed += 1;
                if state == FeedbackEventState::Suppressed {
                    self.counts.suppressed += 1;
                }
            }
            Err(error) if is_tombstoned(&error) => self.counts.after_tombstone += 1,
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

fn is_tombstoned(error: &OrreryError) -> bool {
    error.is(ErrorCode::RetryConflict)
        && error.detail("reason").and_then(|reason| reason.as_str()) == Some("tombstoned")
}

/// Every item of one pull request as an observation with its payload: `baseline` for what
/// `baselined` names, whoever wrote it; otherwise only an enrolled reviewer's, dismissed or left to
/// the router.
fn normalize(
    binding: &ReconcileBinding,
    pr: &GitHubPullRequest,
    lists: &Lists,
    counts: &mut ReconcileCounts,
    baselined: &dyn Fn(FeedbackEventKind, i64) -> bool,
) -> Vec<Normalized> {
    let mut out = vec![];
    // The state and the digest are placeholders until `record` has decided them.
    let observation = |kind: FeedbackEventKind, native_id: i64, author: &GitHubAccount| {
        IntakeObservation::new(
            FeedbackEventSource {
                provider: FeedbackProvider::Github,
                binding_id: binding.binding_id.clone(),
                repository_id: binding.repository_id,
            },
            FeedbackEventSubject {
                pr_number: pr.number,
                pr_node_id: pr.node_id.clone(),
            },
            kind,
            native_id,
            actor_of(author),
            pr.head.sha.clone(),
            String::new(),
            FeedbackEventState::Suppressed,
        )
    };
    // `baseline` (any account); a dismissal; or nothing decided yet, for the router. `None` when
    // the item is dropped: no account, or one that is not enrolled.
    let admit = |kind: FeedbackEventKind, native_id: i64, author: Option<&GitHubAccount>, dismissed: bool| {
        let author = author?;
        if baselined(kind, native_id) {
            return Some((observation(kind, native_id, author), Some(Decided::Baseline)));
        }
        if !binding.reviewer_ids.contains(&author.id) {
            return None;
        }
        let decided = dismissed.then_some(Decided::Suppressed(FeedbackReasonCode::ReviewDismissed));
        Some((observation(kind, native_id, author), decided))
    };
    // Each review's state as this scan read it, by id: an inline comment is judged by its review's.
    let review_states: HashMap<i64, FeedbackReviewState> =
        lists.reviews.items.iter().map(|r| (r.id, r.state)).collect();

    for review in &lists.reviews.items {
        if review.state == FeedbackReviewState::Pending {
            counts.skipped += 1;
            continue;
        }
        let dismissed = review.state == FeedbackReviewState::Dismissed;
        let Some((observation, decided)) =
            admit(FeedbackEventKind::Review, review.id, review.author.as_ref(), dismissed)
        else {
            counts.dropped += 1;
            continue;
        };
        out.push(Normalized {
            observation: IntakeObservation {
                review_state: Some(review.state),
                ..observation
            },
            payload: FeedbackPayload::Review(FeedbackPayloadReview {
                native_id: review.id,
                state: review.state,
                body: review.body.clone(),
            }),
            decided,
            parent_review_state: None,
        });
    }
    for comment in &lists.comments.items {
        // No review, or a review not read as submitted (still pending, or not in this read): not
        // feedback yet. Nothing is recorded, so nothing is decided before the review can be seen.
        let parent = comment.review_id.and_then(|id| review_states.get(&id).copied());
        let Some(parent) = parent.filter(|parent| *parent != FeedbackReviewState::Pending) else {
            counts.skipped += 1;
            continue;
        };
        let dismissed = parent == FeedbackReviewState::Dismissed;
        let Some((observation, decided)) = admit(
            FeedbackEventKind::ReviewComment,
            comment.id,
            comment.author.as_ref(),
            dismissed,
        ) else {
            counts.dropped += 1;
            continue;
        };
        out.push(Normalized {
            observation: IntakeObservation {
                review_id: comment.review_id,
                ..observation
            },
            payload: FeedbackPayload::ReviewComment(FeedbackPayloadReviewComment {
                review_id: comment.review_id,
                in_reply_to_id: comment.in_reply_to_id,
                line: comment.line,
                ..FeedbackPayloadReviewComment::new(comment.id, comment.path.clone(), comment.body.clone())
            }),
            decided,
            parent_review_state: Some(parent),
        });
    }
    for comment in lists.issue_comments.iter().flat_map(|list| &list.items) {
        let Some((observation, decided)) = admit(
            FeedbackEventKind::IssueComment,
            comment.id,
            comment.author.as_ref(),
            false,
        ) else {
            counts.dropped += 1;
            continue;
        };
        out.push(Normalized {
            observation,
            payload: FeedbackPayload::IssueComment(FeedbackPayloadIssueComment {
                native_id: comment.id,
                body: comment.body.clone(),
            }),
            decided,
            parent_review_state: None,
        });
    }
    out
}

#[cfg(test)]
mod tests;
