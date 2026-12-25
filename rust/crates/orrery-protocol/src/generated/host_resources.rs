//! Generated from packages/protocol/src/host-resources.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use orrery_schema::types;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::ser::SerializeMap;
use serde_json::Value;

/// The type of [`HOST_RESOURCE_LIMITS`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostResourceLimits {
    pub refresh_ms: i64,
    pub expires_after_ms: i64,
    pub source_timeout_ms: i64,
    pub collection_timeout_ms: i64,
    pub source_bytes: i64,
    pub snapshot_bytes: i64,
    pub workstream_records: i64,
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

pub const STORAGE_ROLES: &[&str] = &["store", "workspace", "temp"];

orrery_schema::string_enum! {
    pub enum ResourceSource {
        LinuxProcStat = "linux-proc-stat",
        LinuxProcMeminfo = "linux-proc-meminfo",
        LinuxProcVmstat = "linux-proc-vmstat",
        LinuxCgroupV2 = "linux-cgroup-v2",
        LinuxBootId = "linux-boot-id",
        NodeStatfs = "node-statfs",
        NodeOsCpus = "node-os-cpus",
        NodeOsMemory = "node-os-memory",
        RuntimeOwnership = "runtime-ownership",
        None = "none",
    }
}

orrery_schema::string_enum! {
    pub enum ResourceReason {
        UnsupportedPlatform = "unsupported-platform",
        UnsupportedSource = "unsupported-source",
        PermissionDenied = "permission-denied",
        SourceFailed = "source-failed",
        InvalidSource = "invalid-source",
        Timeout = "timeout",
        Busy = "busy",
        WarmingUp = "warming-up",
        CounterReset = "counter-reset",
        ClockDiscontinuity = "clock-discontinuity",
        NotConfigured = "not-configured",
        ScopeUnverified = "scope-unverified",
        Expired = "expired",
        NotAuthorized = "not-authorized",
        CoverageLimit = "coverage-limit",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cpu {
    pub utilization_ratio: f64,
    pub interval_ms: f64,
    pub logical_cores: i64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuLimit {
    pub effective_cores: f64,
    pub quota_cores: Option<f64>,
    pub cpuset_cores: i64,
}

impl Serialize for CpuLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("effectiveCores", &self.effective_cores)?;
        map.serialize_entry("quotaCores", &self.quota_cores)?;
        map.serialize_entry("cpusetCores", &self.cpuset_cores)?;
        map.serialize_entry("scope", "visible-cgroup-hierarchy")?;
        map.end()
    }
}

impl CpuLimit {
    pub const SCOPE: &'static str = "visible-cgroup-hierarchy";
}

impl CpuLimit {
    /// The fields without a default. The others have theirs.
    pub fn new(effective_cores: f64, cpuset_cores: i64) -> Self {
        Self {
            effective_cores,
            quota_cores: None,
            cpuset_cores,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub total_bytes: i64,
    pub available_bytes: i64,
    pub free_bytes: Option<i64>,
}

impl Memory {
    /// The fields without a default. The others have theirs.
    pub fn new(total_bytes: i64, available_bytes: i64) -> Self {
        Self {
            total_bytes,
            available_bytes,
            free_bytes: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryLimit {
    pub limit_bytes: Option<i64>,
    pub current_bytes: i64,
    pub headroom_bytes: Option<i64>,
}

impl Serialize for MemoryLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("limitBytes", &self.limit_bytes)?;
        map.serialize_entry("currentBytes", &self.current_bytes)?;
        map.serialize_entry("headroomBytes", &self.headroom_bytes)?;
        map.serialize_entry("scope", "visible-cgroup-hierarchy")?;
        map.end()
    }
}

impl MemoryLimit {
    pub const SCOPE: &'static str = "visible-cgroup-hierarchy";
}

impl MemoryLimit {
    /// The fields without a default. The others have theirs.
    pub fn new(current_bytes: i64) -> Self {
        Self {
            limit_bytes: None,
            current_bytes,
            headroom_bytes: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Swap {
    pub total_bytes: i64,
    pub used_bytes: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwapActivity {
    pub in_bytes_per_second: f64,
    pub out_bytes_per_second: f64,
    pub interval_ms: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Storage {
    pub role: StorageRole,
    pub measurement: StorageMeasurement,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum WorkstreamSummary {
    Available(WorkstreamSummaryAvailable),
    Stale(WorkstreamSummaryStale),
    Unavailable(WorkstreamSummaryUnavailable),
}

impl<'de> Deserialize<'de> for WorkstreamSummary {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::Unavailable)
            }
            _ => Err(types::unknown_tag("WorkstreamSummary", "status", &value)),
        }
    }
}

impl WorkstreamSummary {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::Unavailable(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::Unavailable(inner) => inner.source,
        }
    }
}

impl From<WorkstreamSummaryAvailable> for WorkstreamSummary {
    fn from(value: WorkstreamSummaryAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<WorkstreamSummaryStale> for WorkstreamSummary {
    fn from(value: WorkstreamSummaryStale) -> Self {
        Self::Stale(value)
    }
}

impl From<WorkstreamSummaryUnavailable> for WorkstreamSummary {
    fn from(value: WorkstreamSummaryUnavailable) -> Self {
        Self::Unavailable(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ResourceWarning {
    pub code: ResourceWarningCode,
    pub metric: ResourceWarningMetric,
    pub basis: ResourceWarningBasis,
    pub threshold: Option<f64>,
}

impl Serialize for ResourceWarning {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", &self.code)?;
        map.serialize_entry("metric", &self.metric)?;
        map.serialize_entry("policy", "advisory-v1")?;
        map.serialize_entry("basis", &self.basis)?;
        map.serialize_entry("threshold", &self.threshold)?;
        map.end()
    }
}

impl ResourceWarning {
    pub const POLICY: &'static str = "advisory-v1";
}

impl ResourceWarning {
    /// The fields without a default. The others have theirs.
    pub fn new(code: ResourceWarningCode, metric: ResourceWarningMetric, basis: ResourceWarningBasis) -> Self {
        Self {
            code,
            metric,
            basis,
            threshold: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshot {
    pub daemon_instance_id: String,
    pub host_id: String,
    pub boot_id: HostResourceSnapshotBootId,
    pub sequence: i64,
    pub collected_at: String,
    pub age_ms: f64,
    pub capabilities: Vec<HostResourceSnapshotCapabilities>,
    pub cpu: HostResourceSnapshotCpu,
    pub cpu_limit: HostResourceSnapshotCpuLimit,
    pub memory: HostResourceSnapshotMemory,
    pub memory_limit: HostResourceSnapshotMemoryLimit,
    pub swap: HostResourceSnapshotSwap,
    pub swap_activity: HostResourceSnapshotSwapActivity,
    pub storage: Vec<Storage>,
    pub workstreams: WorkstreamSummary,
    pub warnings: Vec<ResourceWarning>,
}

impl Serialize for HostResourceSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("version", &1)?;
        map.serialize_entry("target", "daemon-machine")?;
        map.serialize_entry("daemonInstanceId", &self.daemon_instance_id)?;
        map.serialize_entry("hostId", &self.host_id)?;
        map.serialize_entry("hostIdentityScope", "collector-instance")?;
        map.serialize_entry("bootId", &self.boot_id)?;
        map.serialize_entry("sequence", &self.sequence)?;
        map.serialize_entry("collectedAt", &self.collected_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("refreshAfterMs", &5000)?;
        map.serialize_entry("expiresAfterMs", &15000)?;
        map.serialize_entry("observationScope", "os-visible-machine")?;
        map.serialize_entry("physicalHostCapacity", "unknown")?;
        map.serialize_entry("configuredLimits", "not-collected")?;
        map.serialize_entry("capabilities", &self.capabilities)?;
        map.serialize_entry("cpu", &self.cpu)?;
        map.serialize_entry("cpuLimit", &self.cpu_limit)?;
        map.serialize_entry("memory", &self.memory)?;
        map.serialize_entry("memoryLimit", &self.memory_limit)?;
        map.serialize_entry("swap", &self.swap)?;
        map.serialize_entry("swapActivity", &self.swap_activity)?;
        map.serialize_entry("storage", &self.storage)?;
        map.serialize_entry("workstreams", &self.workstreams)?;
        map.serialize_entry("warnings", &self.warnings)?;
        map.end()
    }
}

impl HostResourceSnapshot {
    pub const VERSION: i64 = 1;
    pub const TARGET: &'static str = "daemon-machine";
    pub const HOST_IDENTITY_SCOPE: &'static str = "collector-instance";
    pub const REFRESH_AFTER_MS: i64 = 5000;
    pub const EXPIRES_AFTER_MS: i64 = 15000;
    pub const OBSERVATION_SCOPE: &'static str = "os-visible-machine";
    pub const PHYSICAL_HOST_CAPACITY: &'static str = "unknown";
    pub const CONFIGURED_LIMITS: &'static str = "not-collected";
}

orrery_schema::string_enum! {
    pub enum StorageRole {
        Store = "store",
        Workspace = "workspace",
        Temp = "temp",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum StorageMeasurement {
    Available(StorageMeasurementAvailable),
    Stale(StorageMeasurementStale),
    UnsupportedUnavailablePermissionDenied(StorageMeasurementUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for StorageMeasurement {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("StorageMeasurement", "status", &value)),
        }
    }
}

impl StorageMeasurement {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<StorageMeasurementAvailable> for StorageMeasurement {
    fn from(value: StorageMeasurementAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<StorageMeasurementStale> for StorageMeasurement {
    fn from(value: StorageMeasurementStale) -> Self {
        Self::Stale(value)
    }
}

impl From<StorageMeasurementUnsupportedUnavailablePermissionDenied> for StorageMeasurement {
    fn from(value: StorageMeasurementUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageMeasurementAvailable {
    pub value: StorageMeasurementAvailableValue,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: StorageMeasurementAvailablePrecision,
}

impl Serialize for StorageMeasurementAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl StorageMeasurementAvailable {
    pub const STATUS: &'static str = "available";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageMeasurementAvailableValue {
    pub total_bytes: i64,
    pub available_bytes: i64,
    pub backing: StorageMeasurementAvailableValueBacking,
    pub backing_id: StorageMeasurementAvailableValueBackingId,
    pub capacity_relation: StorageMeasurementAvailableValueCapacityRelation,
}

orrery_schema::string_enum! {
    pub enum StorageMeasurementAvailableValueBacking {
        Disk = "disk",
        Tmpfs = "tmpfs",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum StorageMeasurementAvailableValueBackingId {
        Fs1 = "fs-1",
        Fs2 = "fs-2",
        Fs3 = "fs-3",
    }
}

orrery_schema::string_enum! {
    pub enum StorageMeasurementAvailableValueCapacityRelation {
        SharedMemory = "shared-memory",
        FilesystemOnly = "filesystem-only",
        Unknown = "unknown",
    }
}

orrery_schema::string_enum! {
    pub enum StorageMeasurementAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageMeasurementStale {
    pub value: StorageMeasurementAvailableValue,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: StorageMeasurementAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for StorageMeasurementStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl StorageMeasurementStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageMeasurementUnsupportedUnavailablePermissionDenied {
    pub status: StorageMeasurementUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum StorageMeasurementUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkstreamSummaryAvailable {
    pub value: WorkstreamSummaryAvailableValue,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: WorkstreamSummaryAvailablePrecision,
}

impl Serialize for WorkstreamSummaryAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl WorkstreamSummaryAvailable {
    pub const STATUS: &'static str = "available";
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkstreamSummaryAvailableValue {
    pub scope: WorkstreamSummaryAvailableValueScope,
    pub complete: bool,
    pub active_roots: i64,
    pub executing_runs: i64,
    pub waiting_runs: i64,
    pub blocked_runs: i64,
    pub uncertain_runs: i64,
}

impl Serialize for WorkstreamSummaryAvailableValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("scope", &self.scope)?;
        map.serialize_entry("coverage", "authorized-run-set")?;
        map.serialize_entry("complete", &self.complete)?;
        map.serialize_entry("activeRoots", &self.active_roots)?;
        map.serialize_entry("executingRuns", &self.executing_runs)?;
        map.serialize_entry("waitingRuns", &self.waiting_runs)?;
        map.serialize_entry("blockedRuns", &self.blocked_runs)?;
        map.serialize_entry("uncertainRuns", &self.uncertain_runs)?;
        map.end()
    }
}

impl WorkstreamSummaryAvailableValue {
    pub const COVERAGE: &'static str = "authorized-run-set";
}

orrery_schema::string_enum! {
    pub enum WorkstreamSummaryAvailableValueScope {
        CallerVisible = "caller-visible",
        AuthorizedAggregate = "authorized-aggregate",
    }
}

orrery_schema::string_enum! {
    pub enum WorkstreamSummaryAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkstreamSummaryStale {
    pub value: WorkstreamSummaryAvailableValue,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: WorkstreamSummaryAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for WorkstreamSummaryStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl WorkstreamSummaryStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkstreamSummaryUnavailable {
    pub status: WorkstreamSummaryUnavailableStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum WorkstreamSummaryUnavailableStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

orrery_schema::string_enum! {
    pub enum ResourceWarningCode {
        CpuPressure = "cpu-pressure",
        MemoryPressure = "memory-pressure",
        SwapActivity = "swap-activity",
        StoragePressure = "storage-pressure",
        PartialData = "partial-data",
        StaleData = "stale-data",
    }
}

orrery_schema::string_enum! {
    pub enum ResourceWarningMetric {
        Cpu = "cpu",
        Memory = "memory",
        MemoryLimit = "memoryLimit",
        SwapActivity = "swapActivity",
        Store = "store",
        Workspace = "workspace",
        Temp = "temp",
        Snapshot = "snapshot",
    }
}

orrery_schema::string_enum! {
    pub enum ResourceWarningBasis {
        UtilizationRatio = "utilization-ratio",
        AvailableRatio = "available-ratio",
        HeadroomRatio = "headroom-ratio",
        SwapBytesPerSecond = "swap-bytes-per-second",
        MissingObservation = "missing-observation",
        ExpiredObservation = "expired-observation",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotBootId {
    Available(HostResourceSnapshotBootIdAvailable),
    Stale(HostResourceSnapshotBootIdStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotBootIdUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotBootId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotBootId", "status", &value)),
        }
    }
}

impl HostResourceSnapshotBootId {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotBootIdAvailable> for HostResourceSnapshotBootId {
    fn from(value: HostResourceSnapshotBootIdAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotBootIdStale> for HostResourceSnapshotBootId {
    fn from(value: HostResourceSnapshotBootIdStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotBootIdUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotBootId {
    fn from(value: HostResourceSnapshotBootIdUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotBootIdAvailable {
    pub value: String,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotBootIdAvailablePrecision,
}

impl Serialize for HostResourceSnapshotBootIdAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotBootIdAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotBootIdAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotBootIdStale {
    pub value: String,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotBootIdAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotBootIdStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotBootIdStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotBootIdUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotBootIdUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotBootIdUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotCapabilities {
        Cpu = "cpu",
        Memory = "memory",
        Swap = "swap",
        SwapActivity = "swapActivity",
        CpuLimit = "cpuLimit",
        MemoryLimit = "memoryLimit",
        Storage = "storage",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotCpu {
    Available(HostResourceSnapshotCpuAvailable),
    Stale(HostResourceSnapshotCpuStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotCpuUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotCpu {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotCpu", "status", &value)),
        }
    }
}

impl HostResourceSnapshotCpu {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotCpuAvailable> for HostResourceSnapshotCpu {
    fn from(value: HostResourceSnapshotCpuAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotCpuStale> for HostResourceSnapshotCpu {
    fn from(value: HostResourceSnapshotCpuStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotCpuUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotCpu {
    fn from(value: HostResourceSnapshotCpuUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotCpuAvailable {
    pub value: Cpu,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotCpuAvailablePrecision,
}

impl Serialize for HostResourceSnapshotCpuAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotCpuAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotCpuAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotCpuStale {
    pub value: Cpu,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotCpuAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotCpuStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotCpuStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotCpuUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotCpuUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotCpuUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotCpuLimit {
    Available(HostResourceSnapshotCpuLimitAvailable),
    Stale(HostResourceSnapshotCpuLimitStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotCpuLimitUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotCpuLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotCpuLimit", "status", &value)),
        }
    }
}

impl HostResourceSnapshotCpuLimit {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotCpuLimitAvailable> for HostResourceSnapshotCpuLimit {
    fn from(value: HostResourceSnapshotCpuLimitAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotCpuLimitStale> for HostResourceSnapshotCpuLimit {
    fn from(value: HostResourceSnapshotCpuLimitStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotCpuLimitUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotCpuLimit {
    fn from(value: HostResourceSnapshotCpuLimitUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotCpuLimitAvailable {
    pub value: CpuLimit,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotCpuLimitAvailablePrecision,
}

impl Serialize for HostResourceSnapshotCpuLimitAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotCpuLimitAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotCpuLimitAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotCpuLimitStale {
    pub value: CpuLimit,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotCpuLimitAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotCpuLimitStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotCpuLimitStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotCpuLimitUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotCpuLimitUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotCpuLimitUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotMemory {
    Available(HostResourceSnapshotMemoryAvailable),
    Stale(HostResourceSnapshotMemoryStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotMemoryUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotMemory {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotMemory", "status", &value)),
        }
    }
}

impl HostResourceSnapshotMemory {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotMemoryAvailable> for HostResourceSnapshotMemory {
    fn from(value: HostResourceSnapshotMemoryAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotMemoryStale> for HostResourceSnapshotMemory {
    fn from(value: HostResourceSnapshotMemoryStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotMemoryUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotMemory {
    fn from(value: HostResourceSnapshotMemoryUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotMemoryAvailable {
    pub value: Memory,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotMemoryAvailablePrecision,
}

impl Serialize for HostResourceSnapshotMemoryAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotMemoryAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotMemoryAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotMemoryStale {
    pub value: Memory,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotMemoryAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotMemoryStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotMemoryStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotMemoryUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotMemoryUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotMemoryUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotMemoryLimit {
    Available(HostResourceSnapshotMemoryLimitAvailable),
    Stale(HostResourceSnapshotMemoryLimitStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotMemoryLimitUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotMemoryLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotMemoryLimit", "status", &value)),
        }
    }
}

impl HostResourceSnapshotMemoryLimit {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotMemoryLimitAvailable> for HostResourceSnapshotMemoryLimit {
    fn from(value: HostResourceSnapshotMemoryLimitAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotMemoryLimitStale> for HostResourceSnapshotMemoryLimit {
    fn from(value: HostResourceSnapshotMemoryLimitStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotMemoryLimitUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotMemoryLimit {
    fn from(value: HostResourceSnapshotMemoryLimitUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotMemoryLimitAvailable {
    pub value: MemoryLimit,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotMemoryLimitAvailablePrecision,
}

impl Serialize for HostResourceSnapshotMemoryLimitAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotMemoryLimitAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotMemoryLimitAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotMemoryLimitStale {
    pub value: MemoryLimit,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotMemoryLimitAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotMemoryLimitStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotMemoryLimitStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotMemoryLimitUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotMemoryLimitUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotMemoryLimitUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotSwap {
    Available(HostResourceSnapshotSwapAvailable),
    Stale(HostResourceSnapshotSwapStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotSwapUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotSwap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotSwap", "status", &value)),
        }
    }
}

impl HostResourceSnapshotSwap {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotSwapAvailable> for HostResourceSnapshotSwap {
    fn from(value: HostResourceSnapshotSwapAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotSwapStale> for HostResourceSnapshotSwap {
    fn from(value: HostResourceSnapshotSwapStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotSwapUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotSwap {
    fn from(value: HostResourceSnapshotSwapUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotSwapAvailable {
    pub value: Swap,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotSwapAvailablePrecision,
}

impl Serialize for HostResourceSnapshotSwapAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotSwapAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotSwapAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotSwapStale {
    pub value: Swap,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotSwapAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotSwapStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotSwapStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotSwapUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotSwapUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotSwapUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum HostResourceSnapshotSwapActivity {
    Available(HostResourceSnapshotSwapActivityAvailable),
    Stale(HostResourceSnapshotSwapActivityStale),
    UnsupportedUnavailablePermissionDenied(HostResourceSnapshotSwapActivityUnsupportedUnavailablePermissionDenied),
}

impl<'de> Deserialize<'de> for HostResourceSnapshotSwapActivity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("status").and_then(Value::as_str) {
            Some("available") => types::read(value).map(Self::Available),
            Some("stale") => types::read(value).map(Self::Stale),
            Some("unsupported") | Some("unavailable") | Some("permission-denied") => {
                types::read(value).map(Self::UnsupportedUnavailablePermissionDenied)
            }
            _ => Err(types::unknown_tag("HostResourceSnapshotSwapActivity", "status", &value)),
        }
    }
}

impl HostResourceSnapshotSwapActivity {
    pub fn status(&self) -> &'static str {
        match self {
            Self::Available(_) => "available",
            Self::Stale(_) => "stale",
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.status.as_str(),
        }
    }

    pub fn source(&self) -> ResourceSource {
        match self {
            Self::Available(inner) => inner.source,
            Self::Stale(inner) => inner.source,
            Self::UnsupportedUnavailablePermissionDenied(inner) => inner.source,
        }
    }
}

impl From<HostResourceSnapshotSwapActivityAvailable> for HostResourceSnapshotSwapActivity {
    fn from(value: HostResourceSnapshotSwapActivityAvailable) -> Self {
        Self::Available(value)
    }
}

impl From<HostResourceSnapshotSwapActivityStale> for HostResourceSnapshotSwapActivity {
    fn from(value: HostResourceSnapshotSwapActivityStale) -> Self {
        Self::Stale(value)
    }
}

impl From<HostResourceSnapshotSwapActivityUnsupportedUnavailablePermissionDenied> for HostResourceSnapshotSwapActivity {
    fn from(value: HostResourceSnapshotSwapActivityUnsupportedUnavailablePermissionDenied) -> Self {
        Self::UnsupportedUnavailablePermissionDenied(value)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotSwapActivityAvailable {
    pub value: SwapActivity,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotSwapActivityAvailablePrecision,
}

impl Serialize for HostResourceSnapshotSwapActivityAvailable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "available")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.end()
    }
}

impl HostResourceSnapshotSwapActivityAvailable {
    pub const STATUS: &'static str = "available";
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotSwapActivityAvailablePrecision {
        Counter = "counter",
        Estimate = "estimate",
        Exact = "exact",
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResourceSnapshotSwapActivityStale {
    pub value: SwapActivity,
    pub observed_at: String,
    pub age_ms: f64,
    pub source: ResourceSource,
    pub precision: HostResourceSnapshotSwapActivityAvailablePrecision,
    pub reason: ResourceReason,
}

impl Serialize for HostResourceSnapshotSwapActivityStale {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("status", "stale")?;
        map.serialize_entry("value", &self.value)?;
        map.serialize_entry("observedAt", &self.observed_at)?;
        map.serialize_entry("ageMs", &self.age_ms)?;
        map.serialize_entry("source", &self.source)?;
        map.serialize_entry("precision", &self.precision)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

impl HostResourceSnapshotSwapActivityStale {
    pub const STATUS: &'static str = "stale";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostResourceSnapshotSwapActivityUnsupportedUnavailablePermissionDenied {
    pub status: HostResourceSnapshotSwapActivityUnsupportedUnavailablePermissionDeniedStatus,
    pub source: ResourceSource,
    pub reason: ResourceReason,
}

orrery_schema::string_enum! {
    pub enum HostResourceSnapshotSwapActivityUnsupportedUnavailablePermissionDeniedStatus {
        Unsupported = "unsupported",
        Unavailable = "unavailable",
        PermissionDenied = "permission-denied",
    }
}

/// `count`
pub static COUNT_SCHEMA: Schema = Schema::at(&super::GRAPH, 813);
/// `number`
pub static NUMBER_SCHEMA: Schema = Schema::at(&super::GRAPH, 814);
/// `timestamp`
pub static TIMESTAMP_SCHEMA: Schema = Schema::at(&super::GRAPH, 815);
/// `ResourceSourceSchema`
pub static RESOURCE_SOURCE_SCHEMA: Schema = Schema::at(&super::GRAPH, 816);
/// `ResourceReasonSchema`
pub static RESOURCE_REASON_SCHEMA: Schema = Schema::at(&super::GRAPH, 817);
/// `cpu`
pub static CPU_SCHEMA: Schema = Schema::at(&super::GRAPH, 821);
/// `cpuLimit`
pub static CPU_LIMIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 824);
/// `memory`
pub static MEMORY_SCHEMA: Schema = Schema::at(&super::GRAPH, 826);
/// `memoryLimit`
pub static MEMORY_LIMIT_SCHEMA: Schema = Schema::at(&super::GRAPH, 827);
/// `swap`
pub static SWAP_SCHEMA: Schema = Schema::at(&super::GRAPH, 828);
/// `swapActivity`
pub static SWAP_ACTIVITY_SCHEMA: Schema = Schema::at(&super::GRAPH, 829);
/// `storage`
pub static STORAGE_SCHEMA: Schema = Schema::at(&super::GRAPH, 843);
/// `WorkstreamSummarySchema`
pub static WORKSTREAM_SUMMARY_SCHEMA: Schema = Schema::at(&super::GRAPH, 849);
/// `ResourceWarningSchema`
pub static RESOURCE_WARNING_SCHEMA: Schema = Schema::at(&super::GRAPH, 855);
/// `HostResourceSnapshotSchema`
pub static HOST_RESOURCE_SNAPSHOT_SCHEMA: Schema = Schema::at(&super::GRAPH, 887);
orrery_schema::parsed!(Cpu, CPU_SCHEMA);
orrery_schema::parsed!(CpuLimit, CPU_LIMIT_SCHEMA);
orrery_schema::parsed!(Memory, MEMORY_SCHEMA);
orrery_schema::parsed!(MemoryLimit, MEMORY_LIMIT_SCHEMA);
orrery_schema::parsed!(Swap, SWAP_SCHEMA);
orrery_schema::parsed!(SwapActivity, SWAP_ACTIVITY_SCHEMA);
orrery_schema::parsed!(Storage, STORAGE_SCHEMA);
orrery_schema::parsed!(WorkstreamSummary, WORKSTREAM_SUMMARY_SCHEMA);
orrery_schema::parsed!(ResourceWarning, RESOURCE_WARNING_SCHEMA);
orrery_schema::parsed!(HostResourceSnapshot, HOST_RESOURCE_SNAPSHOT_SCHEMA);
