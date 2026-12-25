//! The peer sweeper and restart recovery (#375; experimental flag `peer-collaboration`).
//!
//! Time decides three things in a mailbox that nothing else writes down: a message outlives its
//! time to live, a claim passes its deadline unconfirmed, and a released delivery's backoff ends.
//! The service already sweeps a scope before every claim, so correctness never waits on this
//! timer; the sweeper makes the journal (and so the operator's view and `peers.changed`) say so
//! on time, and wakes waiters whose backoff ended.
//!
//! Recovery runs once when the daemon starts, before any run is driven again:
//! - every scope is swept, so a claim a crashed process held lapses (marked as a possible
//!   duplicate: the hand-over may have reached the agent) and expired messages are written;
//! - a participant whose run is finished, or no longer exists, is closed (`run-ended`, or
//!   `cancelled` for a cancelled run), so nothing waits on a mailbox no one will read;
//! - a participant of a run that will be driven again stays registered at its generation: the
//!   resumed step registers again, finds it, and advances it, so the old session's calls are stale.
//!
//! Nothing is reopened, re-admitted or re-sent: the journal is replayed as it is.
//!
//! A scope whose sweep fails (its journal unreadable, say) is left as it is, pending, and tried
//! again after a backoff that doubles up to `retry_max_ms`; it never spins. Its failures are
//! reported on the 1st, 2nd, 4th, 8th... in a row, so a persistent failure cannot flood the log, and
//! the retry state clears on the first sweep that succeeds. Other scopes sweep on their own times.
//! While a retry is scheduled, change notifications for that scope read nothing: the retry is its
//! next read, so a burst of changes can neither read a failing journal again before the deadline
//! nor move it. Notifications for a scope whose read is already under way are coalesced into one
//! more read after it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use indexmap::IndexMap;
use orrery_base::{
    Clock, LocalBoxFuture, OrreryError, Promise, Result, Subscription, Timeout, caught, spawn, system_clock,
};
use orrery_core::peers::{PeerScopeState, PeerService, next_peer_sweep_at, step_run_of};
use orrery_model::{PeerCloseReason, PeerParticipantState, PeerScope};
use orrery_run::orchestrator::PeerRunStatus;
use orrery_store::MailboxJournal;

use crate::service::JournalPeerService;

pub type RunStatusReader = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<PeerRunStatus>>>;

/// An error of the sweeper's own, the scope it is about and its failures in a row.
pub type SweepErrorReport = Rc<dyn Fn(&OrreryError, &str, u32)>;

#[derive(Clone)]
pub struct PeerSweeperOptions {
    pub service: JournalPeerService,
    pub journal: Rc<dyn MailboxJournal>,
    pub clock: Rc<dyn Clock>,
    /// A run's status, for recovery. `None`: recovery closes nothing.
    pub run_status: Option<RunStatusReader>,
    /// The longest the timer sleeps before looking again. Default one minute.
    pub max_sleep_ms: Option<i64>,
    /// Errors never stop the sweeper. A scope's consecutive failures are reported on the 1st, 2nd,
    /// 4th, 8th..., so a persistent failure is bounded.
    pub on_error: Option<SweepErrorReport>,
    /// The first retry after a scope's sweep fails. Default one second; it doubles each time.
    pub retry_base_ms: Option<i64>,
    /// The longest wait between retries of a failing scope. Default `max_sleep_ms`.
    pub retry_max_ms: Option<i64>,
}

impl PeerSweeperOptions {
    pub fn new(service: JournalPeerService, journal: Rc<dyn MailboxJournal>) -> Self {
        PeerSweeperOptions {
            service,
            journal,
            clock: system_clock(),
            run_status: None,
            max_sleep_ms: None,
            on_error: None,
            retry_base_ms: None,
            retry_max_ms: None,
        }
    }

    fn max_sleep_ms(&self) -> i64 {
        self.max_sleep_ms.unwrap_or(60_000)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerRecoveryReport {
    pub scopes: usize,
    /// Events the sweep wrote: expiries and lapsed claims.
    pub swept: usize,
    /// Participants closed because their run is over.
    pub closed: usize,
}

/// A scope whose last sweep failed.
#[derive(Clone, Copy)]
struct Failing {
    /// Failures in a row.
    attempts: u32,
    retry_at: i64,
}

struct Inner {
    options: PeerSweeperOptions,
    timer: RefCell<Option<Timeout>>,
    /// When `timer` runs.
    wake_at: Cell<i64>,
    /// Each scope's next due time, as last read.
    due: RefCell<IndexMap<String, i64>>,
    failing: RefCell<HashMap<String, Failing>>,
    /// Scopes a change notification is reading now, and whether another change came meanwhile.
    refreshing: RefCell<HashMap<String, bool>>,
    changes: RefCell<Option<Subscription>>,
    stopped: Cell<bool>,
    running: RefCell<Promise<()>>,
}

pub struct PeerSweeper(Rc<Inner>);

impl PeerSweeper {
    pub fn new(options: PeerSweeperOptions) -> Self {
        PeerSweeper(Rc::new(Inner {
            options,
            timer: RefCell::default(),
            wake_at: Cell::default(),
            due: RefCell::default(),
            failing: RefCell::default(),
            refreshing: RefCell::default(),
            changes: RefCell::default(),
            stopped: Cell::new(true),
            running: RefCell::new(Promise::resolved(())),
        }))
    }

    /// Recover every scope, then keep sweeping until `stop`.
    pub async fn start(&self) -> Result<PeerRecoveryReport> {
        self.0.stopped.set(false);
        let report = self.recover().await?;
        let this = Rc::downgrade(&self.0);
        let changes = self.0.options.service.on_change(Rc::new(move |change| {
            if let Some(this) = this.upgrade() {
                this.changed(&change.scope_id);
            }
        }));
        *self.0.changes.borrow_mut() = Some(changes);
        self.0.schedule();
        Ok(report)
    }

    pub async fn stop(&self) {
        self.0.stopped.set(true);
        self.0.changes.take();
        self.0.timer.take();
        let running = self.0.running.borrow().clone();
        running.await;
    }

    /// Restart recovery: sweep every scope and close the participants of finished runs.
    pub async fn recover(&self) -> Result<PeerRecoveryReport> {
        self.0.recover().await
    }

    /// Sweep every scope that is due now. Returns the events written.
    pub async fn tick(&self) -> usize {
        self.0.tick().await
    }

    /// Something changed in `scope_id`: read its next due time.
    pub fn changed(&self, scope_id: &str) {
        self.0.changed(scope_id);
    }

    /// How many sweeps of `scope_id` have failed in a row (0 when its last one succeeded).
    pub fn failures(&self, scope_id: &str) -> u32 {
        self.0
            .failing
            .borrow()
            .get(scope_id)
            .map_or(0, |failing| failing.attempts)
    }

    /// When a failing scope's sweep is tried again (`None` when it is not failing).
    pub fn retry_at(&self, scope_id: &str) -> Option<i64> {
        self.0.failing.borrow().get(scope_id).map(|failing| failing.retry_at)
    }
}

impl Inner {
    async fn recover(&self) -> Result<PeerRecoveryReport> {
        let scopes = self.options.journal.list().await?;
        let mut report = PeerRecoveryReport {
            scopes: scopes.len(),
            swept: 0,
            closed: 0,
        };
        for scope_id in scopes {
            if let Err(error) = self.recover_scope(&scope_id, &mut report).await {
                self.failed(&scope_id, &error);
            }
        }
        Ok(report)
    }

    async fn recover_scope(&self, scope_id: &str, report: &mut PeerRecoveryReport) -> Result<()> {
        let PeerSweeperOptions { service, journal, .. } = &self.options;
        report.swept += service.sweep(scope_id).await?;
        let state = journal.state(scope_id).await?;
        report.closed += self.close_finished(scope_id, &state).await?;
        self.failing.borrow_mut().remove(scope_id);
        self.note(scope_id, &*journal.state(scope_id).await?);
        Ok(())
    }

    async fn tick(&self) -> usize {
        let now = self.options.clock.now();
        let due = self.due.borrow().clone();
        let mut written = 0;
        for (scope_id, _) in due.into_iter().filter(|&(_, at)| at <= now) {
            if let Err(error) = caught(self.sweep_scope(&scope_id, &mut written)).await {
                self.failed(&scope_id, &error);
            }
        }
        written
    }

    async fn sweep_scope(&self, scope_id: &str, written: &mut usize) -> Result<()> {
        let PeerSweeperOptions { service, journal, .. } = &self.options;
        *written += service.sweep(scope_id).await?;
        // A backoff that ended writes nothing: its waiters look again.
        service.nudge(scope_id);
        let state = journal.state(scope_id).await?;
        self.failing.borrow_mut().remove(scope_id);
        self.note(scope_id, &state);
        Ok(())
    }

    /// A scope's sweep failed: leave it pending, try again after a bounded backoff, report sparingly.
    fn failed(&self, scope_id: &str, error: &OrreryError) {
        let attempts = self
            .failing
            .borrow()
            .get(scope_id)
            .map_or(0, |failing| failing.attempts)
            + 1;
        let base = self.options.retry_base_ms.unwrap_or(1_000);
        let max = self.options.retry_max_ms.unwrap_or_else(|| self.options.max_sleep_ms());
        let backoff = base.saturating_mul(1 << (attempts - 1).min(30)).min(max);
        let retry_at = self.options.clock.now() + backoff;
        self.failing
            .borrow_mut()
            .insert(scope_id.to_owned(), Failing { attempts, retry_at });
        self.due.borrow_mut().insert(scope_id.to_owned(), retry_at);
        // 1, 2, 4, 8...
        if attempts.is_power_of_two()
            && let Some(report) = &self.options.on_error
        {
            report(error, scope_id, attempts);
        }
    }

    async fn close_finished(&self, scope_id: &str, state: &PeerScopeState) -> Result<usize> {
        let Some(run_status) = &self.options.run_status else {
            return Ok(0);
        };
        let mut closed = 0;
        let mut statuses = HashMap::new();
        for participant in state.participants.values() {
            if participant.state == PeerParticipantState::Closed {
                continue;
            }
            // A principal participant (#1890) has no run of its own: it stays while the scope's root
            // does.
            let root = match &state.scope {
                Some(PeerScope::Run(run)) => Some(run.root_run_id.as_str()),
                Some(PeerScope::Workspace(_)) | None => None,
            };
            let Some(run_id) = step_run_of(participant).or(root) else {
                continue;
            };
            let status = match statuses.get(run_id) {
                Some(&status) => status,
                None => {
                    let status = run_status(run_id.to_owned()).await?;
                    statuses.insert(run_id.to_owned(), status);
                    status
                }
            };
            let reason = match status {
                PeerRunStatus::Live => continue,
                PeerRunStatus::Cancelled => PeerCloseReason::Cancelled,
                PeerRunStatus::Ended | PeerRunStatus::Missing => PeerCloseReason::RunEnded,
            };
            let service = &self.options.service;
            service.close(scope_id, &participant.participant_id, reason).await?;
            closed += 1;
        }
        Ok(closed)
    }

    /// Read the scope's next due time. Deferred while a retry is scheduled (the timer's retry is its
    /// next read, and its deadline stays put), and coalesced while a read is under way.
    fn changed(self: &Rc<Self>, scope_id: &str) {
        if self.stopped.get() || self.failing.borrow().contains_key(scope_id) {
            return;
        }
        if let Some(again) = self.refreshing.borrow_mut().get_mut(scope_id) {
            *again = true;
            return;
        }
        self.refreshing.borrow_mut().insert(scope_id.to_owned(), false);
        let (this, scope_id) = (self.clone(), scope_id.to_owned());
        spawn(async move {
            loop {
                this.refreshing.borrow_mut().insert(scope_id.clone(), false);
                match caught(this.options.journal.state(&scope_id)).await {
                    Ok(state) => this.note(&scope_id, &state),
                    // A retry the timer scheduled while this read was under way already counts the
                    // failure.
                    Err(error) => {
                        if !this.failing.borrow().contains_key(&scope_id) {
                            this.failed(&scope_id, &error);
                        }
                    }
                }
                let again = this.refreshing.borrow().get(&scope_id) == Some(&true);
                if !again || this.stopped.get() || this.failing.borrow().contains_key(&scope_id) {
                    break;
                }
            }
            this.refreshing.borrow_mut().remove(&scope_id);
            this.schedule();
        });
    }

    /// The scope's next due time from its state, never earlier than a pending retry.
    fn note(&self, scope_id: &str, state: &PeerScopeState) {
        let next = next_peer_sweep_at(state, self.options.clock.now());
        let retry = self.failing.borrow().get(scope_id).map(|failing| failing.retry_at);
        let mut due = self.due.borrow_mut();
        match next.max(retry) {
            Some(at) => due.insert(scope_id.to_owned(), at),
            None => due.shift_remove(scope_id),
        };
    }

    fn schedule(self: &Rc<Self>) {
        if self.stopped.get() {
            return;
        }
        let now = self.options.clock.now();
        let latest = now + self.options.max_sleep_ms();
        let earliest = self.due.borrow().values().copied().fold(latest, i64::min);
        if self.timer.borrow().is_some() && self.wake_at.get() <= earliest {
            return;
        }
        self.wake_at.set(earliest);
        let this = Rc::downgrade(self);
        let timer = Timeout::new((earliest - now).max(0) as u64, move || Self::wake(&this));
        *self.timer.borrow_mut() = Some(timer);
    }

    fn wake(this: &Weak<Self>) {
        let Some(this) = this.upgrade() else { return };
        this.timer.take();
        let work = this.clone();
        *this.running.borrow_mut() = Promise::spawn(async move {
            work.tick().await;
            work.schedule();
        });
    }
}
