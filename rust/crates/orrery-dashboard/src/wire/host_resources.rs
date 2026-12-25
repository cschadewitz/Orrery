//! packages/protocol/src/host-resources.ts and operator-host-resources.ts

use std::collections::HashMap;

use orrery_base::{OrreryError, Result};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::regexp;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub struct HostResourceLimits {
    pub refresh_ms: i64,
    pub expires_after_ms: i64,
    pub source_timeout_ms: i64,
    pub collection_timeout_ms: i64,
    pub source_bytes: usize,
    pub snapshot_bytes: usize,
    pub workstream_records: usize,
}

pub const HOST_RESOURCE_LIMITS: HostResourceLimits = HostResourceLimits {
    refresh_ms: 5_000,
    expires_after_ms: 15_000,
    source_timeout_ms: 250,
    collection_timeout_ms: 1_000,
    source_bytes: 65_536,
    snapshot_bytes: 32_768,
    workstream_records: 1_000,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceSource {
    LinuxProcStat,
    LinuxProcMeminfo,
    LinuxProcVmstat,
    #[serde(rename = "linux-cgroup-v2")]
    LinuxCgroupV2,
    LinuxBootId,
    NodeStatfs,
    RuntimeOwnership,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceReason {
    UnsupportedPlatform,
    UnsupportedSource,
    PermissionDenied,
    SourceFailed,
    InvalidSource,
    Timeout,
    Busy,
    WarmingUp,
    CounterReset,
    ClockDiscontinuity,
    NotConfigured,
    ScopeUnverified,
    Expired,
    NotAuthorized,
    CoverageLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourcePrecision {
    Counter,
    Estimate,
    Exact,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ResourceMetric<T> {
    Available {
        value: T,
        observed_at: String,
        age_ms: f64,
        source: ResourceSource,
        precision: ResourcePrecision,
    },
    Stale {
        value: T,
        observed_at: String,
        age_ms: f64,
        source: ResourceSource,
        precision: ResourcePrecision,
        reason: ResourceReason,
    },
    Unsupported {
        source: ResourceSource,
        reason: ResourceReason,
    },
    Unavailable {
        source: ResourceSource,
        reason: ResourceReason,
    },
    PermissionDenied {
        source: ResourceSource,
        reason: ResourceReason,
    },
}

impl<T> ResourceMetric<T> {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }
    pub fn is_stale(&self) -> bool {
        matches!(self, Self::Stale { .. })
    }
    /// The value of a metric that is available now.
    pub fn available(&self) -> Option<&T> {
        match self {
            Self::Available { value, .. } => Some(value),
            _ => None,
        }
    }
    /// `"value" in metric`.
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Available { value, .. } | Self::Stale { value, .. } => Some(value),
            _ => None,
        }
    }
    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available { source, .. }
            | Self::Stale { source, .. }
            | Self::Unsupported { source, .. }
            | Self::Unavailable { source, .. }
            | Self::PermissionDenied { source, .. } => *source,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceCpu {
    pub utilization_ratio: f64,
    pub interval_ms: f64,
    pub logical_cores: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CgroupScope {
    #[default]
    #[serde(rename = "visible-cgroup-hierarchy")]
    VisibleCgroupHierarchy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceCpuLimit {
    pub effective_cores: f64,
    pub quota_cores: Option<f64>,
    pub cpuset_cores: i64,
    pub scope: CgroupScope,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceMemory {
    pub total_bytes: i64,
    pub available_bytes: i64,
    pub free_bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceMemoryLimit {
    pub limit_bytes: Option<i64>,
    pub current_bytes: i64,
    pub headroom_bytes: Option<i64>,
    pub scope: CgroupScope,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceSwap {
    pub total_bytes: i64,
    pub used_bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceSwapActivity {
    pub in_bytes_per_second: f64,
    pub out_bytes_per_second: f64,
    pub interval_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageRole {
    Store,
    Workspace,
    Temp,
}
pub const STORAGE_ROLES: [StorageRole; 3] = [StorageRole::Store, StorageRole::Workspace, StorageRole::Temp];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageBacking {
    Disk,
    Tmpfs,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BackingId {
    #[serde(rename = "fs-1")]
    Fs1,
    #[serde(rename = "fs-2")]
    Fs2,
    #[serde(rename = "fs-3")]
    Fs3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapacityRelation {
    SharedMemory,
    FilesystemOnly,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceStorageValue {
    pub total_bytes: i64,
    pub available_bytes: i64,
    pub backing: StorageBacking,
    pub backing_id: BackingId,
    pub capacity_relation: CapacityRelation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceStorage {
    pub role: StorageRole,
    pub measurement: ResourceMetric<ResourceStorageValue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkstreamScope {
    CallerVisible,
    AuthorizedAggregate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkstreamCoverage {
    #[default]
    AuthorizedRunSet,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workstreams {
    pub scope: WorkstreamScope,
    pub coverage: WorkstreamCoverage,
    pub complete: bool,
    pub active_roots: i64,
    pub executing_runs: i64,
    pub waiting_runs: i64,
    pub blocked_runs: i64,
    pub uncertain_runs: i64,
}
pub type WorkstreamSummary = ResourceMetric<Workstreams>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceWarningCode {
    CpuPressure,
    MemoryPressure,
    SwapActivity,
    StoragePressure,
    PartialData,
    StaleData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceWarningMetric {
    Cpu,
    Memory,
    MemoryLimit,
    SwapActivity,
    Store,
    Workspace,
    Temp,
    Snapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResourceWarningBasis {
    UtilizationRatio,
    AvailableRatio,
    HeadroomRatio,
    SwapBytesPerSecond,
    MissingObservation,
    ExpiredObservation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceWarningPolicy {
    #[default]
    #[serde(rename = "advisory-v1")]
    AdvisoryV1,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceWarning {
    pub code: ResourceWarningCode,
    pub metric: ResourceWarningMetric,
    pub policy: ResourceWarningPolicy,
    pub basis: ResourceWarningBasis,
    pub threshold: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceCapability {
    Cpu,
    Memory,
    Swap,
    SwapActivity,
    CpuLimit,
    MemoryLimit,
    Storage,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostResourceSnapshot {
    pub version: i64,
    pub target: String,
    pub daemon_instance_id: String,
    pub host_id: String,
    pub host_identity_scope: String,
    pub boot_id: ResourceMetric<String>,
    pub sequence: i64,
    pub collected_at: String,
    pub age_ms: f64,
    pub refresh_after_ms: i64,
    pub expires_after_ms: i64,
    pub observation_scope: String,
    pub physical_host_capacity: String,
    pub configured_limits: String,
    pub capabilities: Vec<ResourceCapability>,
    pub cpu: ResourceMetric<ResourceCpu>,
    pub cpu_limit: ResourceMetric<ResourceCpuLimit>,
    pub memory: ResourceMetric<ResourceMemory>,
    pub memory_limit: ResourceMetric<ResourceMemoryLimit>,
    pub swap: ResourceMetric<ResourceSwap>,
    pub swap_activity: ResourceMetric<ResourceSwapActivity>,
    pub storage: Vec<ResourceStorage>,
    pub workstreams: WorkstreamSummary,
    pub warnings: Vec<ResourceWarning>,
}

// ---------------------------------------------------------------- validation

fn count(n: i64) -> bool {
    (0..=MAX_SAFE_INTEGER).contains(&n)
}
fn amount(n: f64) -> bool {
    n >= 0.0 && n <= MAX_SAFE_INTEGER as f64
}
fn positive(n: f64) -> bool {
    amount(n) && n > 0.0
}
fn timestamp(text: &str) -> bool {
    regexp!(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$").test(text) && orrery_js::date::parse(text).is_some()
}
pub fn is_uuid(text: &str) -> bool {
    regexp!(
        "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    )
    .test(text)
}

/// What the schema of a metric's value checks beyond its types.
pub trait MetricValue {
    fn valid(&self) -> bool;
}
impl MetricValue for String {
    fn valid(&self) -> bool {
        is_uuid(self)
    }
}
impl MetricValue for ResourceCpu {
    fn valid(&self) -> bool {
        (0.0..=1.0).contains(&self.utilization_ratio)
            && positive(self.interval_ms)
            && count(self.logical_cores)
            && self.logical_cores > 0
    }
}
impl MetricValue for ResourceCpuLimit {
    fn valid(&self) -> bool {
        positive(self.effective_cores)
            && self.quota_cores.is_none_or(positive)
            && count(self.cpuset_cores)
            && self.cpuset_cores > 0
            && self.effective_cores <= self.cpuset_cores as f64
            && self.quota_cores.is_none_or(|quota| self.effective_cores <= quota)
    }
}
impl MetricValue for ResourceMemory {
    fn valid(&self) -> bool {
        [self.total_bytes, self.available_bytes, self.free_bytes]
            .into_iter()
            .all(count)
            && self.free_bytes <= self.total_bytes
            && self.available_bytes <= self.total_bytes
    }
}
impl MetricValue for ResourceMemoryLimit {
    fn valid(&self) -> bool {
        count(self.current_bytes)
            && self.limit_bytes.is_none_or(count)
            && self.headroom_bytes.is_none_or(count)
            && match (self.limit_bytes, self.headroom_bytes) {
                (None, headroom) => headroom.is_none(),
                (Some(limit), Some(headroom)) => headroom <= limit,
                (Some(_), None) => false,
            }
    }
}
impl MetricValue for ResourceSwap {
    fn valid(&self) -> bool {
        count(self.total_bytes) && count(self.used_bytes) && self.used_bytes <= self.total_bytes
    }
}
impl MetricValue for ResourceSwapActivity {
    fn valid(&self) -> bool {
        amount(self.in_bytes_per_second) && amount(self.out_bytes_per_second) && positive(self.interval_ms)
    }
}
impl MetricValue for ResourceStorageValue {
    fn valid(&self) -> bool {
        count(self.total_bytes)
            && count(self.available_bytes)
            && self.available_bytes <= self.total_bytes
            && self.capacity_relation
                == match self.backing {
                    StorageBacking::Tmpfs => CapacityRelation::SharedMemory,
                    StorageBacking::Disk => CapacityRelation::FilesystemOnly,
                    StorageBacking::Unknown => CapacityRelation::Unknown,
                }
    }
}
impl MetricValue for Workstreams {
    fn valid(&self) -> bool {
        [
            self.active_roots,
            self.executing_runs,
            self.waiting_runs,
            self.blocked_runs,
            self.uncertain_runs,
        ]
        .into_iter()
        .all(count)
    }
}

impl<T: MetricValue> ResourceMetric<T> {
    pub fn valid(&self) -> bool {
        match self {
            Self::Available {
                value,
                observed_at,
                age_ms,
                ..
            }
            | Self::Stale {
                value,
                observed_at,
                age_ms,
                ..
            } => value.valid() && timestamp(observed_at) && amount(*age_ms),
            _ => true,
        }
    }

    /// `(expired but available, observed at)`, for the snapshot's own refinement.
    fn facts(&self, expires: f64) -> (bool, Option<i64>) {
        match self {
            Self::Available {
                observed_at, age_ms, ..
            } => (*age_ms >= expires, orrery_js::date::parse(observed_at)),
            Self::Stale { observed_at, .. } => (false, orrery_js::date::parse(observed_at)),
            _ => (false, None),
        }
    }
}

impl HostResourceSnapshot {
    /// `HostResourceSnapshotSchema.parse(value)` for a value already of this type.
    pub fn check(&self) -> Result<()> {
        if self.valid() {
            Ok(())
        } else {
            Err(OrreryError::plain("invalid host resource snapshot"))
        }
    }

    pub fn parse(value: Value) -> Result<Self> {
        let snapshot: Self = orrery_js::json::from_value(value).map_err(OrreryError::foreign)?;
        snapshot.check()?;
        Ok(snapshot)
    }

    fn valid(&self) -> bool {
        let expires = self.expires_after_ms as f64;
        let mut capabilities = self.capabilities.clone();
        capabilities.dedup();
        let distinct = (0..capabilities.len()).all(|i| !capabilities[..i].contains(&capabilities[i]));
        let roles = STORAGE_ROLES
            .iter()
            .all(|role| self.storage.iter().any(|disk| disk.role == *role));
        let shape = self.version == 1
            && self.target == "daemon-machine"
            && is_uuid(&self.daemon_instance_id)
            && is_uuid(&self.host_id)
            && self.host_identity_scope == "collector-instance"
            && self.boot_id.valid()
            && count(self.sequence)
            && timestamp(&self.collected_at)
            && amount(self.age_ms)
            && self.refresh_after_ms == HOST_RESOURCE_LIMITS.refresh_ms
            && self.expires_after_ms == HOST_RESOURCE_LIMITS.expires_after_ms
            && self.observation_scope == "os-visible-machine"
            && self.physical_host_capacity == "unknown"
            && self.configured_limits == "not-collected"
            && self.capabilities.len() == capabilities.len()
            && distinct
            && self.cpu.valid()
            && self.cpu_limit.valid()
            && self.memory.valid()
            && self.memory_limit.valid()
            && self.swap.valid()
            && self.swap_activity.valid()
            && self.storage.len() == 3
            && roles
            && self.storage.iter().all(|disk| disk.measurement.valid())
            && self.workstreams.valid()
            && self.warnings.len() <= 12
            && self
                .warnings
                .iter()
                .all(|warning| warning.threshold.is_none_or(amount));
        if !shape {
            return false;
        }
        let collected = orrery_js::date::parse(&self.collected_at);
        let mut facts = vec![
            self.boot_id.facts(expires),
            self.cpu.facts(expires),
            self.cpu_limit.facts(expires),
            self.memory.facts(expires),
            self.memory_limit.facts(expires),
            self.swap.facts(expires),
            self.swap_activity.facts(expires),
            self.workstreams.facts(expires),
        ];
        facts.extend(self.storage.iter().map(|disk| disk.measurement.facts(expires)));
        if facts
            .iter()
            .any(|(expired, observed)| *expired || (observed.is_some() && *observed > collected))
        {
            return false;
        }
        let mut backings = HashMap::new();
        self.storage
            .iter()
            .filter_map(|disk| disk.measurement.value())
            .all(|value| {
                backings
                    .insert(value.backing_id, value.backing)
                    .is_none_or(|prior| prior == value.backing)
            })
    }
}

pub fn parse_workstream_summary(value: Value) -> Result<WorkstreamSummary> {
    let summary: WorkstreamSummary = orrery_js::json::from_value(value).map_err(OrreryError::foreign)?;
    if summary.valid() {
        Ok(summary)
    } else {
        Err(OrreryError::plain("invalid workstream summary"))
    }
}

/// `OperatorHostResourcesResultSchema.safeParse(value).success`
pub fn valid_operator_host_resources_result(snapshot: &HostResourceSnapshot) -> bool {
    snapshot.valid()
        && snapshot
            .workstreams
            .value()
            .is_none_or(|work| work.scope == WorkstreamScope::CallerVisible)
        && snapshot.warnings == resource_warnings(snapshot)
}

// ---------------------------------------------------------------- logic

/// One policy for every consumer. Occupancy alone never emits a swap activity warning.
pub fn resource_warnings(s: &HostResourceSnapshot) -> Vec<ResourceWarning> {
    use ResourceWarningBasis as Basis;
    use ResourceWarningCode as Code;
    use ResourceWarningMetric as Metric;
    let mut warnings = Vec::new();
    let mut add = |code, metric, basis, threshold| {
        warnings.push(ResourceWarning {
            code,
            metric,
            policy: ResourceWarningPolicy::AdvisoryV1,
            basis,
            threshold,
        });
    };
    let low = |part: i64, whole: i64| whole > 0 && part as f64 / whole as f64 <= 0.1;
    if s.cpu.available().is_some_and(|cpu| cpu.utilization_ratio >= 0.9) {
        add(Code::CpuPressure, Metric::Cpu, Basis::UtilizationRatio, Some(0.9));
    }
    if s.memory
        .available()
        .is_some_and(|memory| low(memory.available_bytes, memory.total_bytes))
    {
        add(Code::MemoryPressure, Metric::Memory, Basis::AvailableRatio, Some(0.1));
    }
    if let Some(memory) = s.memory_limit.available()
        && let (Some(limit), Some(headroom)) = (memory.limit_bytes, memory.headroom_bytes)
        && low(headroom, limit)
    {
        add(
            Code::MemoryPressure,
            Metric::MemoryLimit,
            Basis::HeadroomRatio,
            Some(0.1),
        );
    }
    if s.swap_activity
        .available()
        .is_some_and(|swap| swap.in_bytes_per_second + swap.out_bytes_per_second >= 1_048_576.0)
    {
        add(
            Code::SwapActivity,
            Metric::SwapActivity,
            Basis::SwapBytesPerSecond,
            Some(1_048_576.0),
        );
    }
    for disk in &s.storage {
        if disk
            .measurement
            .available()
            .is_some_and(|value| low(value.available_bytes, value.total_bytes))
        {
            let metric = match disk.role {
                StorageRole::Store => Metric::Store,
                StorageRole::Workspace => Metric::Workspace,
                StorageRole::Temp => Metric::Temp,
            };
            add(Code::StoragePressure, metric, Basis::AvailableRatio, Some(0.1));
        }
    }
    let mut metrics = vec![
        (s.boot_id.is_available(), s.boot_id.is_stale()),
        (s.cpu.is_available(), s.cpu.is_stale()),
        (s.cpu_limit.is_available(), s.cpu_limit.is_stale()),
        (s.memory.is_available(), s.memory.is_stale()),
        (s.memory_limit.is_available(), s.memory_limit.is_stale()),
        (s.swap.is_available(), s.swap.is_stale()),
        (s.swap_activity.is_available(), s.swap_activity.is_stale()),
    ];
    metrics.extend(
        s.storage
            .iter()
            .map(|disk| (disk.measurement.is_available(), disk.measurement.is_stale())),
    );
    if metrics.iter().any(|(available, stale)| !available && !stale) {
        add(Code::PartialData, Metric::Snapshot, Basis::MissingObservation, None);
    }
    if metrics.iter().any(|(_, stale)| *stale) {
        add(Code::StaleData, Metric::Snapshot, Basis::ExpiredObservation, None);
    }
    warnings
}

/// Ordering evidence, including the last known boot even while a later observation lacks it.
#[derive(Clone, Debug, PartialEq)]
pub struct ResourceSnapshotProvenance {
    pub daemon_instance_id: String,
    pub host_id: String,
    pub boot_id: ResourceMetric<String>,
    pub sequence: i64,
    pub age_ms: f64,
}

pub struct ResourceSnapshotConnection<'a> {
    pub expected_daemon_instance_id: &'a str,
    pub request_generation: i64,
    pub current_generation: i64,
}

pub fn accept_resource_snapshot(
    previous: Option<&ResourceSnapshotProvenance>,
    next: &HostResourceSnapshot,
    connection: &ResourceSnapshotConnection<'_>,
) -> bool {
    if connection.request_generation != connection.current_generation
        || next.daemon_instance_id != connection.expected_daemon_instance_id
    {
        return false;
    }
    let Some(previous) = previous else { return true };
    if previous.daemon_instance_id != next.daemon_instance_id || previous.host_id != next.host_id {
        return false;
    }
    if let (Some(before), Some(now)) = (previous.boot_id.value(), next.boot_id.value())
        && before != now
    {
        return false;
    }
    next.sequence > previous.sequence || (next.sequence == previous.sequence && next.age_ms >= previous.age_ms)
}

pub fn advance_resource_snapshot(
    previous: Option<&ResourceSnapshotProvenance>,
    next: &HostResourceSnapshot,
    connection: &ResourceSnapshotConnection<'_>,
) -> Option<ResourceSnapshotProvenance> {
    if !accept_resource_snapshot(previous, next, connection) {
        return None;
    }
    let boot = match (next.boot_id.value(), previous) {
        (None, Some(previous)) => &previous.boot_id,
        _ => &next.boot_id,
    };
    Some(ResourceSnapshotProvenance {
        daemon_instance_id: next.daemon_instance_id.clone(),
        host_id: next.host_id.clone(),
        boot_id: boot.clone(),
        sequence: next.sequence,
        age_ms: next.age_ms,
    })
}

pub struct ResourceCompletion {
    pub collected_at: String,
    pub host_elapsed_ms: f64,
    pub summary_elapsed_ms: f64,
}

fn aged<T: Clone>(metric: &ResourceMetric<T>, elapsed: f64, expires: f64) -> ResourceMetric<T> {
    match metric.clone() {
        ResourceMetric::Available {
            value,
            observed_at,
            age_ms,
            source,
            precision,
        } => {
            let age_ms = age_ms + elapsed;
            if age_ms >= expires {
                ResourceMetric::Stale {
                    value,
                    observed_at,
                    age_ms,
                    source,
                    precision,
                    reason: ResourceReason::Expired,
                }
            } else {
                ResourceMetric::Available {
                    value,
                    observed_at,
                    age_ms,
                    source,
                    precision,
                }
            }
        }
        ResourceMetric::Stale {
            value,
            observed_at,
            age_ms,
            source,
            precision,
            reason,
        } => ResourceMetric::Stale {
            value,
            observed_at,
            age_ms: age_ms + elapsed,
            source,
            precision,
            reason,
        },
        other => other,
    }
}

/// Finish separately authorized composition without renewing any observation or inventing freshness.
pub fn compose_resource_snapshot(
    host: &HostResourceSnapshot,
    workstreams: &WorkstreamSummary,
    completion: &ResourceCompletion,
) -> Result<HostResourceSnapshot> {
    let ResourceCompletion {
        collected_at,
        host_elapsed_ms: host_elapsed,
        summary_elapsed_ms: summary_elapsed,
    } = completion;
    if !timestamp(collected_at)
        || orrery_js::date::parse(collected_at) < orrery_js::date::parse(&host.collected_at)
        || !host_elapsed.is_finite()
        || !summary_elapsed.is_finite()
        || *summary_elapsed < 0.0
        || host_elapsed < summary_elapsed
    {
        return Err(OrreryError::plain("Invalid resource composition clock"));
    }
    let expires = host.expires_after_ms as f64;
    let mut result = HostResourceSnapshot {
        collected_at: collected_at.clone(),
        age_ms: host.age_ms + host_elapsed,
        boot_id: aged(&host.boot_id, *host_elapsed, expires),
        cpu: aged(&host.cpu, *host_elapsed, expires),
        cpu_limit: aged(&host.cpu_limit, *host_elapsed, expires),
        memory: aged(&host.memory, *host_elapsed, expires),
        memory_limit: aged(&host.memory_limit, *host_elapsed, expires),
        swap: aged(&host.swap, *host_elapsed, expires),
        swap_activity: aged(&host.swap_activity, *host_elapsed, expires),
        storage: host
            .storage
            .iter()
            .map(|disk| ResourceStorage {
                role: disk.role,
                measurement: aged(&disk.measurement, *host_elapsed, expires),
            })
            .collect(),
        workstreams: aged(workstreams, *summary_elapsed, expires),
        ..host.clone()
    };
    result.warnings = resource_warnings(&result);
    result.check()?;
    Ok(result)
}
