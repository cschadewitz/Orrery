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

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, JsonObject, Promise, Result, Work};

use crate::pending::Lease;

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
pub async fn with_ownership<T>(
    leases: &dyn LeaseStore,
    lease: &Lease,
    write: impl AsyncFnOnce() -> Result<T>,
) -> Result<T> {
    orrery_base::carry(write, async |write| leases.with_ownership(lease, write).await).await
}

/// True when `lease` is held by `holder`, i.e. the caller may write.
pub fn owns_lease(lease: &Lease, holder: &str) -> bool {
    let _ = (lease, holder);
    todo!("STORE: owns_lease")
}

/// Whether `lease` may be taken over without asking anyone: its heartbeat has run out, or its holder
/// was a process on this host and that process is gone. See the header for why the pid rule is
/// skipped for records from another host. `now` is a clock's `now()`.
pub fn lapsed(lease: &Lease, now: i64) -> bool {
    let _ = (lease, now);
    todo!("STORE: lapsed")
}

/// Why a lease could not be taken, in the words an operator needs; used for error details.
pub fn describe_lease(lease: &Lease) -> JsonObject {
    let _ = lease;
    todo!("STORE: describe_lease")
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
pub struct HeldLease {}

impl HeldLease {
    /// The lease as of the last successful heartbeat.
    pub fn lease(&self) -> Lease {
        todo!("STORE: HeldLease::lease")
    }

    /// True until a heartbeat found the lease gone.
    pub fn held(&self) -> bool {
        todo!("STORE: HeldLease::held")
    }

    /// Read after release begins: settlement of every already-scheduled heartbeat, including a
    /// renewal that outlives release's last-confirmed-TTL bound.
    pub fn renewal_settled(&self) -> Promise<()> {
        todo!("STORE: HeldLease::renewal_settled")
    }

    /// Stop the heartbeat and drop the lease when possible; bound renewal waits by its last
    /// confirmed TTL. Idempotent.
    pub async fn release(&self) -> Result<()> {
        todo!("STORE: HeldLease::release")
    }
}

/// Keep renewing a lease we already hold until `release()`. A forgotten keeper cannot hold the
/// process open; a leaked lease lapses on its own, which is the whole point of the TTL.
pub fn keep_lease(store: Rc<dyn LeaseStore>, lease: Lease, options: KeepLeaseOptions) -> HeldLease {
    let _ = (store, lease, options);
    todo!("STORE: keep_lease")
}
