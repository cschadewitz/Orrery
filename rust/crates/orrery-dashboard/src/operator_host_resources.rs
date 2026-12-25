//! Explicitly mounted, bounded telemetry projection, from packages/daemon/src/operator-host-resources.ts.
//! It never constructs a collector or scans runs.

#[cfg(test)]
#[path = "operator_host_resources_test.rs"]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, Promise, Result, caught, iso_from_ms};
use serde::Deserialize;
use serde_json::Value;

use orrery_auth::errors::{auth_forbidden, auth_required};
use orrery_auth::principal::{Permission, Principal, PrincipalKind, holds};
use orrery_protocol::host_resources::{
    HOST_RESOURCE_LIMITS, HostResourceSnapshot, ResourceCompletion, ResourceMetric, ResourceReason,
    ResourceSnapshotConnection, ResourceSnapshotProvenance, ResourceSource, WorkstreamScope, WorkstreamSummary,
    advance_resource_snapshot, compose_resource_snapshot, parse_workstream_summary,
    valid_operator_host_resources_result,
};
use orrery_protocol::{ProtocolFault, ProtocolOnlyErrorCode};

/// What a source answers. The text of a failure never leaves this module.
pub type SourceResult<T> = Result<T>;

#[async_trait(?Send)]
pub trait AuthorizedWorkstreamProjection {
    /// Only authorized IDs; enumeration cost/completeness must not depend on hidden work.
    fn run_ids(&self) -> Vec<String>;
    /// #495 summary over exactly these IDs, including parked work, encoded as bounded JSON.
    async fn read(&self, signal: &AbortSignal) -> SourceResult<String>;
    /// Verify the index/lineage/coverage revision without a fallback scan.
    async fn current(&self, signal: &AbortSignal) -> SourceResult<bool>;
    /// Synchronous publication fence: unchanged ownership, root visibility, lineage and full index
    /// coverage. The provider must invalidate it atomically with every relevant authority/index
    /// mutation. It covers this entire run set and summary, including checks completed before later
    /// awaits.
    fn publishable(&self) -> SourceResult<bool>;
}

#[async_trait(?Send)]
pub trait WorkstreamSource {
    async fn workstreams(
        &self,
        principal: &Principal,
        signal: &AbortSignal,
    ) -> SourceResult<Rc<dyn AuthorizedWorkstreamProjection>>;
}

#[async_trait(?Send)]
pub trait HostResourceReadSource {
    /// Bounded JSON from #495. No caller host/path/refresh selectors or background work.
    async fn snapshot(&self, signal: &AbortSignal) -> SourceResult<String>;
    /// Trusted authorized index + shared summary seam; absent until that integration exists.
    fn workstream_source(&self) -> Option<&dyn WorkstreamSource> {
        None
    }
}

#[async_trait(?Send)]
pub trait HostResourceReadAccess {
    /// Synchronous current check of the original verified credential; never a process owner.
    fn current(&self) -> Result<Rc<Principal>>;
    async fn allows_run(&self, principal: &Principal, run_id: &str) -> Result<bool>;
}

/// Checks a result again just before it is written out: dispatcher and authorization wrappers have
/// their own awaits after the read answered. What `resourceResponseForPublication` calls.
pub type PublicationFence = Rc<dyn Fn() -> Result<()>>;

/// A result and the fence that lives exactly as long as its response; never a reusable result cache.
#[derive(Clone)]
pub struct Published<T> {
    pub result: T,
    pub fence: PublicationFence,
}

fn invalid() -> OrreryError {
    ProtocolFault::new(
        ProtocolOnlyErrorCode::ProtocolMessage,
        "Invalid or oversized resource observation",
    )
    .into()
}
fn changed() -> OrreryError {
    OrreryError::new(
        ErrorCode::RunState,
        "Resource target or observation changed; discover again",
    )
}
fn unavailable() -> OrreryError {
    OrreryError::new(
        ErrorCode::NotSupported,
        "Resource observation is unavailable; retry later",
    )
}

/// Everything a change of which makes the caller another one.
fn signature(principal: &Principal) -> String {
    let mut permissions: Vec<&str> = principal.permissions.iter().map(|held| held.as_str()).collect();
    permissions.sort_unstable();
    orrery_js::json::stringify(&(&principal.id, &principal.credential_id, &principal.scope, permissions))
}

/// Bound bytes before parsing; providers must also bound allocation before producing the string.
fn decode(raw: &str) -> Result<Value> {
    if raw.len() as i64 > HOST_RESOURCE_LIMITS.snapshot_bytes {
        return Err(invalid());
    }
    orrery_js::json::parse(raw).map_err(|_| invalid())
}

/// `operator.hostResources` answers for one daemon of one workspace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperatorTarget {
    pub workspace_id: String,
    pub instance_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperatorHostResourcesParams {
    target: OperatorTarget,
}

impl OperatorHostResourcesParams {
    fn parse(raw: Value) -> Option<Self> {
        let params: Self = orrery_js::json::from_value(raw).ok()?;
        let OperatorTarget {
            workspace_id,
            instance_id,
        } = &params.target;
        let valid = orrery_protocol::host_resources::is_uuid(workspace_id)
            && orrery_protocol::host_resources::is_uuid(instance_id);
        valid.then_some(params)
    }
}

/// The clocks a read is timed by, in milliseconds: `performance.now()` and `Date.now()`.
pub type ReadClock = Rc<dyn Fn() -> f64>;

/// One instance per daemon mount; deadlines retain unresolved source slots. No result cache.
pub struct HostResourceReadModel(Rc<Model>);

struct Model {
    target: OperatorTarget,
    source: Rc<dyn HostResourceReadSource>,
    now: ReadClock,
    wall_now: ReadClock,
    busy: Cell<bool>,
    last_start: Cell<f64>,
    previous: RefCell<Option<ResourceSnapshotProvenance>>,
}

/// The caller of one read, checked against who they were when it started.
struct Caller {
    access: Rc<dyn HostResourceReadAccess>,
    original: String,
}

impl Caller {
    fn check(&self) -> Result<Rc<Principal>> {
        let latest = self.access.current()?;
        if latest.kind != PrincipalKind::Credential
            || signature(&latest) != self.original
            || !holds(&latest, Permission::HostTelemetryRead)
        {
            return Err(auth_forbidden());
        }
        Ok(latest)
    }

    /// Check after successful and failed awaits; do not leak a provider's diagnostic text.
    async fn read_source<T>(&self, signal: &AbortSignal, read: impl Future<Output = SourceResult<T>>) -> Result<T> {
        self.check()?;
        if signal.aborted() {
            return Err(unavailable());
        }
        let value = read.await;
        self.check()?;
        let value = value.map_err(|_| unavailable())?;
        if signal.aborted() {
            return Err(unavailable());
        }
        Ok(value)
    }

    async fn check_runs(&self, signal: &AbortSignal, run_ids: &[String]) -> Result<()> {
        for id in run_ids {
            let allowed = async { self.access.allows_run(&*self.check()?, id).await };
            if !self.read_source(signal, allowed).await? {
                return Err(auth_forbidden());
            }
        }
        self.check()?;
        Ok(())
    }
}

/// What one read gathered, before it is composed and published.
#[derive(Clone)]
struct Publication {
    snapshot: HostResourceSnapshot,
    summary: WorkstreamSummary,
    projection: Option<Rc<dyn AuthorizedWorkstreamProjection>>,
    provenance: ResourceSnapshotProvenance,
    host_received: f64,
    summary_received: f64,
    wall_received: f64,
}

impl HostResourceReadModel {
    pub fn new(target: OperatorTarget, source: Rc<dyn HostResourceReadSource>) -> Self {
        let started = Instant::now();
        Self::with_clocks(
            target,
            source,
            Rc::new(move || started.elapsed().as_secs_f64() * 1000.0),
            Rc::new(|| orrery_js::date::now() as f64),
        )
    }

    pub fn with_clocks(
        target: OperatorTarget,
        source: Rc<dyn HostResourceReadSource>,
        now: ReadClock,
        wall_now: ReadClock,
    ) -> Self {
        HostResourceReadModel(Rc::new(Model {
            target,
            source,
            now,
            wall_now,
            busy: Cell::new(false),
            last_start: Cell::new(f64::NEG_INFINITY),
            previous: RefCell::default(),
        }))
    }

    pub async fn read(
        &self,
        raw: Value,
        access: Rc<dyn HostResourceReadAccess>,
    ) -> Result<Published<HostResourceSnapshot>> {
        let model = &self.0;
        let principal = access.current()?;
        if principal.kind != PrincipalKind::Credential || principal.credential_id.as_ref().is_none_or(String::is_empty)
        {
            return Err(auth_required());
        }
        if !holds(&principal, Permission::HostTelemetryRead) {
            return Err(auth_forbidden());
        }
        let caller = Rc::new(Caller {
            access,
            original: signature(&principal),
        });
        let Some(params) = OperatorHostResourcesParams::parse(raw) else {
            let message = "Invalid resource read parameters";
            return Err(ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, message).into());
        };
        if params.target != model.target {
            return Err(changed());
        }
        let started = (model.now)();
        if !started.is_finite()
            || model.busy.get()
            || started - model.last_start.get() < HOST_RESOURCE_LIMITS.refresh_ms as f64
        {
            return Err(unavailable());
        }
        model.busy.set(true);
        model.last_start.set(started);
        let abort = AbortController::new();
        // It keeps the busy slot until it settles, however long after the deadline.
        let operation = Promise::spawn({
            let (model, caller, signal) = (model.clone(), caller.clone(), abort.signal());
            async move {
                let gathered = caught(model.gather(&caller, &signal)).await;
                model.busy.set(false);
                gathered
            }
        });
        let deadline = Duration::from_millis(HOST_RESOURCE_LIMITS.collection_timeout_ms as u64);
        let publication = match tokio::time::timeout(deadline, operation).await {
            Ok(gathered) => gathered,
            Err(_) => {
                abort.abort_default();
                Err(unavailable())
            }
        };
        let published = publication.and_then(|publication| model.publish(&caller, publication));
        caller.check()?;
        published
    }
}

impl Model {
    async fn gather(&self, caller: &Caller, signal: &AbortSignal) -> Result<Publication> {
        let host = caller.read_source(signal, self.source.snapshot(signal)).await?;
        let snapshot = HostResourceSnapshot::parse(&decode(&host)?).map_err(|_| invalid())?;
        let host_received = (self.now)();
        let wall_received = (self.wall_now)();
        if snapshot.daemon_instance_id != self.target.instance_id {
            return Err(changed());
        }
        let connection = ResourceSnapshotConnection {
            expected_daemon_instance_id: &self.target.instance_id,
            request_generation: 0,
            current_generation: 0,
        };
        let provenance = advance_resource_snapshot(self.previous.borrow().as_ref(), &snapshot, &connection);
        let provenance = provenance.ok_or_else(changed)?;
        // Never publish a collector's aggregate counts under a host-only permission.
        let not_authorized = ResourceMetric::PermissionDenied {
            source: ResourceSource::RuntimeOwnership,
            reason: ResourceReason::NotAuthorized,
        };
        let mut summary: WorkstreamSummary = not_authorized.clone();
        let mut projection = None;
        let mut summary_received = host_received;
        let mut run_ids = Vec::new();
        if holds(&*caller.check()?, Permission::RunsRead) {
            summary = ResourceMetric::Unavailable {
                source: ResourceSource::RuntimeOwnership,
                reason: ResourceReason::ScopeUnverified,
            };
            if let Some(workstreams) = self.source.workstream_source() {
                let index = async { workstreams.workstreams(&*caller.check()?, signal).await };
                let index = caller.read_source(signal, index).await?;
                run_ids = index.run_ids();
                if !bounded_run_ids(&run_ids) {
                    return Err(invalid());
                }
                caller.check_runs(signal, &run_ids).await?;
                let read = caller.read_source(signal, index.read(signal)).await?;
                summary = parse_workstream_summary(&decode(&read)?).map_err(|_| invalid())?;
                summary_received = (self.now)();
                if !consistent(&summary, run_ids.len()) {
                    return Err(invalid());
                }
                projection = Some(index);
            }
        }
        // Validate the provider's original host warnings before composition regenerates them.
        let unread = HostResourceSnapshot {
            workstreams: not_authorized,
            ..snapshot.clone()
        };
        validate_result(&unread)?;
        if let Some(index) = &projection {
            if !caller.read_source(signal, index.current(signal)).await? {
                return Err(changed());
            }
            caller.check_runs(signal, &run_ids).await?;
        }
        Ok(Publication {
            snapshot,
            summary,
            projection,
            provenance,
            host_received,
            summary_received,
            wall_received,
        })
    }

    fn publish(&self, caller: &Rc<Caller>, publication: Publication) -> Result<Published<HostResourceSnapshot>> {
        let Publication {
            snapshot,
            summary,
            projection,
            provenance,
            host_received,
            summary_received,
            wall_received,
        } = publication;
        let result = if projection.is_some() {
            let completed = (self.now)();
            let wall_completed = (self.wall_now)();
            if wall_completed < wall_received {
                return Err(invalid());
            }
            let completion = ResourceCompletion {
                collected_at: iso_from_ms(wall_completed as i64),
                host_elapsed_ms: completed - host_received,
                summary_elapsed_ms: completed - summary_received,
            };
            compose_resource_snapshot(&snapshot, &summary, &completion).map_err(|_| invalid())?
        } else {
            HostResourceSnapshot {
                workstreams: summary,
                ..snapshot
            }
        };
        validate_result(&result)?;
        let caller = caller.clone();
        let fence: PublicationFence = Rc::new(move || {
            caller.check()?;
            if let Some(index) = &projection
                && !index.publishable().map_err(|_| unavailable())?
            {
                return Err(changed());
            }
            caller.check()?;
            Ok(())
        });
        // No awaits follow this fence, including the race with the deadline above.
        fence()?;
        // Retain only ordering/provenance evidence; missing boot readings cannot erase a known boot.
        *self.previous.borrow_mut() = Some(provenance);
        Ok(Published { result, fence })
    }
}

fn validate_result(snapshot: &HostResourceSnapshot) -> Result<()> {
    if !valid_operator_host_resources_result(snapshot)
        || orrery_js::json::stringify(snapshot).len() as i64 > HOST_RESOURCE_LIMITS.snapshot_bytes
    {
        return Err(invalid());
    }
    Ok(())
}

fn bounded_run_ids(ids: &[String]) -> bool {
    let mut seen = std::collections::HashSet::new();
    ids.len() as i64 <= HOST_RESOURCE_LIMITS.workstream_records
        && ids
            .iter()
            .all(|id| !id.is_empty() && orrery_js::string::len(id) <= 256 && seen.insert(id))
}

/// Counts a caller may see of the runs it may see, and no more of them than there are.
fn consistent(summary: &WorkstreamSummary, runs: usize) -> bool {
    let runs = runs as i64;
    summary.source() == ResourceSource::RuntimeOwnership
        && summary.value().is_none_or(|counts| {
            let sum = counts
                .executing_runs
                .checked_add(counts.waiting_runs)
                .and_then(|sum| sum.checked_add(counts.blocked_runs))
                .and_then(|sum| sum.checked_add(counts.uncertain_runs));
            counts.scope == WorkstreamScope::CallerVisible
                && counts.active_roots <= runs
                && sum.is_some_and(|sum| sum <= runs)
        })
}
