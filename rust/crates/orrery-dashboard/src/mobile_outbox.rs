//! The attention outbox (#475, protocol 2.123; experimental flag `mobile-companion`): decides which
//! enrolled phones should be alerted, remembers what it alerted, and hands each alert to a
//! [`PushProvider`].
//!
//! **What is alerted.** A reconciler runs when a run changes and on a timer. For each enrollment
//! that is live (not revoked, not expired, its credential live and still holding `mobile.read`)
//! and has a push address, it reads what waits within that enrollment's scope from the same
//! projections the read facade serves `mobile.attention` from, and keeps the items that are
//! pending, in a run the device may read, and due by the desktop's tiers:
//!
//! - a permission ask, at once;
//! - a gate, once it has been pending [`GATE_ALERT_DELAY_MS`];
//! - a failed root run, once, if it failed after the address was registered and within
//!   [`FAILURE_ALERT_WINDOW_MS`].
//!
//! Each due item is an entry keyed `(enrollment id, request id or run id, revision, tier)`, where
//! the revision is when the item opened, so a gate that reopens is a new alert and the same gate
//! is never alerted twice. An entry no longer in that set before it is sent (answered, out of
//! scope, the device revoked) is withdrawn and never sent. One that cannot be sent within
//! [`OUTBOX_ENTRY_TTL_MS`] expires.
//!
//! **Rechecked before it leaves.** After the entries are recorded as `sending`, and so after any
//! earlier device's send in the same pass, everything is read again before the provider is
//! called: the enrollment must still be live with the exact same authority (credential,
//! principal, scope, policy revision, grants) and the exact same address, and each entry must
//! still be due through the device's current principal and not expired. Those reads await the
//! projections and the run authorization, so once they are done the enrollment (revocation,
//! expiry, authority) and the address are checked again, synchronously, with nothing awaited
//! between that check and the provider handoff. What fails is withdrawn or expired, and the count
//! and badge come from that fresh read, never from the plan.
//!
//! **What is sent.** One alert per enrollment per pass, covering every entry still due for it,
//! as one of two fixed templates: `attention-waiting` with the enrollment's current waiting count
//! and a badge of the same number when anything waits on an answer, or `attention-failed`, with no
//! count and a badge of zero, when only a failed run is being announced. Each carries a random hint
//! id. Nothing from an entry is in it. Every alert shares one collapse key, so on the phone a newer
//! alert replaces an older one.
//!
//! **Persist, then send.** The journal (`mobile-outbox.json` in the auth directory, beside the
//! registry; written by the daemon alone, replaced atomically, mode 0600) records an entry as
//! `sending` before the provider is called, and the answer after. A restart before the first
//! write finds nothing and decides again; a restart between the two finds `sending` and sends
//! again, so an alert is delivered at least once, and the shared collapse key makes a repeat
//! replace the first on the phone. It is bounded: a terminal entry is kept only while its item is
//! still due (that is what dedupes it), at most [`OUTBOX_MAX_TRACKED_PER_ENROLLMENT`] due items
//! are tracked per enrollment, and the file holds at most [`OUTBOX_MAX_ENTRIES`] entries.
//!
//! **Providers.** Each address names its push service, APNs or FCM (#1848), and the one
//! configured provider is handed both kinds: the relay sends each to its own service, and a
//! provider that cannot (no key for that service) answers `retry` with `provider-not-configured`,
//! which health reports. There is one journal, one dedupe and one backoff for both.
//!
//! **Provider answers.** `Accepted` ends the entries and records the time, and which service
//! accepted, as the device's last accepted send. `Retry` (a 429, a 5xx, a network failure) keeps
//! them queued and holds the whole enrollment back by [`push_backoff_ms`]. `Expired` (the alert
//! expired before the provider could hand it on) ends the entries it covered as expired and
//! changes nothing else. `Unregistered` deletes the address, only if it is still exactly the
//! registration that was sent to (service, topic, token and registration generation), and ends
//! the entries. When a newer registration of a still-live enrollment replaced that one while the
//! alert was in flight, the entries still unexpired are queued again for the newer address instead,
//! and health is left as it was. The device's push health (`devices.list`) is read from this
//! journal.

#[cfg(test)]
#[path = "mobile_outbox_test.rs"]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_auth::changes::SubscriptionSource;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::devices::{DevicePolicyRecord, DeviceRecord, DeviceRegistry};
use orrery_auth::principal::{MobilePermission, MobilePermissionSet, Principal, ResourceScope, holds_mobile};
use orrery_auth::private_file::{self, write_private_file};
use orrery_base::{Clock, LocalBoxFuture, Promise, Result, Subscription, caught, json};
use orrery_js::date::{self, to_iso_string};
use orrery_js::{buffer, json, string};
use orrery_protocol::{DevicePushHealth, MOBILE_PUSH_COLLAPSE_KEY, MobilePushErrorClass, MobilePushProvider};
use orrery_sys::crypto;

use crate::devices_model::PushHealth;
use crate::generated::mobile_outbox::JOURNAL_SCHEMA;
pub use crate::generated::mobile_outbox::{
    OutboxEntry, OutboxEntryState, OutboxEntryTier, OutboxHealth, OutboxJournal,
};
use crate::mobile_facade::{MobileAttentionProjection, MobileSourceAttention, SourceState};
use crate::push::{
    AttentionTemplate, PushAddress, PushAddressBook, PushAddressRecord, PushProvider, PushSend, PushSendResult,
    push_backoff_ms, push_provider_of, same_push_registration,
};
use crate::timers::{Timer, set_timeout};

pub const MOBILE_OUTBOX_FILE: &str = "mobile-outbox.json";
/// A gate is alerted once it has waited this long.
pub const GATE_ALERT_DELAY_MS: i64 = 60_000;
/// An entry not sent within this long of being queued is dropped, never sent late.
pub const OUTBOX_ENTRY_TTL_MS: i64 = 60 * 60_000;
/// A failed run older than this is not alerted.
pub const FAILURE_ALERT_WINDOW_MS: i64 = 24 * 60 * 60_000;
pub const OUTBOX_MAX_ENTRIES: usize = 2_000;
/// At most this many due items are tracked per enrollment, the longest due first. More than that
/// still counts in the alert's number; they are tracked as the older ones are answered.
pub const OUTBOX_MAX_TRACKED_PER_ENROLLMENT: usize = 100;
/// How often the timer reconciles, for gates coming due and backoffs ending.
pub const OUTBOX_TICK_MS: i64 = 5_000;
/// How long a run change waits for more before it reconciles.
const SETTLE_MS: i64 = 200;

/// The journal as it is on disk. A missing or unreadable file is an empty journal.
pub fn read_outbox_journal(file: &Path) -> OutboxJournal {
    let text = private_file::read(file).ok();
    let journal = text.and_then(|text| json::parse(&text).ok());
    // Losing the journal costs at most a repeat of an alert that is still due; never a send to
    // anyone the registry does not call live.
    journal
        .and_then(|journal| JOURNAL_SCHEMA.read(&journal).ok())
        .unwrap_or_else(|| OutboxJournal {
            entries: Vec::new(),
            health: IndexMap::new(),
        })
}

/// Push health per enrollment, for `devices.list`: the address file and the journal joined.
pub fn read_push_health(address_file: &Path, journal_file: &Path) -> Result<PushHealth> {
    let addresses = PushAddressBook::new(address_file).read()?;
    let journal = read_outbox_journal(journal_file);
    let ids: IndexSet<&String> = addresses.keys().chain(journal.health.keys()).collect();
    let joined = ids.into_iter().map(|id| {
        let mut out = DevicePushHealth::new(addresses.contains_key(id));
        match addresses.get(id).map(address_of) {
            Some(PushAddress::Apns { environment, .. }) => {
                out.provider = Some(MobilePushProvider::Apns);
                out.environment = Some(environment);
            }
            Some(PushAddress::Fcm { .. }) => out.provider = Some(MobilePushProvider::Fcm),
            None => {}
        }
        if let Some(health) = journal.health.get(id) {
            if let Some(at) = filled(&health.last_accepted_at) {
                out.last_accepted_at = Some(at.to_owned());
                out.accepted_by = Some(health.accepted_by.unwrap_or(MobilePushProvider::Apns));
            }
            out.last_error_class = health.last_error_class;
            out.last_error_reason = health.last_error_class.and(health.last_error_reason);
            out.last_error_at = filled(&health.last_error_at).map(str::to_owned);
        }
        (id.clone(), out)
    });
    Ok(joined.collect())
}

/// A string that is there and not empty: what JavaScript calls truthy.
fn filled(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

/// Where a test may stop a pass, as a crash would: the journal is left as it is at that point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutboxBoundary {
    Planned,
    Persisted,
    Sent,
}

/// Whether a principal may read a run.
pub type AllowsRun = Rc<dyn Fn(&Principal, &str) -> LocalBoxFuture<'static, Result<bool>>>;
/// Called at each boundary of a pass; an error ends the pass there, like a crash.
pub type AtBoundary = Rc<dyn Fn(OutboxBoundary) -> LocalBoxFuture<'static, Result<()>>>;

pub struct MobileOutboxOptions {
    /// The journal file.
    pub file: PathBuf,
    pub registry: Rc<DeviceRegistry>,
    pub credentials: Rc<CredentialStore>,
    pub addresses: Rc<PushAddressBook>,
    pub provider: Rc<dyn PushProvider>,
    /// What waits, per principal: the read facade's attention projections.
    pub attention: Vec<Rc<dyn MobileAttentionProjection>>,
    /// Checked on every item before it becomes an entry.
    pub allows_run: AllowsRun,
    /// Run changes, to reconcile soon after one. Without it only the timer reconciles.
    pub changes: Option<Rc<dyn SubscriptionSource>>,
    pub clock: Rc<dyn Clock>,
    /// [`OUTBOX_TICK_MS`] when absent.
    pub tick_ms: Option<i64>,
    /// Test seam.
    pub boundary: Option<AtBoundary>,
    /// Where a failed pass is reported. Never sent anywhere.
    pub log: Option<Rc<dyn Fn(&str)>>,
}

/// What a due item becomes an entry from.
struct Due {
    key: String,
    subject: String,
    revision: String,
    tier: OutboxEntryTier,
    due_at: String,
}

struct Target {
    enrollment_id: String,
    credential_id: String,
    /// The enrollment's authority when this was read: registry record and credential grants.
    authority: Authority,
    address: PushAddressRecord,
    waiting: i64,
    /// By key, the longest due first.
    due: IndexMap<String, Due>,
}

/// An enrollment as it is right before its alert leaves.
enum Recheck {
    Current(Box<Target>),
    /// No longer live with the same authority and address.
    Gone,
    /// The sources cannot be read.
    Unknown,
}

pub struct MobileOutbox {
    opts: MobileOutboxOptions,
    running: RefCell<Option<Promise<Result<()>>>>,
    rerun: Cell<bool>,
    closed: Cell<bool>,
    timer: RefCell<Option<Timer>>,
    settle: RefCell<Option<Timer>>,
    changes: RefCell<Option<Subscription>>,
}

impl MobileOutbox {
    pub fn new(opts: MobileOutboxOptions) -> Rc<Self> {
        Rc::new(MobileOutbox {
            opts,
            running: RefCell::default(),
            rerun: Cell::default(),
            closed: Cell::default(),
            timer: RefCell::default(),
            settle: RefCell::default(),
            changes: RefCell::default(),
        })
    }

    /// Start the timer and listen for run changes.
    pub fn start(self: &Rc<Self>) {
        if self.closed.get() || self.timer.borrow().is_some() {
            return;
        }
        self.tick();
        let Some(changes) = &self.opts.changes else { return };
        let outbox = Rc::downgrade(self);
        let changed = move || {
            let Some(this) = outbox.upgrade() else { return };
            if this.settle.borrow().is_some() || this.closed.get() {
                return;
            }
            let outbox = outbox.clone();
            let settled = move || {
                let Some(this) = outbox.upgrade() else { return };
                this.settle.take();
                this.kick();
            };
            this.settle.replace(Some(set_timeout(settled, SETTLE_MS as f64)));
        };
        let subscription = changes.subscribe(Rc::new(move |_| changed()), None);
        self.changes.replace(Some(subscription));
    }

    /// Reconcile after a tick, and after every one that follows.
    fn tick(self: &Rc<Self>) {
        let outbox = Rc::downgrade(self);
        let due = move || {
            let Some(this) = outbox.upgrade() else { return };
            this.tick();
            this.kick();
        };
        let every = self.opts.tick_ms.unwrap_or(OUTBOX_TICK_MS);
        self.timer.replace(Some(set_timeout(due, every as f64)));
    }

    pub async fn close(&self) {
        self.closed.set(true);
        self.timer.take();
        self.settle.take();
        self.changes.take();
        let running = self.running.borrow().clone();
        if let Some(running) = running {
            // Whoever asked for the pass has its failure.
            let _ = running.await;
        }
    }

    /// The journal as it is now.
    pub fn journal(&self) -> OutboxJournal {
        read_outbox_journal(&self.opts.file)
    }

    /// Reconcile now. One pass at a time: a call while a pass runs asks for one more after it,
    /// and resolves when that one ends. A failed pass gives its error, and leaves the journal as
    /// written.
    pub fn reconcile(self: &Rc<Self>) -> Promise<Result<()>> {
        if let Some(running) = &*self.running.borrow() {
            self.rerun.set(true);
            return running.clone();
        }
        self.rerun.set(false);
        let this = self.clone();
        let running = Promise::spawn(async move {
            let ended = loop {
                let passed = caught(this.pass()).await;
                if passed.is_err() || !this.rerun.replace(false) || this.closed.get() {
                    break passed;
                }
            };
            this.running.take();
            ended
        });
        self.running.replace(Some(running.clone()));
        running
    }

    fn kick(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let pass = self.reconcile();
        let log = self.opts.log.clone();
        orrery_base::spawn(async move {
            if let (Err(error), Some(log)) = (pass.await, log) {
                log(&format!("mobile outbox: a pass failed: {}", error.message()));
            }
        });
    }

    // ---------------------------------------------------------------- one pass

    async fn at_boundary(&self, point: OutboxBoundary) -> Result<()> {
        match &self.opts.boundary {
            Some(boundary) => boundary(point).await,
            None => Ok(()),
        }
    }

    async fn pass(&self) -> Result<()> {
        let at = self.opts.clock.now();
        let iso = to_iso_string(at);
        let mut journal = self.journal();
        let devices = self.opts.registry.read()?.devices;
        let addresses = self.opts.addresses.read()?;

        // 1. What is due, per live enrollment with an address. An enrollment whose sources failed
        //    is `unknown`: its entries are left as they are rather than withdrawn.
        let mut targets: IndexMap<String, Target> = IndexMap::new();
        let mut unknown: HashSet<String> = HashSet::new();
        for device in &devices {
            let Some(address) = addresses.get(&device.enrollment_id) else {
                continue;
            };
            let Some(principal) = self.live(device, at) else {
                continue;
            };
            match self.target(device, &principal, address.clone(), at).await {
                Ok(target) => {
                    targets.insert(device.enrollment_id.clone(), target);
                }
                Err(_) => {
                    unknown.insert(device.enrollment_id.clone());
                }
            }
        }

        // 2. The journal brought to that: open entries withdrawn or expired, new ones queued.
        let is_due = |entry: &OutboxEntry| {
            let target = targets.get(&entry.enrollment_id);
            target.is_some_and(|target| target.due.contains_key(&entry.key))
        };
        let known: HashSet<String> = journal.entries.iter().map(|entry| entry.key.clone()).collect();
        for entry in journal.entries.iter_mut().filter(|entry| is_open(entry)) {
            if is_past(&entry.expires_at, at) {
                end(entry, OutboxEntryState::Expired, &iso);
            } else if !unknown.contains(&entry.enrollment_id) && !is_due(entry) {
                end(entry, OutboxEntryState::Withdrawn, &iso);
            }
        }
        for target in targets.values() {
            for due in target.due.values().filter(|due| !known.contains(&due.key)) {
                journal.entries.push(OutboxEntry::new(
                    due.key.clone(),
                    target.enrollment_id.clone(),
                    due.subject.clone(),
                    due.revision.clone(),
                    due.tier,
                    OutboxEntryState::Queued,
                    iso.clone(),
                    due.due_at.clone(),
                    to_iso_string(at + OUTBOX_ENTRY_TTL_MS),
                    0,
                ));
            }
        }
        let kept = |entry: &OutboxEntry| is_open(entry) || unknown.contains(&entry.enrollment_id) || is_due(entry);
        bound(&mut journal, kept, &devices);

        self.at_boundary(OutboxBoundary::Planned).await?;
        self.write(&journal)?;

        // 3. One alert per enrollment that has entries waiting and is not backing off.
        for planned in targets.values() {
            self.alert(planned, &mut journal, at, &iso).await?;
        }
        Ok(())
    }

    /// Send `planned`'s enrollment what waits in the journal for it, in the pass that began at `at`.
    async fn alert(&self, planned: &Target, journal: &mut OutboxJournal, at: i64, iso: &str) -> Result<()> {
        let id = &planned.enrollment_id;
        // Entries are only changed in place from here on, so their positions hold.
        let group: Vec<usize> = (0..journal.entries.len())
            .filter(|&i| journal.entries[i].enrollment_id == *id && is_open(&journal.entries[i]))
            .collect();
        if group.is_empty() {
            return Ok(());
        }
        let health = journal.health.entry(id.clone());
        let health = health.or_insert_with(|| OutboxHealth::new(0));
        let backoff_until = filled(&health.backoff_until).and_then(date::parse);
        if backoff_until.is_some_and(|until| until > at) {
            return Ok(());
        }
        let hint = buffer::to_base64url(&crypto::random_bytes::<16>());
        for &i in &group {
            let entry = &mut journal.entries[i];
            entry.state = OutboxEntryState::Sending;
            entry.attempts += 1;
            entry.hint = Some(hint.clone());
            entry.last_attempt_at = Some(iso.to_owned());
        }
        self.write(journal)?;
        self.at_boundary(OutboxBoundary::Persisted).await?;

        // Everything once more, right before the alert leaves: the journal write and the sends to
        // earlier devices took time, in which an item may have been answered, moved out of scope or
        // expired, and the enrollment may have been revoked, narrowed or given a new address.
        let read = self.recheck(planned).await?;
        // The reads above awaited the projections and the run authorization, during which the
        // device may have been revoked, expired or given a new address. So the enrollment and the
        // address are checked once more, synchronously, and from here to the provider handoff
        // nothing is awaited: what is checked is what the alert goes to.
        let send_at = self.opts.clock.now();
        let check = match read {
            Recheck::Unknown => {
                // The sources could not be read: send nothing, decide again next pass.
                for &i in &group {
                    let entry = &mut journal.entries[i];
                    entry.state = OutboxEntryState::Queued;
                    entry.attempts -= 1;
                }
                return self.write(journal);
            }
            Recheck::Current(target) if self.confirm(planned, send_at)? => Some(target),
            Recheck::Current(_) | Recheck::Gone => None,
        };
        let mut sending: Vec<usize> = Vec::new();
        for &i in &group {
            let entry = &mut journal.entries[i];
            match &check {
                None => end(entry, OutboxEntryState::Withdrawn, iso),
                Some(_) if is_past(&entry.expires_at, send_at) => end(entry, OutboxEntryState::Expired, iso),
                Some(target) if !target.due.contains_key(&entry.key) => end(entry, OutboxEntryState::Withdrawn, iso),
                Some(_) => sending.push(i),
            }
        }
        // The badge and the count are the current authorized ones, never the planned ones. With
        // nothing waiting on an answer only a failure is announced, and without a count.
        let is_failure = |&i: &usize| journal.entries[i].tier == OutboxEntryTier::Failure;
        let alert = match check {
            Some(target) if !sending.is_empty() && target.waiting > 0 => {
                let waiting = target.waiting;
                Some((target, AttentionTemplate::AttentionWaiting { waiting, hint }, waiting))
            }
            Some(target) if sending.iter().any(is_failure) => {
                Some((target, AttentionTemplate::AttentionFailed { hint }, 0))
            }
            _ => None,
        };
        let expires_at = sending
            .iter()
            .map(|&i| journal.entries[i].expires_at.clone())
            .min_by(|a, b| string::compare(a, b));
        let (Some((target, template, badge)), Some(expires_at)) = (alert, expires_at) else {
            for &i in &sending {
                end(&mut journal.entries[i], OutboxEntryState::Withdrawn, iso);
            }
            return self.write(journal);
        };
        // What was withdrawn or expired here is on disk before the provider sees anything.
        self.write(journal)?;
        let request = PushSend {
            address: address_of(&target.address),
            template,
            badge,
            collapse_key: MOBILE_PUSH_COLLAPSE_KEY.to_owned(),
            expires_at: expires_at.clone(),
        };
        let sent = self.opts.provider.send(&request).await;
        let result = sent.unwrap_or_else(|_| PushSendResult::retry(MobilePushErrorClass::Network, None));
        self.at_boundary(OutboxBoundary::Sent).await?;

        let answered_at = self.opts.clock.now();
        let answered = to_iso_string(answered_at);
        // Whether an unregistered answer was about a registration that has since been replaced. Only
        // the registration this alert went to is removed (service, topic, generation), never a
        // newer one. The address goes first and the journal after: a restart between the two finds
        // the entries `sending`, and the next pass withdraws them (no address) or sends them to the
        // newer registration, never to the one the service rejected.
        let replaced = result == PushSendResult::Unregistered
            && !self.opts.addresses.remove_if_current(id, &target.address).await?
            && self.replaced(&target, answered_at)?;

        for &i in &sending {
            let entry = &mut journal.entries[i];
            let state = match &result {
                PushSendResult::Accepted => OutboxEntryState::Sent,
                PushSendResult::Retry { .. } => OutboxEntryState::Queued,
                // The alert expired before it reached the push service: nothing was sent and nothing
                // failed. The entries whose expiry it carried end as expired; any later one is decided
                // again next pass, under a new hint. The address and the backoff are left as they are.
                PushSendResult::Expired if string::compare(&entry.expires_at, &expires_at).is_le() => {
                    OutboxEntryState::Expired
                }
                PushSendResult::Expired => OutboxEntryState::Queued,
                PushSendResult::Unregistered if !replaced => OutboxEntryState::Unregistered,
                // A newer registration of a still-live enrollment replaced the rejected one while the
                // alert was in flight. The rejection says nothing about it, so the alert is not lost
                // and health is not marked: what is still unexpired is decided again next pass, for the
                // newer address, under a new hint. The backoff is left as it is.
                PushSendResult::Unregistered if is_past(&entry.expires_at, answered_at) => OutboxEntryState::Expired,
                PushSendResult::Unregistered => OutboxEntryState::Queued,
            };
            match state {
                OutboxEntryState::Queued => entry.state = state,
                _ => end(entry, state, iso),
            }
        }
        let health = journal.health.entry(id.clone());
        let health = health.or_insert_with(|| OutboxHealth::new(0));
        match result {
            PushSendResult::Accepted => {
                // The last error stays: health says what last went wrong, and when it last went right.
                health.last_accepted_at = Some(answered);
                // Accepted by this service, which is all it means: not delivered, displayed or seen.
                health.accepted_by = Some(push_provider_of(&request.address));
                health.failures = 0;
                health.backoff_until = None;
            }
            PushSendResult::Retry {
                error_class,
                retry_after_ms,
                reason,
            } => {
                health.failures += 1;
                health.last_error_class = Some(error_class);
                health.last_error_reason = reason;
                health.last_error_at = Some(answered);
                let wait = push_backoff_ms(health.failures, retry_after_ms);
                health.backoff_until = Some(to_iso_string(answered_at + wait as i64));
            }
            PushSendResult::Unregistered if !replaced => {
                health.failures = 0;
                health.backoff_until = None;
                health.last_error_class = Some(MobilePushErrorClass::Unregistered);
                health.last_error_reason = None;
                health.last_error_at = Some(answered);
            }
            PushSendResult::Unregistered | PushSendResult::Expired => {}
        }
        self.write(journal)
    }

    /// The device's principal when it may be alerted now, else `None`.
    fn live(&self, device: &DeviceRecord, at: i64) -> Option<Principal> {
        let expires_at = date::parse(&device.expires_at)?;
        if filled(&device.revoked_at).is_some() || expires_at <= at {
            return None;
        }
        let principal = self.opts.credentials.current(&device.credential_id).ok()?;
        let bound = principal.device.as_ref()?;
        (principal.id == device.principal
            && bound.enrollment_id == device.enrollment_id
            && holds_mobile(&principal, MobilePermission::Read))
        .then_some(principal)
    }

    async fn target(
        &self,
        device: &DeviceRecord,
        principal: &Principal,
        address: PushAddressRecord,
        at: i64,
    ) -> Result<Target> {
        let mut items = Vec::new();
        let mut waiting = 0;
        for projection in &self.opts.attention {
            let read = projection.read(principal).await?;
            items.extend(read.items);
            waiting += read.waiting;
        }
        let mut due = Vec::new();
        for item in &items {
            if let Some(entry) = due_entry(&device.enrollment_id, item, &address, at)
                && (self.opts.allows_run)(principal, &item.run_id).await?
            {
                due.push(entry);
            }
        }
        // Saturation: a stable subset, the longest due first, so the same items stay tracked from
        // one pass to the next and nothing is queued twice.
        due.sort_by(|a, b| {
            string::locale_compare(&a.due_at, &b.due_at).then_with(|| string::locale_compare(&a.key, &b.key))
        });
        due.truncate(OUTBOX_MAX_TRACKED_PER_ENROLLMENT);
        Ok(Target {
            enrollment_id: device.enrollment_id.clone(),
            credential_id: device.credential_id.clone(),
            authority: Authority::of(device, principal),
            address,
            waiting,
            due: due.into_iter().map(|entry| (entry.key.clone(), entry)).collect(),
        })
    }

    /// `planned` read again from current data: the enrollment must still be live with exactly the
    /// same authority (credential, principal, scope, policy revision, grants) and exactly the same
    /// address. The items, the due set and the waiting count are read afresh through the device's
    /// current principal.
    async fn recheck(&self, planned: &Target) -> Result<Recheck> {
        let at = self.opts.clock.now();
        let Some((device, principal, address)) = self.unchanged(planned, at)? else {
            return Ok(Recheck::Gone);
        };
        Ok(match self.target(&device, &principal, address, at).await {
            Ok(target) => Recheck::Current(Box::new(target)),
            Err(_) => Recheck::Unknown,
        })
    }

    /// Whether `planned`'s enrollment is, at `at`, still live with exactly the same authority and
    /// exactly the same address. Synchronous on purpose: it is the last check before the provider
    /// handoff, after every awaited read, so nothing can change between it and the send.
    fn confirm(&self, planned: &Target, at: i64) -> Result<bool> {
        Ok(self.unchanged(planned, at)?.is_some())
    }

    fn unchanged(&self, planned: &Target, at: i64) -> Result<Option<(DeviceRecord, Principal, PushAddressRecord)>> {
        let Some(device) = self.device(&planned.enrollment_id)? else {
            return Ok(None);
        };
        if device.credential_id != planned.credential_id {
            return Ok(None);
        }
        let Some(principal) = self.live(&device, at) else {
            return Ok(None);
        };
        if Authority::of(&device, &principal) != planned.authority {
            return Ok(None);
        }
        let address = self.address(&planned.enrollment_id)?;
        let same = address.filter(|address| same_push_registration(address, &planned.address));
        Ok(same.map(|address| (device, principal, address)))
    }

    /// Whether `sent`'s enrollment is still live and now has another push registration than the one
    /// the alert went to: a newer one that a rejection of the older one says nothing about.
    fn replaced(&self, sent: &Target, at: i64) -> Result<bool> {
        let device = self.device(&sent.enrollment_id)?;
        if !device.is_some_and(|device| self.live(&device, at).is_some()) {
            return Ok(false);
        }
        let address = self.address(&sent.enrollment_id)?;
        Ok(address.is_some_and(|address| !same_push_registration(&address, &sent.address)))
    }

    fn device(&self, enrollment_id: &str) -> Result<Option<DeviceRecord>> {
        let devices = self.opts.registry.read()?.devices;
        Ok(devices.into_iter().find(|device| device.enrollment_id == enrollment_id))
    }

    fn address(&self, enrollment_id: &str) -> Result<Option<PushAddressRecord>> {
        Ok(self.opts.addresses.read()?.shift_remove(enrollment_id))
    }

    fn write(&self, journal: &OutboxJournal) -> Result<()> {
        let journal = JOURNAL_SCHEMA.parse(&json::to_value(journal))?;
        write_private_file(&self.opts.file, &format!("{}\n", json::stringify(&journal)))
    }
}

/// Keep the journal to what dedupes, and to its caps.
fn bound(journal: &mut OutboxJournal, kept: impl Fn(&OutboxEntry) -> bool, devices: &[DeviceRecord]) {
    journal.entries.retain(kept);
    let over = journal.entries.len().saturating_sub(OUTBOX_MAX_ENTRIES);
    if over > 0 {
        // Terminal entries go first, oldest first; then the oldest waiting ones.
        let mut order: Vec<(usize, &OutboxEntry)> = journal.entries.iter().enumerate().collect();
        order.sort_by(|(_, a), (_, b)| {
            let terminal_first = is_open(a).cmp(&is_open(b));
            terminal_first.then_with(|| string::locale_compare(&a.created_at, &b.created_at))
        });
        let drop: HashSet<usize> = order.into_iter().take(over).map(|(i, _)| i).collect();
        let mut i = 0;
        journal.entries.retain(|_| {
            i += 1;
            !drop.contains(&(i - 1))
        });
    }
    let enrolled: HashSet<&str> = devices.iter().map(|device| device.enrollment_id.as_str()).collect();
    journal.health.retain(|id, _| enrolled.contains(id.as_str()));
}

/// What an enrollment may read, as one comparable value: its registry record and its grants.
#[derive(PartialEq)]
struct Authority {
    enrollment_id: String,
    enrolled_principal: String,
    enrolled_credential: String,
    policy_revision: String,
    policy: DevicePolicyRecord,
    enrolled_scope: ResourceScope,
    principal: String,
    credential: Option<String>,
    scope: ResourceScope,
    /// A set: the order the grants were given in is no difference.
    grants: MobilePermissionSet,
}

impl Authority {
    fn of(device: &DeviceRecord, principal: &Principal) -> Self {
        Authority {
            enrollment_id: device.enrollment_id.clone(),
            enrolled_principal: device.principal.clone(),
            enrolled_credential: device.credential_id.clone(),
            policy_revision: device.policy_revision.clone(),
            policy: device.policy.clone(),
            enrolled_scope: device.scope.clone(),
            principal: principal.id.clone(),
            credential: principal.credential_id.clone(),
            scope: principal.scope.clone(),
            grants: principal.mobile_permissions.clone().unwrap_or_default(),
        }
    }
}

/// The address a provider is handed: the record's service, token and topic, nothing else of it.
fn address_of(record: &PushAddressRecord) -> PushAddress {
    match record {
        PushAddressRecord::FcmRecord(record) => PushAddress::Fcm {
            token: record.token.clone(),
            topic: record.topic.clone(),
        },
        PushAddressRecord::ApnsRecord(record) => PushAddress::Apns {
            token: record.token.clone(),
            environment: record.environment,
            topic: record.topic.clone(),
        },
    }
}

fn is_open(entry: &OutboxEntry) -> bool {
    matches!(entry.state, OutboxEntryState::Queued | OutboxEntryState::Sending)
}

/// A time that cannot be read is never past.
fn is_past(time: &str, at: i64) -> bool {
    date::parse(time).is_some_and(|time| time <= at)
}

/// End `entry` in a pass that began at `iso`.
fn end(entry: &mut OutboxEntry, state: OutboxEntryState, iso: &str) {
    entry.state = state;
    entry.ended_at = Some(iso.to_owned());
}

/// The entry an attention item makes now, or `None` when it is not (yet) alerted.
fn due_entry(enrollment_id: &str, item: &MobileSourceAttention, address: &PushAddressRecord, at: i64) -> Option<Due> {
    if item.state != SourceState::Pending {
        return None;
    }
    let tier = match item.source.as_str() {
        "permission" => OutboxEntryTier::Permission,
        "gate" => OutboxEntryTier::Gate,
        "failure" => OutboxEntryTier::Failure,
        _ => return None,
    };
    let opened = date::parse(&item.opened_at)?;
    if tier == OutboxEntryTier::Failure
        && (date::parse(address.registered_at()).is_some_and(|registered| opened < registered)
            || at - opened > FAILURE_ALERT_WINDOW_MS)
    {
        return None;
    }
    let due_at = match tier {
        OutboxEntryTier::Gate => opened + GATE_ALERT_DELAY_MS,
        _ => opened,
    };
    if due_at > at {
        return None;
    }
    let subject = match (tier, &item.request_id) {
        (OutboxEntryTier::Failure, _) => item.run_id.clone(),
        (_, Some(request_id)) => request_id.clone(),
        (_, None) => format!("{}/{}", item.run_id, item.step_run_id.as_deref().unwrap_or_default()),
    };
    let revision = to_iso_string(opened);
    let key = json::stringify(&json!([enrollment_id, subject, revision, tier]));
    Some(Due {
        key: buffer::to_base64url(&crypto::sha256(key.as_bytes())),
        subject,
        revision,
        tier,
        due_at: to_iso_string(due_at),
    })
}
