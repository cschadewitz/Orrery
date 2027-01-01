//! `LeaseStore`: who is allowed to *write* to a resource right now.
//!
//! The event log settles what happened; it cannot settle who gets to decide what happens next. Two
//! interpreters over one run id each reduce the same log, each pick the next node, and each append
//! their own `step.started`/`step.finished`. A lease is the missing arbiter: exactly one holder may
//! drive `run:<runId>` at a time.
//!
//! A lease is held for as long as an interpreter is attached, minutes or hours, most of it spent
//! waiting on an agent, so it carries a `ttlMs` and a `renewedAt` that the holder refreshes (see
//! [`keep_lease`]). A holder that stops refreshing has lapsed, and a lapsed lease may be taken over
//! without an operator in the loop. Lease record mutations serialize under a separate short-lived
//! directory mutex.
//!
//! Liveness has two rules, and a lease needs only one of them to be good:
//!   - the heartbeat: nothing refreshed the lease within `ttlMs`;
//!   - the pid: the holder is on this host and its process is gone (an immediate take-over after a
//!     crash, rather than waiting out the TTL).
//!
//! The pid rule is skipped when the record names another host, since pids do not travel between
//! hosts or pid namespaces (#103). The heartbeat is what covers those holders, so it is never
//! skipped.
//!
//! Mutation and execution writes share a mutex that is never stolen from a live process. On disk
//! sentinel `ttlMs` and `host` values prevent legacy takeover of an upgraded lease; guarded fields
//! retain the real values. All legacy and unreadable records fail closed.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{
    Clock, ErrorCode, Json, JsonObject, OrreryError, Promise, Result, Work, finish, json, node_path, spawn,
    system_clock,
};
use orrery_js::{date, json as js, uri};
use orrery_sys::durable_file::replace_file;
use orrery_sys::file_lock::{Broken, FileLockOptions, HeldLock, break_if_stale, process_alive, with_file_lock};
use orrery_sys::{SysResultExt as _, crypto, fs, os, process};
use tokio::task::AbortHandle;

use crate::files::{ignore_missing, scratch_name};
use crate::generated::Lease;
use crate::queue::Queues;
use crate::schemas::parse as parse_schema;
use crate::store_contracts::MAX_SAFE_INTEGER;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeaseRequest {
    pub resource: String,
    pub holder: String,
    /// How long the lease survives without a heartbeat. Default 60 s.
    pub ttl_ms: Option<i64>,
    pub note: Option<String>,
}

pub const DEFAULT_LEASE_TTL_MS: i64 = 60_000;

#[async_trait(?Send)]
pub trait LeaseStore {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        None
    }

    /// Validate ownership and perform a write under the same exclusion as takeover and release.
    /// [`with_ownership`] gets a value out of the write.
    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()>;
    /// Take `resource`, atomically. Returns the lease that now holds it: ours when it was free,
    /// lapsed, or already ours (refreshed in place), the incumbent otherwise. Callers compare
    /// holders with [`owns_lease`] rather than catching an error: losing a race is an outcome, not
    /// a fault.
    async fn acquire(&self, request: LeaseRequest) -> Result<Lease>;
    /// Refresh `renewedAt`. Returns the refreshed lease, or `None` once it is no longer ours.
    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>>;
    /// Drop the lease, but only while `lease.holder` still holds it.
    async fn release(&self, lease: &Lease) -> Result<()>;
    async fn get(&self, resource: &str) -> Result<Option<Lease>>;
    /// Every lease on file, lapsed ones included; [`lapsed`] tells them apart.
    async fn list(&self) -> Result<Vec<Lease>>;
    /// Take the lease away from its holder. Unlike `release` this does not check who holds it, so
    /// it is the operator's escape hatch and not something a competing writer may call. Returns the
    /// lease that was removed, or `None` when there was none.
    async fn force_release(&self, resource: &str) -> Result<Option<Lease>>;
}

/// `leases.withOwnership(lease, write)`, with what `write` returned.
///
/// The lock goes with this future. A caller that can go away before `write` ends wraps the whole change in
/// `finish`, as the orchestrator does in each of its public methods.
pub async fn with_ownership<T>(
    leases: &dyn LeaseStore,
    lease: &Lease,
    write: impl AsyncFnOnce() -> Result<T>,
) -> Result<T> {
    orrery_base::carry(write, async |write| leases.with_ownership(lease, write).await).await
}

/// True when `lease` is held by `holder`, i.e. the caller may write.
pub fn owns_lease(lease: &Lease, holder: &str) -> bool {
    lease.holder == holder
}

/// Whether `lease` may be taken over without asking anyone: its heartbeat has run out, or its holder
/// was a process on this host and that process is gone. See the header for why the pid rule is
/// skipped for records from another host. `now` is a clock's `now()`.
pub fn lapsed(lease: &Lease, now: i64) -> bool {
    if date::parse(&lease.renewed_at).is_some_and(|beat| now.saturating_sub(beat) >= lease.ttl_ms) {
        return true;
    }
    lease.host == os::hostname() && !process_alive(lease.pid)
}

/// Why a lease could not be taken, in the words an operator needs; used for error details.
pub fn describe_lease(lease: &Lease) -> JsonObject {
    let mut described = JsonObject::from_iter([
        ("resource".to_owned(), json!(lease.resource)),
        ("holder".to_owned(), json!(lease.holder)),
        ("pid".to_owned(), json!(lease.pid)),
        ("host".to_owned(), json!(lease.host)),
        ("renewedAt".to_owned(), json!(lease.renewed_at)),
        ("ttlMs".to_owned(), json!(lease.ttl_ms)),
    ]);
    if let Some(note) = lease.note.as_ref().filter(|note| !note.is_empty()) {
        described.insert("note".to_owned(), json!(note));
    }
    described
}

// ------------------------------------------------------------------ heartbeat

#[derive(Clone, Default)]
pub struct KeepLeaseOptions {
    /// Heartbeat interval. Default `ttlMs / 3`, so two missed beats still leave the lease good.
    pub renew_ms: Option<i64>,
    /// Called once when a renewal finds the lease gone: an operator broke it, or the store was
    /// wiped. The holder must stop writing; the engine cancels the run.
    pub on_lost: Option<Rc<dyn Fn()>>,
    pub clock: Option<Rc<dyn Clock>>,
}

/// A lease that is being renewed. Clones are the same one.
#[derive(Clone)]
pub struct HeldLease(Rc<Keeper>);

struct Keeper {
    store: Rc<dyn LeaseStore>,
    clock: Rc<dyn Clock>,
    renew_ms: i64,
    on_lost: Option<Rc<dyn Fn()>>,
    current: RefCell<Lease>,
    held: Cell<bool>,
    timer: Cell<Option<AbortHandle>>,
    expiry: Cell<Option<AbortHandle>>,
    /// Beats are serialised onto one chain so `release()` can await whatever beat is in flight.
    beating: RefCell<Promise<()>>,
}

/// The longest `setTimeout`.
const MAX_TIMER_MS: i64 = 2_147_483_647;

/// A timer here stands still while a Mac sleeps (`Instant` is `CLOCK_UPTIME_RAW` there), and Node's
/// goes on.
const TIMERS_SLEEP: bool = cfg!(target_os = "macos");

/// How long the keeper goes without a look at the clock. What came due while a Mac slept is done
/// right after it wakes, not when the rest of the timer has passed.
const LOOK_MS: i64 = if TIMERS_SLEEP { 1_000 } else { MAX_TIMER_MS };

fn timer(ms: i64) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_millis(ms.clamp(1, MAX_TIMER_MS).unsigned_abs()))
}

fn clear(timer: &Cell<Option<AbortHandle>>) {
    if let Some(timer) = timer.take() {
        timer.abort();
    }
}

impl Keeper {
    /// When the last confirmed heartbeat runs out. A time that is no time never does.
    fn deadline(&self) -> i64 {
        let current = self.current.borrow();
        date::parse(&current.renewed_at).map_or(i64::MAX, |beat| beat.saturating_add(current.ttl_ms))
    }

    fn lose(&self) {
        if !self.held.replace(false) {
            return;
        }
        clear(&self.timer);
        clear(&self.expiry);
        if let Some(on_lost) = &self.on_lost {
            on_lost();
        }
    }

    fn watch_expiry(self: &Rc<Self>) {
        let keeper = self.clone();
        let watching = spawn(async move {
            loop {
                let ttl_ms = keeper.current.borrow().ttl_ms;
                let left = keeper.deadline().saturating_sub(keeper.clock.now());
                timer(ttl_ms.min(left).min(LOOK_MS)).await;
                if keeper.clock.now() >= keeper.deadline() {
                    keeper.expiry.take();
                    return keeper.lose();
                }
            }
        });
        clear(&self.expiry);
        self.expiry.set(Some(watching.abort_handle()));
    }

    /// Waits until the next beat is due: by the time that the timers saw pass, or by the clock if that
    /// says so first. Never by the clock alone, which can be put back.
    async fn next_beat(&self) {
        let begun = self.clock.now();
        let whole = self.renew_ms.clamp(1, MAX_TIMER_MS);
        let mut left = whole;
        while left > 0 && !(TIMERS_SLEEP && self.clock.now().saturating_sub(begun) >= whole) {
            timer(left.min(LOOK_MS)).await;
            left -= LOOK_MS;
        }
    }

    fn schedule(self: &Rc<Self>) {
        let keeper = self.clone();
        let waiting = spawn(async move {
            keeper.next_beat().await;
            // From here the beat runs to its end, whoever clears the timer.
            keeper.timer.take();
            // Node finds both timers due when it wakes, and the lease is lost before the beat is made.
            if TIMERS_SLEEP && keeper.clock.now() >= keeper.deadline() {
                return keeper.lose();
            }
            let before = keeper.beating.borrow().clone();
            let next = keeper.clone();
            *keeper.beating.borrow_mut() = Promise::spawn(async move {
                before.await;
                next.beat().await;
            });
        });
        self.timer.set(Some(waiting.abort_handle()));
    }

    async fn beat(self: &Rc<Self>) {
        if !self.held.get() {
            return;
        }
        let current = self.current.borrow().clone();
        // A transient store error is not proof the lease is gone; the TTL decides that.
        let next = match self.store.renew(&current).await {
            Ok(next) => next,
            Err(_) => (self.clock.now() < self.deadline()).then_some(current),
        };
        if !self.held.get() {
            return;
        }
        let Some(next) = next else { return self.lose() };
        *self.current.borrow_mut() = next;
        self.watch_expiry();
        self.schedule();
    }
}

impl HeldLease {
    /// The lease as of the last successful heartbeat.
    pub fn lease(&self) -> Lease {
        self.0.current.borrow().clone()
    }

    /// True until a heartbeat found the lease gone.
    pub fn held(&self) -> bool {
        self.0.held.get()
    }

    /// Read after release begins: settlement of every already-scheduled heartbeat, including a
    /// renewal that outlives release's last-confirmed-TTL bound.
    pub fn renewal_settled(&self) -> Promise<()> {
        self.0.beating.borrow().clone()
    }

    /// Stop the heartbeat and drop the lease when possible; bound renewal waits by its last
    /// confirmed TTL. Idempotent.
    pub async fn release(&self) -> Result<()> {
        let keeper = &self.0;
        clear(&keeper.timer);
        clear(&keeper.expiry);
        if !keeper.held.replace(false) {
            return Ok(());
        }
        let keeper = keeper.clone();
        finish(async move {
            // A stalled renewal may own the store's mutation lock. Shutdown must not await it
            // forever or queue a release behind that same stalled lock. Only wait through the last
            // confirmed heartbeat's TTL, then leave the durable lease for safe recovery.
            let deadline = keeper.deadline();
            let remaining = deadline.saturating_sub(keeper.clock.now());
            if remaining <= 0 {
                return Ok(());
            }
            let beating = keeper.beating.borrow().clone();
            let limit = Duration::from_millis(remaining.min(MAX_TIMER_MS).unsigned_abs());
            // Dropping this promise gives up the wait, not the renewal.
            let settled = tokio::time::timeout(limit, beating).await.is_ok();
            if !settled || keeper.clock.now() >= deadline {
                return Ok(());
            }
            let current = keeper.current.borrow().clone();
            keeper.store.release(&current).await
        })
        .await
    }
}

/// Keep renewing a lease we already hold until `release()`. A forgotten keeper cannot hold the
/// process open; a leaked lease lapses on its own, which is the whole point of the TTL.
pub fn keep_lease(store: Rc<dyn LeaseStore>, lease: Lease, options: KeepLeaseOptions) -> HeldLease {
    let keeper = Rc::new(Keeper {
        clock: options.clock.or_else(|| store.clock()).unwrap_or_else(system_clock),
        store,
        renew_ms: options.renew_ms.unwrap_or_else(|| (lease.ttl_ms / 3).max(1)),
        on_lost: options.on_lost,
        current: RefCell::new(lease),
        held: Cell::new(true),
        timer: Cell::default(),
        expiry: Cell::default(),
        beating: RefCell::new(Promise::resolved(())),
    });
    keeper.schedule();
    keeper.watch_expiry();
    HeldLease(keeper)
}

// ------------------------------------------------------------ implementations

#[derive(Clone)]
pub struct InMemoryLeaseStore {
    leases: Rc<RefCell<IndexMap<String, Lease>>>,
    changes: Rc<Queues>,
    clock: Rc<dyn Clock>,
}

impl Default for InMemoryLeaseStore {
    fn default() -> Self {
        Self::new(system_clock())
    }
}

impl InMemoryLeaseStore {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        InMemoryLeaseStore {
            leases: Rc::default(),
            changes: Rc::default(),
            clock,
        }
    }

    fn current(&self, resource: &str) -> Option<Lease> {
        self.leases.borrow().get(resource).cloned()
    }

    fn keep(&self, lease: &Lease) {
        self.leases.borrow_mut().insert(lease.resource.clone(), lease.clone());
    }
}

#[async_trait(?Send)]
impl LeaseStore for InMemoryLeaseStore {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        Some(self.clock.clone())
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.changes
            .run(&lease.resource, async {
                assert_ownership(self.current(&lease.resource).as_ref(), lease, self.clock.now())?;
                write().await
            })
            .await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        self.changes
            .run(&request.resource, async {
                let now = self.clock.now();
                let held = self.current(&request.resource);
                if let Some(held) = &held {
                    assert_same_holder_process(held, &request, now)?;
                    if held.holder != request.holder && !lapsed(held, now) {
                        return Ok(held.clone());
                    }
                }
                let refreshed = held.filter(|held| held.holder == request.holder && !lapsed(held, now));
                let lease = build(&request, &*self.clock, refreshed.as_ref());
                self.keep(&lease);
                Ok(lease)
            })
            .await
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        self.changes
            .run(&lease.resource, async {
                let held = self.current(&lease.resource);
                let Some(held) = held.filter(|held| same_lease(held, lease) && !lapsed(held, self.clock.now())) else {
                    return Ok(None);
                };
                let next = Lease {
                    renewed_at: self.clock.iso_now(),
                    ..held
                };
                self.keep(&next);
                Ok(Some(next))
            })
            .await
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        self.changes
            .run(&lease.resource, async {
                if self
                    .current(&lease.resource)
                    .is_some_and(|held| same_lease(&held, lease))
                {
                    self.leases.borrow_mut().shift_remove(&lease.resource);
                }
                Ok(())
            })
            .await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        Ok(self.current(resource))
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        Ok(self.leases.borrow().values().cloned().collect())
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        self.changes
            .run(resource, async { Ok(self.leases.borrow_mut().shift_remove(resource)) })
            .await
    }
}

/// One file per lease under `<dir>/leases/`. Taking it is the same compare-and-set the claim store
/// uses (write under a private name, `link()` it into place, and let the kernel elect one winner),
/// so the guarantee holds between processes and not merely between the tasks of one orchestrator.
/// Nothing is cached: a lease another process took a millisecond ago has to be visible here.
#[derive(Clone)]
pub struct FileLeaseStore {
    /// `<dir>/leases`
    dir: Rc<str>,
    clock: Rc<dyn Clock>,
    lock_timeout_ms: Option<i64>,
}

impl FileLeaseStore {
    pub fn new(dir: &str, clock: Rc<dyn Clock>) -> Self {
        FileLeaseStore {
            dir: node_path::join(&[dir, "leases"]).into(),
            clock,
            lock_timeout_ms: None,
        }
    }

    /// How long a mutation waits for the cross-process mutex before `STORE_LOCK_TIMEOUT`. Defaults
    /// to the lock's own 60 s.
    #[must_use]
    pub fn with_lock_timeout(mut self, ms: i64) -> Self {
        self.lock_timeout_ms = Some(ms);
        self
    }

    /// Resources are opaque strings; encode them so one can never escape the directory.
    fn file(&self, resource: &str) -> String {
        node_path::join(&[&self.dir, &format!("{}.json", uri::encode_component(resource))])
    }

    async fn exclusive<T>(&self, resource: &str, action: impl AsyncFnOnce() -> Result<T>) -> Result<T> {
        fs::mkdir_all(&*self.dir).await?;
        // A live process may be suspended inside a mutation. Age cannot safely revoke its lock.
        let options = FileLockOptions {
            timeout_ms: self.lock_timeout_ms,
            ..FileLockOptions::default()
        };
        let lock = format!("{}.mutation.lock", self.file(resource));
        with_file_lock(lock, &options, async |_: &HeldLock| action().await).await
    }

    async fn acquire_unlocked(&self, request: &LeaseRequest) -> Result<Lease> {
        let file = self.file(&request.resource);
        loop {
            let held = read(&file).await?;
            if let Some(held) = &held {
                assert_legacy_safe(held)?;
                assert_same_holder_process(held, request, self.clock.now())?;
                // Ours already: refresh in place rather than conflict with ourselves. Writing over
                // our own record is safe precisely because we are the holder.
                if held.holder == request.holder {
                    let refreshed = (!lapsed(held, self.clock.now())).then_some(held);
                    let lease = build(request, &*self.clock, refreshed);
                    overwrite(&file, &lease).await?;
                    return Ok(lease);
                }
            } else {
                let lease = build(request, &*self.clock, None);
                if link_into(&file, &lease).await? {
                    return Ok(lease);
                }
                // Someone linked between our read and our link. That is for the breaker below.
            }
            // Remove a lapsed guarded record while holding the mutation mutex. The legacy-visible
            // sentinels also prevent an older automatic contender from bypassing that mutex.
            let mut refused = None;
            let verdict = break_if_stale(&file, |text, _| {
                self.may_break(&file, text).unwrap_or_else(|error| {
                    refused = Some(error);
                    false
                })
            })
            .await?;
            if let Some(refused) = refused {
                return Err(refused);
            }
            if verdict != Broken::Live {
                continue;
            }
            if let Some(incumbent) = read(&file).await? {
                return Ok(incumbent);
            }
            // Live a moment ago, gone now; try to take it.
        }
    }

    fn may_break(&self, file: &str, text: &str) -> Result<bool> {
        let lease = parse(text).ok_or_else(|| {
            OrreryError::new(
                ErrorCode::RunLeased,
                format!("unreadable lease {file}; refusing takeover"),
            )
        })?;
        assert_legacy_safe(&lease)?;
        Ok(lapsed(&lease, self.clock.now()))
    }

    async fn renew_unlocked(&self, lease: &Lease) -> Result<Option<Lease>> {
        let file = self.file(&lease.resource);
        let Some(held) = read(&file).await? else {
            return Ok(None);
        };
        assert_legacy_safe(&held)?;
        if !same_lease(&held, lease) || lapsed(&held, self.clock.now()) {
            return Ok(None);
        }
        let next = Lease {
            renewed_at: self.clock.iso_now(),
            ..held
        };
        overwrite(&file, &next).await?;
        Ok(Some(next))
    }

    async fn release_unlocked(&self, lease: &Lease) -> Result<()> {
        let file = self.file(&lease.resource);
        let Some(held) = read(&file).await?.filter(|held| same_lease(held, lease)) else {
            return Ok(());
        };
        assert_legacy_safe(&held)?;
        Ok(ignore_missing(fs::unlink(&file).await)?)
    }

    async fn force_release_unlocked(&self, resource: &str) -> Result<Option<Lease>> {
        let file = self.file(resource);
        let held = read(&file).await?;
        if let Some(held) = &held {
            assert_legacy_safe(held)?;
            ignore_missing(fs::unlink(&file).await)?;
        }
        Ok(held)
    }
}

#[async_trait(?Send)]
impl LeaseStore for FileLeaseStore {
    fn clock(&self) -> Option<Rc<dyn Clock>> {
        Some(self.clock.clone())
    }

    async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
        self.exclusive(&lease.resource, async || {
            let current = read(&self.file(&lease.resource)).await?;
            assert_ownership(current.as_ref(), lease, self.clock.now())?;
            write().await
        })
        .await
    }

    async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
        let store = self.clone();
        finish(async move {
            store
                .exclusive(&request.resource, async || store.acquire_unlocked(&request).await)
                .await
        })
        .await
    }

    async fn renew(&self, lease: &Lease) -> Result<Option<Lease>> {
        let (store, lease) = (self.clone(), lease.clone());
        finish(async move {
            store
                .exclusive(&lease.resource, async || store.renew_unlocked(&lease).await)
                .await
        })
        .await
    }

    async fn release(&self, lease: &Lease) -> Result<()> {
        let (store, lease) = (self.clone(), lease.clone());
        finish(async move {
            store
                .exclusive(&lease.resource, async || store.release_unlocked(&lease).await)
                .await
        })
        .await
    }

    async fn get(&self, resource: &str) -> Result<Option<Lease>> {
        read(&self.file(resource)).await
    }

    async fn list(&self) -> Result<Vec<Lease>> {
        let names = fs::readdir(&*self.dir).await.unless("ENOENT")?.unwrap_or_default();
        let mut leases = Vec::new();
        // `.tmp` files are leases still being written; one released between the listing and the read
        // is simply absent.
        for name in names.iter().filter(|name| name.ends_with(".json")) {
            leases.extend(read(&node_path::join(&[&self.dir, name])).await?);
        }
        Ok(leases)
    }

    async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
        let (store, resource) = (self.clone(), resource.to_owned());
        finish(async move {
            store
                .exclusive(&resource, async || store.force_release_unlocked(&resource).await)
                .await
        })
        .await
    }
}

/// True when we created the file; false when someone else got there first.
async fn link_into(file: &str, lease: &Lease) -> Result<bool> {
    let scratch = scratch_name(file)?;
    fs::write_file(&scratch, serialize_lease(lease)).await?;
    let linked = fs::link(&scratch, file).await.unless("EEXIST");
    ignore_missing(fs::unlink(&scratch).await)?;
    Ok(linked?.is_some())
}

/// Replace a lease we hold, atomically, so a concurrent reader never sees a half-written record.
async fn overwrite(file: &str, lease: &Lease) -> Result<()> {
    let scratch = scratch_name(file)?;
    fs::write_file(&scratch, serialize_lease(lease)).await?;
    Ok(replace_file(&scratch, file).await?)
}

async fn read(file: &str) -> Result<Option<Lease>> {
    let Some(text) = fs::read_text(file).await.unless("ENOENT")? else {
        return Ok(None);
    };
    let lease = parse(&text).ok_or_else(|| {
        OrreryError::new(
            ErrorCode::RunLeased,
            format!("unreadable lease {file}; ownership cannot be established safely"),
        )
        .with_details(json!({ "file": file }))
    })?;
    Ok(Some(lease))
}

/// Parsing distinguishes the legacy-visible TTL from the actual guarded TTL. Callers must refuse
/// unreadable records: corrupt bytes do not prove that the writer stopped.
fn parse(text: &str) -> Option<Lease> {
    let raw: Json = js::parse(text).ok()?;
    let lease: Lease = parse_schema(raw).ok()?;
    let positive = 1..=MAX_SAFE_INTEGER;
    if !positive.contains(&lease.ttl_ms) || lease.guarded_ttl_ms.is_some_and(|ttl| !positive.contains(&ttl)) {
        return None;
    }
    Some(Lease {
        host: lease.guarded_host.clone().unwrap_or(lease.host),
        ttl_ms: lease.guarded_ttl_ms.unwrap_or(lease.ttl_ms),
        ..lease
    })
}

/// A new lease for `request`. One that refreshes a live lease of the same holder keeps when that was
/// acquired and which incarnation it is.
fn build(request: &LeaseRequest, clock: &dyn Clock, refreshed: Option<&Lease>) -> Lease {
    let at = clock.iso_now();
    let ttl_ms = request.ttl_ms.unwrap_or(DEFAULT_LEASE_TTL_MS);
    let guarded_id = refreshed.and_then(|held| held.guarded_id.clone());
    Lease {
        resource: request.resource.clone(),
        holder: request.holder.clone(),
        pid: process::pid().into(),
        host: os::hostname(),
        acquired_at: refreshed.map_or_else(|| at.clone(), |held| held.acquired_at.clone()),
        renewed_at: at,
        ttl_ms,
        guarded_ttl_ms: Some(ttl_ms),
        guarded_host: Some(os::hostname()),
        guarded_id: Some(guarded_id.unwrap_or_else(crypto::random_uuid)),
        note: request.note.clone().filter(|note| !note.is_empty()),
    }
}

fn assert_ownership(current: Option<&Lease>, lease: &Lease, now: i64) -> Result<()> {
    if let Some(current) = current {
        assert_legacy_safe(current)?;
        if same_lease(current, lease) && !lapsed(current, now) {
            return Ok(());
        }
    }
    Err(OrreryError::new(
        ErrorCode::RunLeased,
        format!("ownership of {} was lost; refusing obsolete write", lease.resource),
    )
    .with_details(json!({ "resource": lease.resource })))
}

/// Legacy readers see neither an expiring TTL nor a local host eligible for PID recovery.
fn serialize_lease(lease: &Lease) -> String {
    let guarded = Lease {
        host: "\0orrery-guarded-lease".to_owned(),
        guarded_host: Some(lease.host.clone()),
        ttl_ms: MAX_SAFE_INTEGER,
        guarded_ttl_ms: Some(lease.ttl_ms),
        ..lease.clone()
    };
    js::stringify_indent(&guarded, 2)
}

fn assert_legacy_safe(lease: &Lease) -> Result<()> {
    if lease.guarded_ttl_ms.is_some() && lease.guarded_id.is_some() && lease.guarded_host.is_some() {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::RunLeased,
        format!(
            "legacy lease on {} cannot be safely taken over: quiesce all writers before removing the legacy lease record",
            lease.resource
        ),
    )
    .with_details(json!({ "resource": lease.resource, "host": lease.host, "pid": lease.pid })))
}

fn same_lease(a: &Lease, b: &Lease) -> bool {
    a.resource == b.resource && a.holder == b.holder && a.acquired_at == b.acquired_at && a.guarded_id == b.guarded_id
}

fn assert_same_holder_process(lease: &Lease, request: &LeaseRequest, now: i64) -> Result<()> {
    let ours = lease.pid == i64::from(process::pid()) && lease.host == os::hostname();
    if lease.holder != request.holder || lapsed(lease, now) || ours {
        return Ok(());
    }
    Err(OrreryError::new(
        ErrorCode::RunLeased,
        format!("holder {} is already active in another process", request.holder),
    )
    .with_details(json!({ "resource": request.resource, "pid": lease.pid, "host": lease.host })))
}
