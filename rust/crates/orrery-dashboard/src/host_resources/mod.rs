//! Bounded, demand-driven advisory observations of the daemon machine, from
//! packages/daemon/src/host-resources/. No transport registration and no background loop.

mod native_io;
mod native_io_worker;
mod node_os;
mod parsers;
mod sources;

#[cfg(test)]
mod collector_os_test;
#[cfg(test)]
mod collector_test;

pub use native_io::{NativeIoCode, NativeIoError, NativeResourceIo, WorkerResourceIo};
pub use parsers::{CpuCounters, SourceError};
pub use sources::{
    CgroupReading, HostResourceSources, NodeHostResourceSources, OsSources, ReadText, Reading, SourceFailure,
    StorageReading, failure_reason, node_host_resource_sources, read_cgroup,
};

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use orrery_base::{AbortSignal, Clock, OrreryError, Promise, Result, SystemClock, caught, iso_from_ms};
use orrery_js::{json, regexp};
use serde::Serialize;

use crate::operator_host_resources::{HostResourceReadSource, SourceResult};
use orrery_protocol::generated::host_resources::{HOST_RESOURCE_SNAPSHOT_SCHEMA, STORAGE_SCHEMA};
use orrery_protocol::host_resources::{
    BackingId, CapacityRelation, HOST_RESOURCE_LIMITS, HostResourceSnapshot, ResourceCapability, ResourceCpu,
    ResourceMetric, ResourcePrecision, ResourceReason, ResourceSource, ResourceStorage, ResourceStorageValue,
    ResourceSwapActivity, StorageBacking, StorageRole, is_uuid, resource_warnings,
};
use parsers::{SwapCounters, available_memory, cpu_counters, swap_counters, swap_memory};

const STORAGE_ROLES: [StorageRole; 3] = [StorageRole::Store, StorageRole::Workspace, StorageRole::Temp];
const SNAPSHOT_BYTES: usize = HOST_RESOURCE_LIMITS.snapshot_bytes as usize;
const SOURCE_BYTES: usize = HOST_RESOURCE_LIMITS.source_bytes as usize;

/// Both clocks a collection is timed by, in milliseconds.
pub trait CollectorClock {
    /// `performance.now()`
    fn monotonic(&self) -> f64;
    /// `Date.now()`
    fn wall(&self) -> f64;
}

struct SystemCollectorClock(Instant);

impl CollectorClock for SystemCollectorClock {
    fn monotonic(&self) -> f64 {
        self.0.elapsed().as_secs_f64() * 1000.0
    }
    fn wall(&self) -> f64 {
        SystemClock.now() as f64
    }
}

pub struct HostResourceCollectorOptions {
    pub daemon_instance_id: String,
    /// Bootstrap-owned paths only; `snapshot` accepts no caller-supplied path.
    pub storage_paths: HashMap<StorageRole, String>,
    pub sources: Rc<dyn HostResourceSources>,
    pub clock: Rc<dyn CollectorClock>,
    pub host_id: String,
}

impl HostResourceCollectorOptions {
    /// The real sources and clocks, and a host id of this collector's own.
    pub fn new(daemon_instance_id: &str, storage_paths: HashMap<StorageRole, String>) -> Result<Self> {
        let paths: Vec<String> = storage_paths.values().cloned().collect();
        let io = WorkerResourceIo::new(&paths).map_err(OrreryError::foreign)?;
        Ok(HostResourceCollectorOptions {
            daemon_instance_id: daemon_instance_id.to_owned(),
            storage_paths,
            sources: Rc::new(node_host_resource_sources(Rc::new(io))),
            clock: Rc::new(SystemCollectorClock(Instant::now())),
            host_id: orrery_sys::crypto::random_uuid(),
        })
    }
}

type Observed<T> = std::result::Result<T, ResourceReason>;

fn unavailable<T>(source: ResourceSource, reason: ResourceReason) -> ResourceMetric<T> {
    match reason {
        ResourceReason::PermissionDenied | ResourceReason::NotAuthorized => {
            ResourceMetric::PermissionDenied { source, reason }
        }
        ResourceReason::UnsupportedPlatform | ResourceReason::UnsupportedSource => {
            ResourceMetric::Unsupported { source, reason }
        }
        _ => ResourceMetric::Unavailable { source, reason },
    }
}

/// What the collector does to a metric whatever it measures.
trait Metric {
    fn invalidate(&mut self, reason: ResourceReason);
    fn grow_older(&mut self, elapsed: f64);
    /// Whether the snapshot's schema takes this metric as its `key`.
    fn fits(&self, key: &str) -> bool;
}

impl<T: Serialize + Clone> Metric for ResourceMetric<T> {
    fn invalidate(&mut self, reason: ResourceReason) {
        *self = unavailable(self.source(), reason);
    }

    fn grow_older(&mut self, elapsed: f64) {
        let (value, observed_at, age_ms, source, precision) = match self {
            ResourceMetric::Available {
                value,
                observed_at,
                age_ms,
                source,
                precision,
            } => (value, observed_at, age_ms, source, precision),
            ResourceMetric::Stale {
                value,
                observed_at,
                age_ms,
                source,
                precision,
                ..
            } => (value, observed_at, age_ms, source, precision),
            _ => return,
        };
        *age_ms += elapsed;
        if *age_ms >= HOST_RESOURCE_LIMITS.expires_after_ms as f64 {
            *self = ResourceMetric::Stale {
                value: value.clone(),
                observed_at: observed_at.clone(),
                age_ms: *age_ms,
                source: *source,
                precision: *precision,
                reason: ResourceReason::Expired,
            };
        }
    }

    fn fits(&self, key: &str) -> bool {
        let schema = HOST_RESOURCE_SNAPSHOT_SCHEMA.field(key);
        schema.is_some_and(|schema| schema.accepts(&json::to_value(self)))
    }
}

fn machine_metrics(snapshot: &mut HostResourceSnapshot) -> [(&'static str, &mut dyn Metric); 7] {
    [
        ("bootId", &mut snapshot.boot_id),
        ("cpu", &mut snapshot.cpu),
        ("cpuLimit", &mut snapshot.cpu_limit),
        ("memory", &mut snapshot.memory),
        ("memoryLimit", &mut snapshot.memory_limit),
        ("swap", &mut snapshot.swap),
        ("swapActivity", &mut snapshot.swap_activity),
    ]
}

/// Every metric but the workstreams, one `elapsed` older.
fn grow_older(snapshot: &mut HostResourceSnapshot, elapsed: f64) {
    for (_, metric) in machine_metrics(snapshot) {
        metric.grow_older(elapsed);
    }
    for disk in &mut snapshot.storage {
        disk.measurement.grow_older(elapsed);
    }
}

/// The last observation stands in for one that failed, marked stale with why it failed.
fn preserve<T: Clone>(next: &mut ResourceMetric<T>, before: &ResourceMetric<T>) {
    let reason = match next {
        ResourceMetric::Unsupported { reason, .. }
        | ResourceMetric::Unavailable { reason, .. }
        | ResourceMetric::PermissionDenied { reason, .. }
            if *reason != ResourceReason::CounterReset =>
        {
            *reason
        }
        _ => return,
    };
    let (ResourceMetric::Available {
        value,
        observed_at,
        age_ms,
        source,
        precision,
    }
    | ResourceMetric::Stale {
        value,
        observed_at,
        age_ms,
        source,
        precision,
        ..
    }) = before
    else {
        return;
    };
    *next = ResourceMetric::Stale {
        value: value.clone(),
        observed_at: observed_at.clone(),
        age_ms: *age_ms,
        source: *source,
        precision: *precision,
        reason,
    };
}

struct Previous {
    mono: f64,
    boot: String,
    cpu: Option<CpuCounters>,
    swap: Option<SwapCounters>,
}

/// Demand-driven advisory sampling. No interval, notifications, admission, or transport.
#[derive(Clone)]
pub struct HostResourceCollector(Rc<Collector>);

struct Collector {
    options: HostResourceCollectorOptions,
    cached: RefCell<Option<HostResourceSnapshot>>,
    collected_mono: Cell<f64>,
    last_mono: Cell<f64>,
    last_wall: Cell<f64>,
    sequence: Cell<i64>,
    clock_reset: Cell<bool>,
    active: Rc<Cell<usize>>,
    pending: RefCell<Option<Promise<Result<HostResourceSnapshot>>>>,
    previous: RefCell<Option<Previous>>,
}

/// A time a date can hold.
fn date(ms: f64) -> bool {
    ms.is_finite() && ms.abs() <= orrery_js::date::MAX_TIME as f64
}

const EXPIRES_AFTER_MS: f64 = HOST_RESOURCE_LIMITS.expires_after_ms as f64;

impl HostResourceCollector {
    pub fn new(options: HostResourceCollectorOptions) -> Result<Self> {
        if !is_uuid(&options.daemon_instance_id) || !is_uuid(&options.host_id) {
            return Err(OrreryError::plain("invalid collector identity"));
        }
        Ok(HostResourceCollector(Rc::new(Collector {
            options,
            cached: RefCell::default(),
            collected_mono: Cell::new(0.0),
            last_mono: Cell::new(f64::NEG_INFINITY),
            last_wall: Cell::new(0.0),
            sequence: Cell::new(0),
            clock_reset: Cell::new(false),
            active: Rc::default(),
            pending: RefCell::default(),
            previous: RefCell::default(),
        })))
    }

    pub async fn snapshot(&self) -> Result<HostResourceSnapshot> {
        let own = &self.0;
        let pending = own.pending.borrow().clone();
        if let Some(pending) = pending {
            return pending.await;
        }
        let (mono, wall) = (own.options.clock.monotonic(), own.options.clock.wall());
        if !mono.is_finite() || !date(wall) {
            return Err(OrreryError::plain("invalid collector clock"));
        }
        let (last_mono, last_wall) = (own.last_mono.get(), own.last_wall.get());
        let monotonic_reset = mono < last_mono;
        let reset = monotonic_reset
            || wall < last_wall
            || (last_mono != f64::NEG_INFINITY && (wall - last_wall - (mono - last_mono)).abs() > EXPIRES_AFTER_MS);
        own.last_mono.set(mono);
        own.last_wall.set(wall);
        if reset {
            *own.previous.borrow_mut() = None;
            own.clock_reset.set(true);
            let mut cached = own.cached.borrow_mut();
            if let Some(cached) = &mut *cached {
                invalidate_clock(cached, wall);
            }
            if monotonic_reset {
                *cached = None;
            }
        }
        if mono - own.collected_mono.get() < HOST_RESOURCE_LIMITS.refresh_ms as f64
            && let Some(aged) = own.aged(mono)
        {
            return Ok(aged);
        }
        let reset_epoch = own.clock_reset.replace(false);
        let collector = own.clone();
        let collecting = Promise::spawn(async move {
            let result = caught(collector.collect(mono, wall, reset_epoch)).await;
            *collector.pending.borrow_mut() = None;
            result
        });
        *own.pending.borrow_mut() = Some(collecting.clone());
        collecting.await
    }

    /// Dispose of the isolated native worker; never wait on a stuck diagnostic system call.
    pub fn close(&self) {
        self.0.options.sources.close();
        *self.0.previous.borrow_mut() = None;
        *self.0.cached.borrow_mut() = None;
    }

    /// Cached observation without I/O, useful to show expiry while a refresh is pending.
    pub fn peek(&self) -> Option<HostResourceSnapshot> {
        let mono = self.0.options.clock.monotonic();
        if !mono.is_finite() || mono < self.0.collected_mono.get() {
            return None;
        }
        self.0.aged(mono)
    }
}

fn invalidate_clock(snapshot: &mut HostResourceSnapshot, wall: f64) {
    for (_, metric) in machine_metrics(snapshot) {
        metric.invalidate(ResourceReason::ClockDiscontinuity);
    }
    for disk in &mut snapshot.storage {
        disk.measurement = unavailable(ResourceSource::NodeStatfs, ResourceReason::ClockDiscontinuity);
    }
    snapshot.collected_at = iso_from_ms(wall as i64);
    snapshot.age_ms = 0.0;
    snapshot.warnings = resource_warnings(snapshot);
}

impl Collector {
    fn aged(&self, mono: f64) -> Option<HostResourceSnapshot> {
        let mut copy = self.cached.borrow().clone()?;
        let elapsed = (mono - self.collected_mono.get()).max(0.0);
        copy.age_ms = elapsed;
        grow_older(&mut copy, elapsed);
        copy.warnings = resource_warnings(&copy);
        Some(copy)
    }

    /// At most four operations at once. A timeout only releases the waiter: an uninterruptible
    /// system call retains its slot.
    async fn bounded<T: Clone + 'static>(
        &self,
        operation: impl Future<Output = Reading<T>> + 'static,
        deadline: f64,
    ) -> Observed<T> {
        let remaining = deadline - self.options.clock.monotonic();
        if remaining <= 0.0 {
            return Err(ResourceReason::Timeout);
        }
        if self.active.get() >= 4 {
            return Err(ResourceReason::Busy);
        }
        self.active.set(self.active.get() + 1);
        let active = self.active.clone();
        let work = Promise::spawn(async move {
            let result = caught(async { Ok(operation.await) }).await;
            let result = result.unwrap_or(Err(SourceFailure::Other)).map_err(failure_reason);
            active.set(active.get() - 1);
            result
        });
        let wait = remaining.min(HOST_RESOURCE_LIMITS.source_timeout_ms as f64);
        match tokio::time::timeout(Duration::from_secs_f64(wait / 1000.0), work).await {
            Ok(result) => result,
            Err(_) => Err(ResourceReason::Timeout),
        }
    }

    /// `bounded`, for a source only Linux has.
    async fn linux<T: Clone + 'static, F: Future<Output = Reading<T>> + 'static>(
        &self,
        operation: impl FnOnce(Rc<dyn HostResourceSources>) -> F,
        deadline: f64,
    ) -> Observed<T> {
        if self.options.sources.platform() != "linux" {
            return Err(ResourceReason::UnsupportedPlatform);
        }
        self.bounded(operation(self.options.sources.clone()), deadline).await
    }

    /// Processor counters: the system's own where it has a call for them, else Linux's file.
    async fn cpu(&self, os: Option<Rc<dyn OsSources>>, deadline: f64) -> Observed<CpuCounters> {
        if let Some(os) = os {
            return self.bounded(async move { os.cpu().await }, deadline).await;
        }
        let read = |sources: Rc<dyn HostResourceSources>| async move {
            Ok(cpu_counters(&read(&*sources, "/proc/stat").await?)?)
        };
        self.linux(read, deadline).await
    }

    async fn storage(&self, role: StorageRole, deadline: f64) -> Observed<StorageReading> {
        let Some(path) = self.options.storage_paths.get(&role).cloned() else {
            return Err(ResourceReason::NotConfigured);
        };
        let sources = self.options.sources.clone();
        self.bounded(async move { sources.storage(&path).await }, deadline)
            .await
    }

    async fn collect(&self, mono: f64, wall: f64, reset: bool) -> Result<HostResourceSnapshot> {
        let clock = &self.options.clock;
        let observed_at = iso_from_ms(wall as i64);
        let old = self.aged(mono);
        let deadline = mono + HOST_RESOURCE_LIMITS.collection_timeout_ms as f64;
        let platform = self.options.sources.platform();
        let on_linux = platform == "linux";
        // Windows and macOS (#1819): CPU and memory come from the system's own calls. The rest stays
        // unsupported.
        let os = self
            .options
            .sources
            .os()
            .filter(|_| ["win32", "darwin"].contains(&platform));
        let cpu_source = if os.is_some() {
            ResourceSource::NodeOsCpus
        } else {
            ResourceSource::LinuxProcStat
        };
        let os_memory = async {
            let os = os.clone()?;
            Some(self.bounded(async move { os.memory().await }, deadline).await)
        };

        let (boot, cpu, memory, swap, os_memory) = tokio::join!(
            self.linux(|sources| async move { read_boot_id(&*sources).await }, deadline),
            self.cpu(os.clone(), deadline),
            self.linux(
                |sources| async move { read(&*sources, "/proc/meminfo").await },
                deadline
            ),
            self.linux(
                |sources| async move { Ok(swap_counters(&read(&*sources, "/proc/vmstat").await?)?) },
                deadline
            ),
            os_memory,
        );
        let (cgroup, pages) = tokio::join!(
            self.linux(|sources| async move { sources.cgroup().await }, deadline),
            self.linux(|sources| async move { sources.page_size().await }, deadline),
        );
        let [store, workspace, temp] = STORAGE_ROLES;
        let (store, workspace, temp) = tokio::join!(
            self.storage(store, deadline),
            self.storage(workspace, deadline),
            self.storage(temp, deadline),
        );

        let observe = Observe {
            observed_at: &observed_at,
        };
        let mut interval_reason = if reset {
            ResourceReason::ClockDiscontinuity
        } else {
            ResourceReason::WarmingUp
        };
        let mut prior = self.previous.take();
        // Without a boot ID, this process is the evidence: it cannot outlive the boot it started in, so
        // counters it read earlier are from the same one. The boot ID itself stays unsupported.
        let epoch = boot
            .clone()
            .ok()
            .or_else(|| os.as_ref().map(|_| "this-process".to_owned()));
        if epoch.is_none() || prior.as_ref().is_some_and(|prior| Some(&prior.boot) != epoch.as_ref()) {
            prior = None;
            interval_reason = ResourceReason::CounterReset;
        }
        let interval_ms = prior.as_ref().map_or(0.0, |prior| mono - prior.mono);
        let cpu_metric = observe.cpu(&cpu, cpu_source, prior.as_ref(), interval_ms, interval_reason);
        let swap_metric = observe.swap_activity(&swap, &pages, prior.as_ref(), interval_ms, interval_reason);
        *self.previous.borrow_mut() = epoch.map(|boot| Previous {
            mono,
            boot,
            cpu: cpu.ok(),
            swap: swap.ok(),
        });
        let parse_memory = ResourceSource::LinuxProcMeminfo;
        let memory_text = memory.as_deref().map_err(|reason| *reason);
        let cgroup_source = ResourceSource::LinuxCgroupV2;
        let sequence = self.sequence.get() + 1;
        self.sequence.set(sequence);
        let mut snapshot = HostResourceSnapshot {
            version: 1,
            target: "daemon-machine".to_owned(),
            daemon_instance_id: self.options.daemon_instance_id.clone(),
            host_id: self.options.host_id.clone(),
            host_identity_scope: "collector-instance".to_owned(),
            boot_id: observe.metric(boot.clone(), ResourceSource::LinuxBootId, ResourcePrecision::Exact),
            sequence,
            collected_at: observed_at.clone(),
            age_ms: 0.0,
            refresh_after_ms: HOST_RESOURCE_LIMITS.refresh_ms,
            expires_after_ms: HOST_RESOURCE_LIMITS.expires_after_ms,
            observation_scope: "os-visible-machine".to_owned(),
            physical_host_capacity: "unknown".to_owned(),
            configured_limits: "not-collected".to_owned(),
            capabilities: if on_linux {
                vec![
                    ResourceCapability::Cpu,
                    ResourceCapability::Memory,
                    ResourceCapability::Swap,
                    ResourceCapability::SwapActivity,
                    ResourceCapability::CpuLimit,
                    ResourceCapability::MemoryLimit,
                    ResourceCapability::Storage,
                ]
            } else if os.is_some() {
                vec![
                    ResourceCapability::Cpu,
                    ResourceCapability::Memory,
                    ResourceCapability::Storage,
                ]
            } else {
                vec![ResourceCapability::Storage]
            },
            cpu: cpu_metric,
            cpu_limit: observe.estimate(
                cgroup
                    .as_ref()
                    .map_err(|reason| *reason)
                    .and_then(|cgroup| cgroup.cpu.clone()),
                cgroup_source,
            ),
            memory: match os_memory {
                Some(reading) => observe.estimate(reading, ResourceSource::NodeOsMemory),
                None => observe.estimate(
                    memory_text.and_then(|text| available_memory(text).map_err(SourceError::reason)),
                    parse_memory,
                ),
            },
            memory_limit: observe.estimate(
                cgroup
                    .as_ref()
                    .map_err(|reason| *reason)
                    .and_then(|cgroup| cgroup.memory.clone()),
                cgroup_source,
            ),
            swap: observe.estimate(
                memory_text.and_then(|text| swap_memory(text).map_err(SourceError::reason)),
                parse_memory,
            ),
            swap_activity: swap_metric,
            storage: observe.storage([store, workspace, temp]),
            workstreams: unavailable(ResourceSource::RuntimeOwnership, ResourceReason::NotAuthorized),
            warnings: Vec::new(),
        };
        for (key, metric) in machine_metrics(&mut snapshot) {
            if !metric.fits(key) {
                metric.invalidate(ResourceReason::InvalidSource);
            }
        }
        for disk in &mut snapshot.storage {
            if !STORAGE_SCHEMA.accepts(&json::to_value(disk)) {
                disk.measurement = unavailable(ResourceSource::NodeStatfs, ResourceReason::InvalidSource);
            }
        }
        separate_contradictory_backings(&mut snapshot.storage);
        // Preserve last observations only inside a verified unchanged boot and clock epoch.
        // A clock discontinuity has already emptied `old`, on every platform.
        let same_boot = |old: &HostResourceSnapshot| match &boot {
            Ok(boot) => old.boot_id.available() == Some(boot),
            Err(_) => os.is_some(),
        };
        if let Some(old) = old.filter(same_boot) {
            preserve(&mut snapshot.cpu, &old.cpu);
            preserve(&mut snapshot.cpu_limit, &old.cpu_limit);
            preserve(&mut snapshot.memory, &old.memory);
            preserve(&mut snapshot.memory_limit, &old.memory_limit);
            preserve(&mut snapshot.swap, &old.swap);
            preserve(&mut snapshot.swap_activity, &old.swap_activity);
            // Backing IDs are snapshot-local. Keeping an old disk would mix identity maps.
            // Failed storage reads remain explicitly unavailable instead of reusing old IDs.
        }
        let (completed_mono, completed_wall) = (clock.monotonic(), clock.wall());
        if !completed_mono.is_finite() || !date(completed_wall) {
            return Err(OrreryError::plain("invalid collector clock"));
        }
        if completed_mono < mono
            || completed_wall < wall
            || (completed_wall - wall - (completed_mono - mono)).abs() > EXPIRES_AFTER_MS
        {
            invalidate_clock(&mut snapshot, completed_wall);
            *self.previous.borrow_mut() = None;
            self.clock_reset.set(true);
        } else {
            grow_older(&mut snapshot, completed_mono - mono);
            snapshot.collected_at = iso_from_ms(completed_wall as i64);
        }
        snapshot.warnings = resource_warnings(&snapshot);
        snapshot.check()?;
        if orrery_js::json::stringify(&snapshot).len() > SNAPSHOT_BYTES {
            return Err(OrreryError::plain("snapshot coverage limit"));
        }
        *self.cached.borrow_mut() = Some(snapshot.clone());
        self.collected_mono.set(completed_mono);
        self.last_wall.set(completed_wall);
        self.last_mono.set(completed_mono);
        Ok(snapshot)
    }
}

async fn read(sources: &dyn HostResourceSources, path: &str) -> Reading<String> {
    let text = sources.read(path).await?;
    if text.len() > SOURCE_BYTES {
        return Err(SourceError::InvalidSource.into());
    }
    Ok(text)
}

async fn read_boot_id(sources: &dyn HostResourceSources) -> Reading<String> {
    let text = read(sources, "/proc/sys/kernel/random/boot_id").await?;
    let value = orrery_js::string::trim(&text);
    if !regexp!(r"^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$", "i").test(value) {
        return Err(SourceError::InvalidSource.into());
    }
    Ok(value.to_owned())
}

/// Filesystem identity can race a mount change between statfs and stat. A contradictory shared
/// group is unknown, rather than a whole-snapshot error.
fn separate_contradictory_backings(storage: &mut [ResourceStorage]) {
    let mut first: HashMap<BackingId, StorageBacking> = HashMap::new();
    let mut contradictory = Vec::new();
    for value in storage.iter().filter_map(|disk| disk.measurement.available()) {
        if *first.entry(value.backing_id).or_insert(value.backing) != value.backing {
            contradictory.push(value.backing_id);
        }
    }
    for disk in storage {
        if let Some(value) = disk.measurement.available()
            && contradictory.contains(&value.backing_id)
        {
            disk.measurement = unavailable(ResourceSource::NodeStatfs, ResourceReason::InvalidSource);
        }
    }
}

/// Turns what one collection read into metrics observed at its start.
struct Observe<'a> {
    observed_at: &'a str,
}

impl Observe<'_> {
    fn metric<T>(
        &self,
        result: Observed<T>,
        source: ResourceSource,
        precision: ResourcePrecision,
    ) -> ResourceMetric<T> {
        match result {
            Ok(value) => ResourceMetric::Available {
                value,
                observed_at: self.observed_at.to_owned(),
                age_ms: 0.0,
                source,
                precision,
            },
            Err(reason) => unavailable(source, reason),
        }
    }

    fn estimate<T>(&self, result: Observed<T>, source: ResourceSource) -> ResourceMetric<T> {
        self.metric(result, source, ResourcePrecision::Estimate)
    }

    fn cpu(
        &self,
        cpu: &Observed<CpuCounters>,
        source: ResourceSource,
        prior: Option<&Previous>,
        interval_ms: f64,
        interval_reason: ResourceReason,
    ) -> ResourceMetric<ResourceCpu> {
        let result = match (cpu, prior.and_then(|prior| prior.cpu)) {
            (Err(reason), _) => Err(*reason),
            (Ok(now), Some(before)) if interval_ms > 0.0 => {
                let total = now.total - before.total;
                let idle = now.idle - before.idle;
                if total > 0 && idle >= 0 && idle <= total && before.logical_cores == now.logical_cores {
                    Ok(ResourceCpu {
                        utilization_ratio: (total - idle) as f64 / total as f64,
                        interval_ms,
                        logical_cores: now.logical_cores,
                    })
                } else {
                    Err(ResourceReason::CounterReset)
                }
            }
            _ => Err(interval_reason),
        };
        self.metric(result, source, ResourcePrecision::Counter)
    }

    fn swap_activity(
        &self,
        swap: &Observed<SwapCounters>,
        pages: &Observed<i64>,
        prior: Option<&Previous>,
        interval_ms: f64,
        interval_reason: ResourceReason,
    ) -> ResourceMetric<ResourceSwapActivity> {
        let result = match (swap, pages, prior.and_then(|prior| prior.swap)) {
            (Err(reason), _, _) | (_, Err(reason), _) => Err(*reason),
            (Ok(now), Ok(page), Some(before)) if interval_ms > 0.0 => {
                let input = now.input - before.input;
                let output = now.output - before.output;
                let rate = |pages: i64| (pages as f64 * *page as f64 * 1000.0) / interval_ms;
                if parsers::safe(*page).is_err() || *page <= 0 {
                    Err(ResourceReason::InvalidSource)
                } else if input >= 0 && output >= 0 {
                    Ok(ResourceSwapActivity {
                        in_bytes_per_second: rate(input),
                        out_bytes_per_second: rate(output),
                        interval_ms,
                    })
                } else {
                    Err(ResourceReason::CounterReset)
                }
            }
            _ => Err(interval_reason),
        };
        self.metric(result, ResourceSource::LinuxProcVmstat, ResourcePrecision::Counter)
    }

    fn storage(&self, readings: [Observed<StorageReading>; 3]) -> Vec<ResourceStorage> {
        let mut devices: Vec<String> = Vec::new();
        STORAGE_ROLES
            .into_iter()
            .zip(readings)
            .map(|(role, reading)| {
                let value = reading.map(|reading| {
                    let at = devices.iter().position(|device| *device == reading.device);
                    let at = at.unwrap_or_else(|| {
                        devices.push(reading.device.clone());
                        devices.len() - 1
                    });
                    ResourceStorageValue {
                        total_bytes: reading.total_bytes,
                        available_bytes: reading.available_bytes,
                        backing: reading.backing,
                        backing_id: match at {
                            0 => BackingId::Fs1,
                            1 => BackingId::Fs2,
                            _ => BackingId::Fs3,
                        },
                        capacity_relation: match reading.backing {
                            StorageBacking::Tmpfs => CapacityRelation::SharedMemory,
                            StorageBacking::Disk => CapacityRelation::FilesystemOnly,
                            StorageBacking::Unknown => CapacityRelation::Unknown,
                        },
                    }
                });
                ResourceStorage {
                    role,
                    measurement: self.metric(value, ResourceSource::NodeStatfs, ResourcePrecision::Exact),
                }
            })
            .collect()
    }
}

/// The daemon's production host-resource mount (#490): one collector per daemon process, read
/// only on demand through `operator.hostResources`. Storage roles are the daemon's own store,
/// the workspace it serves and the OS temp directory, fixed here at startup; no caller names a
/// path. Workstream summaries are not supplied yet, so a reader holding `runs.read` gets
/// `unavailable/scope-unverified`, never a count.
#[derive(Clone)]
pub struct DaemonHostResourceSource(HostResourceCollector);

/// `daemonHostResourceSource`
pub fn daemon_host_resource_source(
    daemon_instance_id: &str,
    store_dir: &Path,
    workspace_dir: &Path,
    temp_dir: &Path,
) -> Result<DaemonHostResourceSource> {
    let path = |path: &Path| path.to_string_lossy().into_owned();
    let paths = HashMap::from([
        (StorageRole::Store, path(store_dir)),
        (StorageRole::Workspace, path(workspace_dir)),
        (StorageRole::Temp, path(temp_dir)),
    ]);
    let options = HostResourceCollectorOptions::new(daemon_instance_id, paths)?;
    Ok(DaemonHostResourceSource(HostResourceCollector::new(options)?))
}

impl DaemonHostResourceSource {
    pub fn close(&self) {
        self.0.close();
    }
}

#[async_trait(?Send)]
impl HostResourceReadSource for DaemonHostResourceSource {
    async fn snapshot(&self, _signal: &AbortSignal) -> SourceResult<String> {
        Ok(orrery_js::json::stringify(&self.0.snapshot().await?))
    }
}
