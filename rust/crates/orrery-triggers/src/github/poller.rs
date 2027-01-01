//! The intake poller (#451; feedback triggers #1852, experimental flag `feedback-triggers`): the
//! daemon's worker that drives the reconciler (`reconciler.rs`) for every enrolled repository.
//! The daemon constructs it only with the flag on (`feedback_intake.rs`).
//!
//! - **One poller per store.** A cycle runs only while this process holds the `feedback-intake`
//!   lease (`lease_store.rs`, kept alive by `keep_lease`). A second daemon on the same store stands
//!   by. Each holding of the lease is a **tenure**, captured when a scan starts and checked again
//!   wherever the scan acts. Every journal write (a fence, an observation, a cursor, a checkpoint,
//!   a baseline) and every binding change runs inside `LeaseStore::with_ownership` of that tenure:
//!   the proof that it is still the store's current holding and the durable write (the journal's
//!   append and sync) happen under one exclusion, held from before the proof until the write is
//!   acknowledged, so no other poller can take the lease in between. The lock order is always the
//!   lease store's exclusion, then the journal's lock; the journal's guard, which runs under the
//!   journal's lock, checks only this process's view of the tenure and never takes the lease
//!   store's. So a worker whose tenure ended while it awaited something (a token lookup, a request)
//!   can neither replace the current worker's fence nor commit a write or a binding change; the
//!   fence the new tenure takes refuses its stale one at the journal too. A lost tenure aborts its
//!   requests in flight. Each cycle proves its tenure again before it scans;
//!   one the store no longer shows as current (its heartbeat missed the TTL) is dropped and a new
//!   one taken, with fresh fences.
//! - **Idle** while no binding is enabled or enrolling: it lists the bindings and holds no lease.
//! - **A cycle** (every `interval_ms`, 60 s by default, with jitter) takes the enabled and enrolling
//!   sources that are due, round-robin from where the last cycle stopped, at most
//!   `sources_per_cycle` of them. An enrolling source gets its baseline (`baseline_repository`) and
//!   is enabled once that is complete; an enabled one is reconciled (`reconcile_repository`).
//!   Disabled and suspended sources are not read.
//! - **The token.** `token(source)` resolves, once per scan, the reader the transport calls for
//!   every request (`feedback_secret_token` in the daemon's wiring), so the grant and the
//!   destination are checked again per request. A refusal, at either step, blocks the source
//!   (`source-secret-unavailable`): the transport reads the token before it sends, so nothing is
//!   requested with it.
//! - **Routing.** `route(source)` is the router the reconciler applies before it journals anything
//!   as `accepted`.
//! - **Backoff.** A rate limit waits for the provider's `retry_at` (at least one interval). Other
//!   failures back off exponentially from the interval, up to `max_backoff_ms`. A scan over a bound
//!   is `saturated` and comes back at the next interval. A renamed repository suspends the binding
//!   (`repository-mismatch`); so does an enabled binding whose journal has no baseline
//!   (`baseline-incomplete`), which fails closed rather than treating everything as new.
//! - **Health** is one record per source, kept in memory and read with `health()`: state, reason,
//!   last scan and last complete scan, next scan, consecutive failures, counts and saturation.
//!   No reviewer text, token or secret name.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, LocalBoxFuture, Logger, OrreryError, Promise, Result, iso_from_ms, json,
};
use orrery_model::{FeedbackBindingState, FeedbackEvent, FeedbackEventKind, FeedbackReasonCode};
use orrery_store::{
    HeldLease, InboxFence, InboxGuard, IntakeAdoption, IntakeBaseline, IntakeBaselineView, IntakeBaselined,
    IntakeCheckpoint, IntakeEntry, IntakeJournal, IntakeObservation, IntakeObserved, IntakePayloadStore, IntakeQuery,
    IntakeScan, IntakeState, IntakeTombstone, IntakeWriteOptions, KeepLeaseOptions, LeaseRequest, LeaseStore,
    keep_lease, owns_lease, with_ownership,
};

use super::read_client::{GitHubEtagCache, MemoryEtagCache};
use super::reconciler::{
    BaselineOutcome, FeedbackSourceReader, IntakeRouter, PartialScan, ReconcileBinding, ReconcileCounts, ReconcileDeps,
    ReconcileLimits, ReconcileOptions, ReconcileOutcome, Saturated, UnfinishedScan, baseline_repository,
    reconcile_repository,
};
use super::transport::{GitHubErrorKind, GitHubToken, NowMs};

/// The lease that makes one poller per store.
pub const FEEDBACK_INTAKE_LEASE: &str = "feedback-intake";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntakePollTimings {
    pub interval_ms: i64,
    /// Each wait is the interval times a factor in `1 ± jitter`.
    pub jitter: f64,
    /// At most this many sources are scanned in one cycle; the next cycle goes on from there.
    pub sources_per_cycle: usize,
    pub max_backoff_ms: i64,
    pub lease_ttl_ms: i64,
}

pub const INTAKE_POLL_DEFAULTS: IntakePollTimings = IntakePollTimings {
    interval_ms: 60_000,
    jitter: 0.1,
    sources_per_cycle: 10,
    max_backoff_ms: 30 * 60_000,
    lease_ttl_ms: 180_000,
};

impl Default for IntakePollTimings {
    fn default() -> Self {
        INTAKE_POLL_DEFAULTS
    }
}

/// What the poller needs of a binding. The adapter maps the binding store's records onto it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeSource {
    pub binding_id: String,
    /// The binding's revision when listed; `enable` and `suspend` name it.
    pub revision: i64,
    pub repository_id: i64,
    /// `owner/name` as enrolled.
    pub repository_name: String,
    pub state: FeedbackBindingState,
    pub reviewer_ids: Vec<i64>,
}

/// The binding store, as the poller uses it.
#[async_trait(?Send)]
pub trait IntakeSources {
    async fn list(&self) -> Result<Vec<IntakeSource>>;
    /// The baseline is complete: enable the binding, if it is still enrolling at this revision.
    async fn enable(&self, source: &IntakeSource, baseline: &IntakeBaselineView) -> Result<()>;
    /// Fail closed: suspend the binding with `reason`, if it is still at this revision.
    async fn suspend(&self, source: &IntakeSource, reason: FeedbackReasonCode) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntakeHealthState {
    Ok,
    Enrolling,
    Saturated,
    Backoff,
    Blocked,
}

impl IntakeHealthState {
    pub fn as_str(self) -> &'static str {
        match self {
            IntakeHealthState::Ok => "ok",
            IntakeHealthState::Enrolling => "enrolling",
            IntakeHealthState::Saturated => "saturated",
            IntakeHealthState::Backoff => "backoff",
            IntakeHealthState::Blocked => "blocked",
        }
    }
}

/// A failure's kind: a provider error's, or `internal` for anything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntakeErrorKind {
    GitHub(GitHubErrorKind),
    Internal,
}

impl IntakeErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IntakeErrorKind::GitHub(kind) => kind.as_str(),
            IntakeErrorKind::Internal => "internal",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntakeHealth {
    pub binding_id: String,
    pub repository_id: i64,
    pub state: IntakeHealthState,
    pub reason: Option<FeedbackReasonCode>,
    /// The last failure's kind.
    pub error_kind: Option<IntakeErrorKind>,
    pub last_scan_at: Option<String>,
    pub last_complete_at: Option<String>,
    pub next_scan_at: String,
    /// Consecutive failed scans.
    pub failures: i64,
    /// The last scan's.
    pub counts: Option<ReconcileCounts>,
    pub saturated: Option<Saturated>,
}

/// See [`FeedbackIntakePollerOptions::token`].
pub type SourceToken = Rc<dyn Fn(IntakeSource) -> LocalBoxFuture<'static, Result<GitHubToken>>>;
/// See [`FeedbackIntakePollerOptions::reader`].
pub type SourceReader =
    Rc<dyn Fn(&IntakeSource, GitHubToken, Rc<dyn GitHubEtagCache>) -> Result<Rc<dyn FeedbackSourceReader>>>;
/// See [`FeedbackIntakePollerOptions::route`].
pub type SourceRoute = Rc<dyn Fn(&IntakeSource) -> IntakeRouter>;

#[derive(Clone)]
pub struct FeedbackIntakePollerOptions {
    pub sources: Rc<dyn IntakeSources>,
    pub journal: Rc<dyn IntakeJournal>,
    pub payloads: Rc<dyn IntakePayloadStore>,
    /// The source's token reader for one scan, resolved once per scan; the transport calls it per
    /// request. A refusal here or from the reader blocks the source.
    pub token: SourceToken,
    /// A reader for one scan, with the scan's token reader and the source's own conditional-request
    /// cache.
    pub reader: SourceReader,
    /// The router for one source's observations (see `reconcile_repository`). Must fail closed.
    pub route: SourceRoute,
    pub leases: Rc<dyn LeaseStore>,
    /// This process, to the lease store and the journal fences.
    pub holder: String,
    pub logger: Option<Rc<dyn Logger>>,
    pub timings: IntakePollTimings,
    pub limits: ReconcileLimits,
    pub issue_comments: bool,
    /// Default `Date.now`.
    pub now: NowMs,
    /// Default `Math.random`.
    pub random: Rc<dyn Fn() -> f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntakeTick {
    Ran {
        scanned: Vec<String>,
    },
    /// No enabled or enrolling source: no lease is held.
    Idle,
    /// Another process holds the lease, or this one lost it during the cycle.
    Standby,
    Closed,
}

struct SourceRecord {
    repository_id: i64,
    state: IntakeHealthState,
    reason: Option<FeedbackReasonCode>,
    error_kind: Option<IntakeErrorKind>,
    last_scan_at: Option<String>,
    last_complete_at: Option<String>,
    next_at: i64,
    failures: i64,
    counts: Option<ReconcileCounts>,
    saturated: Option<Saturated>,
}

/// What a failed scan leaves in its record.
struct Failure {
    state: IntakeHealthState,
    reason: Option<FeedbackReasonCode>,
    error_kind: Option<IntakeErrorKind>,
}

impl Failure {
    fn blocked(reason: FeedbackReasonCode) -> Self {
        Failure {
            state: IntakeHealthState::Blocked,
            reason: Some(reason),
            error_kind: None,
        }
    }

    fn backoff(kind: IntakeErrorKind) -> Self {
        Failure {
            state: IntakeHealthState::Backoff,
            reason: None,
            error_kind: Some(kind),
        }
    }
}

/// The tenure ended during a scan: another poller may have taken over.
struct Lost;

/// One holding of the lease: what a scan captures and proves again before it acts.
struct Tenure {
    held: HeldLease,
    /// Aborted when this tenure ends: its requests in flight stop.
    abort: AbortController,
    /// The journal fences taken in this tenure, by repository: one acquisition each, shared.
    fences: Rc<RefCell<HashMap<i64, Promise<Result<InboxFence>>>>>,
}

/// What a tenure guard fails with: the tenure is no longer the store's current one.
#[derive(Debug)]
struct TenureLost;

impl fmt::Display for TenureLost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the feedback intake lease tenure ended")
    }
}

impl std::error::Error for TenureLost {}

fn tenure_lost() -> OrreryError {
    OrreryError::foreign(TenureLost)
}

fn is_tenure_lost(error: &OrreryError) -> bool {
    error.downcast_ref::<TenureLost>().is_some()
}

/// Clones are the same poller.
#[derive(Clone)]
pub struct FeedbackIntakePoller(Rc<Poller>);

struct Poller {
    opts: FeedbackIntakePollerOptions,
    tenure: RefCell<Option<Rc<Tenure>>>,
    etags: RefCell<HashMap<String, Rc<dyn GitHubEtagCache>>>,
    /// By binding id.
    records: RefCell<BTreeMap<String, SourceRecord>>,
    /// The last source a cycle took, for round-robin.
    cursor: RefCell<String>,
    /// The cycles, once started.
    cycles: RefCell<Option<Promise<()>>>,
    abort: AbortController,
    closed: Cell<bool>,
}

impl FeedbackIntakePoller {
    pub fn new(options: FeedbackIntakePollerOptions) -> Self {
        FeedbackIntakePoller(Rc::new(Poller {
            opts: options,
            tenure: RefCell::default(),
            etags: RefCell::default(),
            records: RefCell::default(),
            cursor: RefCell::default(),
            cycles: RefCell::default(),
            abort: AbortController::new(),
            closed: Cell::new(false),
        }))
    }

    /// Run a cycle now and then one every jittered interval, until `close()`.
    pub fn start(&self) {
        let poller = &self.0;
        if poller.closed.get() || poller.cycles.borrow().is_some() {
            return;
        }
        let running = poller.clone();
        *poller.cycles.borrow_mut() = Some(Promise::spawn(async move { running.run().await }));
    }

    /// Stop the cycles, abort the requests in flight, and release the lease.
    pub async fn close(&self) {
        let poller = &self.0;
        poller.closed.set(true);
        poller.abort.abort_default();
        let cycles = poller.cycles.borrow().clone();
        if let Some(cycles) = cycles {
            cycles.await;
        }
        poller.drop_tenure().await;
    }

    /// Every source's health, by binding id. A retry time past every `Date`, which only a nonsensical
    /// header gives, shows as the furthest one; in the TypeScript this throws, for every source.
    pub fn health(&self) -> Vec<IntakeHealth> {
        let records = self.0.records.borrow();
        let health = records.iter().map(|(binding_id, record)| IntakeHealth {
            binding_id: binding_id.clone(),
            repository_id: record.repository_id,
            state: record.state,
            reason: record.reason,
            error_kind: record.error_kind,
            last_scan_at: record.last_scan_at.clone(),
            last_complete_at: record.last_complete_at.clone(),
            next_scan_at: iso_from_ms(record.next_at),
            failures: record.failures,
            counts: record.counts,
            saturated: record.saturated.clone(),
        });
        health.collect()
    }

    /// One cycle. `start()` runs them; a test calls this directly.
    pub async fn tick(&self) -> Result<IntakeTick> {
        self.0.tick().await
    }

    /// Move `consumer`'s cursor on `repository_id`'s journal to `seq` (#2152): the write the
    /// batcher's cursor takes, made the way this poller makes its own journal writes. It runs only
    /// in this poller's current tenure of the lease, proven under the lease store's exclusion with
    /// the write, and presents this tenure's journal fence for the repository (taken now if this
    /// tenure has none yet). So only the daemon that polls the source moves a cursor on it, and a
    /// process that holds no tenure, or whose tenure ended or was taken over, moves nothing:
    /// `REVISION_STALE`, reason `fenced`. The journal refuses a stale fence the same way under its
    /// own lock.
    pub async fn advance_cursor(&self, repository_id: i64, consumer: &str, seq: i64) -> Result<()> {
        let moved = self.0.advance_cursor(repository_id, consumer, seq).await;
        moved.map_err(|error| {
            if is_tenure_lost(&error) {
                let message = "this process does not hold the feedback intake lease";
                OrreryError::new(ErrorCode::RevisionStale, message).with_details(json!({ "reason": "fenced" }))
            } else {
                error
            }
        })
    }
}

impl Poller {
    async fn run(self: Rc<Self>) {
        let mut delay = 0;
        loop {
            let waited = tokio::time::sleep(Duration::from_millis(delay));
            if self.abort.signal().race(waited).await.is_err() {
                return;
            }
            if let Err(error) = self.tick().await
                && let Some(logger) = &self.opts.logger
            {
                logger.warn("feedback intake cycle failed", json!({ "error": error.message() }));
            }
            delay = self.jittered(self.opts.timings.interval_ms).unsigned_abs();
        }
    }

    async fn tick(self: &Rc<Self>) -> Result<IntakeTick> {
        if self.closed.get() {
            return Ok(IntakeTick::Closed);
        }
        let mut listed = self.opts.sources.list().await?;
        listed.retain(|s| matches!(s.state, FeedbackBindingState::Enabled | FeedbackBindingState::Enrolling));
        listed.sort_by(|a, b| orrery_js::string::compare(&a.binding_id, &b.binding_id));
        let ids: HashSet<&str> = listed.iter().map(|s| s.binding_id.as_str()).collect();
        self.records.borrow_mut().retain(|id, _| ids.contains(id.as_str()));
        self.etags.borrow_mut().retain(|id, _| ids.contains(id.as_str()));
        // Nothing to poll: hold no lease, so a daemon without bindings leaves no trace in the store.
        if listed.is_empty() {
            self.drop_tenure().await;
            return Ok(IntakeTick::Idle);
        }
        if !self.hold().await? {
            return Ok(IntakeTick::Standby);
        }
        let now = (self.opts.now)();
        let next_at = |id: &str| self.records.borrow().get(id).map_or(0, |record| record.next_at);
        let mut due: Vec<IntakeSource> = listed.into_iter().filter(|s| next_at(&s.binding_id) <= now).collect();
        let cursor = self.cursor.borrow().clone();
        let after = due
            .iter()
            .position(|s| orrery_js::string::compare(&s.binding_id, &cursor).is_gt());
        due.rotate_left(after.unwrap_or(0));
        due.truncate(self.opts.timings.sources_per_cycle);
        let mut scanned = vec![];
        for source in due {
            let tenure = self.tenure.borrow().clone();
            let Some(tenure) = tenure.filter(|tenure| !self.closed.get() && tenure.held.held()) else {
                break;
            };
            source.binding_id.clone_into(&mut self.cursor.borrow_mut());
            if self.scan(&source, &tenure).await.is_err() {
                self.drop_tenure().await;
                return Ok(IntakeTick::Standby);
            }
            scanned.push(source.binding_id);
        }
        Ok(IntakeTick::Ran { scanned })
    }

    fn jittered(&self, ms: i64) -> i64 {
        let factor = 1.0 + self.opts.timings.jitter * (2.0 * (self.opts.random)() - 1.0);
        (orrery_js::number::round(ms as f64 * factor) as i64).max(1)
    }

    /// Hold the lease: keep it, or take it when it is free. A tenure is kept only while the store
    /// still proves it current (its heartbeat may have missed the TTL, and another poller may have
    /// taken over since); otherwise it is dropped and a new one taken, which takes fences afresh.
    async fn hold(self: &Rc<Self>) -> Result<bool> {
        let tenure = self.tenure.borrow().clone();
        if let Some(tenure) = tenure {
            if self.current(&tenure).await {
                return Ok(true);
            }
            self.drop_tenure().await;
        }
        let request = LeaseRequest {
            resource: FEEDBACK_INTAKE_LEASE.to_owned(),
            holder: self.opts.holder.clone(),
            ttl_ms: Some(self.opts.timings.lease_ttl_ms),
            note: Some("feedback intake poller".to_owned()),
        };
        let lease = self.opts.leases.acquire(request).await?;
        if !owns_lease(&lease, &self.opts.holder) {
            return Ok(false);
        }
        let abort = AbortController::new();
        let fences = Rc::new(RefCell::new(HashMap::new()));
        let (lost, taken) = (abort.clone(), fences.clone());
        let options = KeepLeaseOptions {
            on_lost: Some(Rc::new(move || {
                taken.borrow_mut().clear();
                lost.abort_default();
            })),
            ..KeepLeaseOptions::default()
        };
        let held = keep_lease(self.opts.leases.clone(), lease, options);
        *self.tenure.borrow_mut() = Some(Rc::new(Tenure { held, abort, fences }));
        Ok(true)
    }

    async fn drop_tenure(&self) {
        let Some(tenure) = self.tenure.take() else { return };
        tenure.fences.borrow_mut().clear();
        tenure.abort.abort_default();
        // The lease lapses on its own when it could not be released.
        let _ = tenure.held.release().await;
    }

    /// This process's view of `tenure`, without the lease store: the journal's guard, which runs under
    /// the journal's lock inside `under_tenure`'s exclusion (taking the lease store's there would
    /// invert the lock order).
    fn check_tenure(&self, tenure: &Rc<Tenure>) -> Result<()> {
        let held = self
            .tenure
            .borrow()
            .as_ref()
            .is_some_and(|held| Rc::ptr_eq(held, tenure));
        if held && tenure.held.held() && !tenure.abort.signal().aborted() {
            Ok(())
        } else {
            Err(tenure_lost())
        }
    }

    /// Whether `tenure` is still the store's current holding of the lease. A refusal of the proof is
    /// read as no.
    async fn current(&self, tenure: &Rc<Tenure>) -> bool {
        if self.check_tenure(tenure).is_err() {
            return false;
        }
        with_ownership(&*self.opts.leases, &tenure.held.lease(), async || Ok(()))
            .await
            .is_ok()
    }

    /// Run `commit` only while `tenure` is the current holding, under the lease store's exclusion
    /// from the proof until `commit` settles: a durable write inside it lands while the tenure is
    /// proven current, and no takeover can come between the proof and the write.
    async fn under_tenure<T>(&self, tenure: &Rc<Tenure>, commit: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        self.check_tenure(tenure)?;
        let committed = with_ownership(&*self.opts.leases, &tenure.held.lease(), commit).await;
        committed.map_err(|error| {
            if error.is(ErrorCode::RunLeased) {
                tenure_lost()
            } else {
                error
            }
        })
    }

    fn guard(self: &Rc<Self>, tenure: &Rc<Tenure>) -> InboxGuard {
        let (poller, tenure) = (self.clone(), tenure.clone());
        Rc::new(move || {
            let checked = poller.check_tenure(&tenure);
            Box::pin(async move { checked })
        })
    }

    /// The journal as `tenure` writes it.
    fn journal_of(self: &Rc<Self>, tenure: &Rc<Tenure>) -> TenureJournal {
        TenureJournal {
            poller: self.clone(),
            tenure: tenure.clone(),
        }
    }

    /// The journal fence for `repository_id` in this tenure, taken only while the tenure is current.
    /// Taken once per tenure: a scan and a cursor write that ask together share one acquisition, so
    /// neither replaces the other's fence. A failed acquisition is forgotten, to be tried again.
    fn fence(self: &Rc<Self>, tenure: &Rc<Tenure>, repository_id: i64) -> Promise<Result<InboxFence>> {
        if let Some(known) = tenure.fences.borrow().get(&repository_id) {
            return known.clone();
        }
        let (journal, guard) = (self.journal_of(tenure), self.guard(tenure));
        let holder = self.opts.holder.clone();
        let fences = tenure.fences.clone();
        let taken = Promise::spawn(async move {
            let taken = journal.acquire_fence(repository_id, &holder, Some(guard)).await;
            // Whatever is under this key is this acquisition: a tenure that ended took them all out
            // and starts no other.
            if taken.is_err() {
                fences.borrow_mut().remove(&repository_id);
            }
            taken
        });
        tenure.fences.borrow_mut().insert(repository_id, taken.clone());
        taken
    }

    async fn advance_cursor(self: &Rc<Self>, repository_id: i64, consumer: &str, seq: i64) -> Result<()> {
        let tenure = self.tenure.borrow().clone();
        let tenure = tenure.filter(|_| !self.closed.get()).ok_or_else(tenure_lost)?;
        let options = IntakeWriteOptions {
            fence: Some(self.fence(&tenure, repository_id).await?),
            guard: Some(self.guard(&tenure)),
            ..IntakeWriteOptions::default()
        };
        let journal = self.journal_of(&tenure);
        journal.advance(repository_id, consumer, seq, options).await
    }

    async fn scan(self: &Rc<Self>, source: &IntakeSource, tenure: &Rc<Tenure>) -> std::result::Result<(), Lost> {
        let id = &source.binding_id;
        let at = (self.opts.now)();
        self.record(
            id,
            |record| record.last_scan_at = Some(iso_from_ms(at)),
            || SourceRecord {
                repository_id: source.repository_id,
                state: match source.state {
                    FeedbackBindingState::Enrolling => IntakeHealthState::Enrolling,
                    _ => IntakeHealthState::Ok,
                },
                reason: None,
                error_kind: None,
                last_scan_at: None,
                last_complete_at: None,
                next_at: 0,
                failures: 0,
                counts: None,
                saturated: None,
            },
        );
        let unavailable = || Failure::blocked(FeedbackReasonCode::SourceSecretUnavailable);
        let Ok(resolved) = (self.opts.token)(source.clone()).await else {
            if !self.current(tenure).await {
                return Err(Lost);
            }
            self.fail(id, at, unavailable(), None);
            return Ok(());
        };
        // A refusal at any request: remembered, so the scan's failure is read as a blocked source.
        let refused = Rc::new(Cell::new(false));
        let seen = refused.clone();
        let token: GitHubToken = Rc::new(move |usage| {
            let (reading, seen) = (resolved(usage), seen.clone());
            Box::pin(async move {
                let token = reading.await;
                if token.is_err() {
                    seen.set(true);
                }
                token
            })
        });
        let Err(error) = self.scan_with(source, tenure, token, at).await else {
            return Ok(());
        };
        if is_tenure_lost(&error) || is_fenced_out(&error) || !self.current(tenure).await {
            return Err(Lost);
        }
        if refused.get() {
            self.fail(id, at, unavailable(), None);
            return Ok(());
        }
        if let Some(logger) = &self.opts.logger {
            let fields = json!({
                "bindingId": source.binding_id,
                "repositoryId": source.repository_id,
                "error": error.message(),
            });
            logger.warn("feedback intake scan failed", fields);
        }
        self.fail(id, at, Failure::backoff(IntakeErrorKind::Internal), None);
        Ok(())
    }

    async fn scan_with(
        self: &Rc<Self>,
        source: &IntakeSource,
        tenure: &Rc<Tenure>,
        token: GitHubToken,
        at: i64,
    ) -> Result<()> {
        let id = &source.binding_id;
        let fence = self.fence(tenure, source.repository_id).await?;
        let reader = (self.opts.reader)(source, token, self.etags_of(source))?;
        let (journal, route) = (self.journal_of(tenure), (self.opts.route)(source));
        let deps = ReconcileDeps {
            reader: &*reader,
            journal: &journal,
            payloads: &*self.opts.payloads,
            route: &route,
        };
        let binding = ReconcileBinding {
            binding_id: source.binding_id.clone(),
            repository_id: source.repository_id,
            repository_name: source.repository_name.clone(),
            reviewer_ids: source.reviewer_ids.iter().copied().collect(),
        };
        let options = ReconcileOptions {
            fence: Some(fence),
            guard: Some(self.guard(tenure)),
            signal: Some(AbortSignal::any([&self.abort.signal(), &tenure.abort.signal()])),
            now: Some(self.opts.now.clone()),
            limits: self.opts.limits,
            issue_comments: self.opts.issue_comments,
        };
        let sources = &self.opts.sources;
        if source.state == FeedbackBindingState::Enrolling {
            match baseline_repository(deps, &binding, &options).await? {
                BaselineOutcome::Complete { baseline, counts } => {
                    self.under_tenure(tenure, async || sources.enable(source, &baseline).await)
                        .await?;
                    self.succeed(id, at, counts);
                }
                BaselineOutcome::Unfinished(scan) => self.unfinished(tenure, source, at, scan).await?,
            }
            return Ok(());
        }
        match reconcile_repository(deps, &binding, &options).await? {
            ReconcileOutcome::Complete { counts, .. } => self.succeed(id, at, counts),
            // Enabled, but the journal holds no baseline: everything would look new. Fail closed.
            ReconcileOutcome::Enrolling => {
                let reason = FeedbackReasonCode::BaselineIncomplete;
                self.suspend(tenure, source, at, reason).await?;
            }
            ReconcileOutcome::Unfinished(scan) => self.unfinished(tenure, source, at, scan).await?,
        }
        Ok(())
    }

    async fn suspend(
        &self,
        tenure: &Rc<Tenure>,
        source: &IntakeSource,
        at: i64,
        reason: FeedbackReasonCode,
    ) -> Result<()> {
        let sources = &self.opts.sources;
        self.under_tenure(tenure, async || sources.suspend(source, reason).await)
            .await?;
        self.fail(&source.binding_id, at, Failure::blocked(reason), None);
        Ok(())
    }

    async fn unfinished(
        &self,
        tenure: &Rc<Tenure>,
        source: &IntakeSource,
        at: i64,
        outcome: UnfinishedScan,
    ) -> Result<()> {
        let id = &source.binding_id;
        let PartialScan {
            counts,
            saturated,
            error,
        } = match outcome {
            UnfinishedScan::Partial(partial) => partial,
            UnfinishedScan::Mismatch { counts } => {
                self.update(id, |record| record.counts = Some(counts));
                let reason = FeedbackReasonCode::RepositoryMismatch;
                return self.suspend(tenure, source, at, reason).await;
            }
        };
        self.update(id, |record| record.counts = Some(counts));
        let Some(error) = error else {
            // Over a bound: visible, and read again at the next interval.
            let next_at = at + self.jittered(self.opts.timings.interval_ms);
            let (state, reason) = match source.state {
                FeedbackBindingState::Enrolling => {
                    (IntakeHealthState::Enrolling, FeedbackReasonCode::BaselineIncomplete)
                }
                _ => (IntakeHealthState::Saturated, FeedbackReasonCode::ScanSaturated),
            };
            self.update(id, |record| {
                record.error_kind = None;
                record.failures = 0;
                record.state = state;
                record.reason = Some(reason);
                record.saturated = Some(saturated);
                record.next_at = next_at;
            });
            return Ok(());
        };
        let kind = IntakeErrorKind::GitHub(error.kind);
        let failure = match error.kind {
            GitHubErrorKind::Unauthorized | GitHubErrorKind::Forbidden => Failure {
                error_kind: Some(kind),
                ..Failure::blocked(FeedbackReasonCode::SourceSecretUnavailable)
            },
            _ => Failure::backoff(kind),
        };
        let retry_at = error.retry_at().filter(|_| error.kind == GitHubErrorKind::RateLimited);
        self.fail(id, at, failure, retry_at);
        Ok(())
    }

    /// Change a source's record, which `new` starts when there is none.
    fn record(&self, id: &str, change: impl FnOnce(&mut SourceRecord), new: impl FnOnce() -> SourceRecord) {
        change(self.records.borrow_mut().entry(id.to_owned()).or_insert_with(new));
    }

    /// Change the record of a source that is being scanned.
    fn update(&self, id: &str, change: impl FnOnce(&mut SourceRecord)) {
        if let Some(record) = self.records.borrow_mut().get_mut(id) {
            change(record);
        }
    }

    fn succeed(&self, id: &str, at: i64, counts: ReconcileCounts) {
        let next_at = at + self.jittered(self.opts.timings.interval_ms);
        self.update(id, |record| {
            record.state = IntakeHealthState::Ok;
            record.reason = None;
            record.error_kind = None;
            record.saturated = None;
            record.failures = 0;
            record.counts = Some(counts);
            record.last_complete_at = Some(iso_from_ms(at));
            record.next_at = next_at;
        });
    }

    fn fail(&self, id: &str, at: i64, what: Failure, retry_at: Option<i64>) {
        let IntakePollTimings {
            interval_ms,
            max_backoff_ms,
            ..
        } = self.opts.timings;
        self.update(id, |record| {
            record.failures += 1;
            record.state = what.state;
            record.reason = what.reason;
            record.error_kind = what.error_kind;
            record.saturated = None;
            // 2^30 intervals is far beyond any bound.
            let doubled = interval_ms.saturating_mul(1 << (record.failures - 1).min(30));
            // The provider's guidance, but never sooner than one interval.
            record.next_at = match retry_at {
                Some(retry_at) => retry_at.max(at + interval_ms),
                None => at + self.jittered(doubled.min(max_backoff_ms)),
            };
        });
    }

    fn etags_of(&self, source: &IntakeSource) -> Rc<dyn GitHubEtagCache> {
        let mut etags = self.etags.borrow_mut();
        let cache = etags.entry(source.binding_id.clone());
        cache.or_insert_with(|| Rc::new(MemoryEtagCache::default())).clone()
    }
}

/// Whether the journal refused this writer's fence: another tenure took a newer one.
fn is_fenced_out(error: &OrreryError) -> bool {
    let reason = error.detail("reason").and_then(|reason| reason.as_str());
    error.is(ErrorCode::RevisionStale) && reason.is_some_and(|reason| reason.starts_with("fence-"))
}

/// The journal as one tenure writes it: each write inside `under_tenure`, so it is proven and made
/// durable under one exclusion. Reads go straight through; they take no lock.
struct TenureJournal {
    poller: Rc<Poller>,
    tenure: Rc<Tenure>,
}

impl TenureJournal {
    async fn under<T>(&self, write: impl AsyncFnOnce(&dyn IntakeJournal) -> Result<T>) -> Result<T> {
        let journal = &*self.poller.opts.journal;
        self.poller
            .under_tenure(&self.tenure, async || write(journal).await)
            .await
    }

    fn read(&self) -> &dyn IntakeJournal {
        &*self.poller.opts.journal
    }
}

#[async_trait(?Send)]
impl IntakeJournal for TenureJournal {
    async fn observe(&self, observation: IntakeObservation, options: IntakeWriteOptions) -> Result<IntakeObserved> {
        self.under(async |journal| journal.observe(observation, options).await)
            .await
    }

    async fn tombstone(&self, target: IntakeTombstone, options: IntakeWriteOptions) -> Result<Option<IntakeObserved>> {
        self.under(async |journal| journal.tombstone(target, options).await)
            .await
    }

    async fn events(&self, repository_id: i64, query: IntakeQuery) -> Result<Vec<IntakeEntry>> {
        self.read().events(repository_id, query).await
    }

    async fn pending(&self, repository_id: i64, consumer: &str, limit: Option<i64>) -> Result<Vec<IntakeEntry>> {
        self.read().pending(repository_id, consumer, limit).await
    }

    async fn advance(&self, repository_id: i64, consumer: &str, seq: i64, options: IntakeWriteOptions) -> Result<()> {
        self.under(async |journal| journal.advance(repository_id, consumer, seq, options).await)
            .await
    }

    async fn history(
        &self,
        repository_id: i64,
        kind: FeedbackEventKind,
        native_id: i64,
        binding_id: Option<&str>,
    ) -> Result<Vec<FeedbackEvent>> {
        self.read().history(repository_id, kind, native_id, binding_id).await
    }

    async fn checkpoint(&self, repository_id: i64) -> Result<Option<IntakeCheckpoint>> {
        self.read().checkpoint(repository_id).await
    }

    async fn write_checkpoint(
        &self,
        scan: IntakeScan,
        expected_generation: i64,
        options: IntakeWriteOptions,
    ) -> Result<IntakeCheckpoint> {
        self.under(async |journal| journal.write_checkpoint(scan, expected_generation, options).await)
            .await
    }

    async fn baseline(&self, repository_id: i64, binding_id: &str) -> Result<Option<IntakeBaselineView>> {
        self.read().baseline(repository_id, binding_id).await
    }

    async fn write_baseline(&self, baseline: IntakeBaseline, options: IntakeWriteOptions) -> Result<IntakeBaselined> {
        self.under(async |journal| journal.write_baseline(baseline, options).await)
            .await
    }

    async fn adopt(&self, target: IntakeAdoption, options: IntakeWriteOptions) -> Result<bool> {
        self.under(async |journal| journal.adopt(target, options).await).await
    }

    async fn acquire_fence(&self, repository_id: i64, holder: &str, guard: Option<InboxGuard>) -> Result<InboxFence> {
        self.under(async |journal| journal.acquire_fence(repository_id, holder, guard).await)
            .await
    }

    async fn state(&self, repository_id: i64) -> Result<IntakeState> {
        self.read().state(repository_id).await
    }

    async fn sources(&self) -> Result<Vec<i64>> {
        self.read().sources().await
    }
}

#[cfg(test)]
mod tests;
