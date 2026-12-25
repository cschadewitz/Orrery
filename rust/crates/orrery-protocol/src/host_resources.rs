//! packages/protocol/src/host-resources.ts and operator-host-resources.ts: the functions, and the
//! types they work on.
//!
//! `ResourceMetric<T>` is one generic type here, as it is in the TypeScript, because the functions
//! treat every metric alike. The generated module has a separate enum for each metric; its names
//! for the leaves are the ones used here.

use std::collections::{HashMap, HashSet};

use orrery_base::{OrreryError, Result};
use orrery_js::json::{self, Value};
use orrery_js::{date, regexp};
use orrery_schema::fields::read;
use orrery_schema::{Function, RefineCtx};
use serde::{Deserialize, Serialize};

use crate::generated::dashboard::DASHBOARD_OVERVIEW_METHOD;
use crate::generated::operator_host_resources::OPERATOR_HOST_RESOURCES_METHOD;
use crate::{
    HOST_RESOURCE_SNAPSHOT_SCHEMA, OPERATOR_HOST_RESOURCES_RESULT_SCHEMA, ProtocolVersion, WORKSTREAM_SUMMARY_SCHEMA,
};

pub use crate::generated::host_resources::{
    HOST_RESOURCE_LIMITS, HostResourceLimits, HostResourceSnapshotCapabilities as ResourceCapability, ResourceReason,
    ResourceSource, ResourceWarningBasis, ResourceWarningCode, ResourceWarningMetric,
    StorageMeasurementAvailableValueBacking as StorageBacking, StorageMeasurementAvailableValueBackingId as BackingId,
    StorageMeasurementAvailableValueCapacityRelation as CapacityRelation, StorageRole,
    WorkstreamSummaryAvailableValueScope as WorkstreamScope,
};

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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceMemory {
    pub total_bytes: i64,
    pub available_bytes: i64,
    /// `None` where the system reports available memory only: Windows (protocol 2.200, #1819).
    pub free_bytes: Option<i64>,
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

fn timestamp(text: &str) -> bool {
    regexp!(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$").test(text) && date::parse(text).is_some()
}
pub fn is_uuid(text: &str) -> bool {
    regexp!(
        "^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$"
    )
    .test(text)
}

impl HostResourceSnapshot {
    /// `HostResourceSnapshotSchema.parse(snapshot)`, for a value already of this type.
    pub fn check(&self) -> Result<()> {
        HOST_RESOURCE_SNAPSHOT_SCHEMA.parse(&json::to_value(self)).map(drop)
    }

    pub fn parse(value: &Value) -> Result<Self> {
        let value = HOST_RESOURCE_SNAPSHOT_SCHEMA.parse(value)?;
        json::from_value(value).map_err(OrreryError::foreign)
    }
}

/// The methods whose `protocol` parameter names the protocol the caller reads the host snapshot in.
const HOST_READING_METHODS: [&str; 2] = [OPERATOR_HOST_RESOURCES_METHOD, DASHBOARD_OVERVIEW_METHOD];

/// What `hostReadingMethods` lists for a daemon, or a caller of it, with `methods` (#1819).
pub fn host_reading_methods_of(methods: &[&str]) -> Vec<&'static str> {
    let served = HOST_READING_METHODS.into_iter().filter(|name| methods.contains(name));
    served.collect()
}

pub fn parse_workstream_summary(value: &Value) -> Result<WorkstreamSummary> {
    let value = WORKSTREAM_SUMMARY_SCHEMA.parse(value)?;
    json::from_value(value).map_err(OrreryError::foreign)
}

/// `OperatorHostResourcesResultSchema.safeParse(value).success`
pub fn valid_operator_host_resources_result(snapshot: &HostResourceSnapshot) -> bool {
    OPERATOR_HOST_RESOURCES_RESULT_SCHEMA.accepts(&json::to_value(snapshot))
}

fn at(value: &Value, name: &str) -> f64 {
    value[name].as_f64().unwrap_or(f64::NAN)
}

fn check_snapshot(snapshot: &Value, ctx: &mut RefineCtx) {
    let storage = snapshot["storage"].as_array().map_or(&[][..], Vec::as_slice);
    let metrics = [
        "bootId",
        "cpu",
        "cpuLimit",
        "memory",
        "memoryLimit",
        "swap",
        "swapActivity",
        "workstreams",
    ];
    let measurements = storage.iter().map(|disk| &disk["measurement"]);
    let observed = |value: &Value, name: &str| value[name].as_str().and_then(date::parse);
    for metric in metrics
        .into_iter()
        .map(|name| &snapshot[name])
        .chain(measurements.clone())
    {
        if metric["status"] == "available" && at(metric, "ageMs") >= at(snapshot, "expiresAfterMs") {
            ctx.add_message("expired metric cannot be available");
        }
        let times = observed(metric, "observedAt").zip(observed(snapshot, "collectedAt"));
        if times.is_some_and(|(observed, collected)| observed > collected) {
            ctx.add_message("observation cannot follow collection");
        }
    }
    let mut backings = HashMap::new();
    for value in measurements.filter_map(|measurement| measurement.get("value")) {
        let prior = backings.insert(value["backingId"].as_str(), &value["backing"]);
        if prior.is_some_and(|prior| *prior != value["backing"]) {
            ctx.add_message("shared backing must have consistent type");
        }
    }
}

fn is_distinct<'a>(values: impl Iterator<Item = &'a Value>) -> bool {
    let mut seen = HashSet::new();
    values.into_iter().all(|value| seen.insert(value))
}

pub(crate) static FUNCTIONS: &[Function] = &[
    Function::is("protocol/src/host-resources.ts#cpuLimit", "726820cdba56f50b", |v| {
        let effective = at(v, "effectiveCores");
        effective <= at(v, "cpusetCores") && (v["quotaCores"].is_null() || effective <= at(v, "quotaCores"))
    }),
    Function::is("protocol/src/host-resources.ts#memory", "6f99bcedb75da094", |v| {
        let total = at(v, "totalBytes");
        (v["freeBytes"].is_null() || at(v, "freeBytes") <= total) && at(v, "availableBytes") <= total
    }),
    Function::is(
        "protocol/src/host-resources.ts#memoryLimit",
        "a6c818d6110f67fe",
        |v| match v["limitBytes"].as_f64() {
            None => v["headroomBytes"].is_null(),
            Some(limit) => at(v, "headroomBytes") <= limit,
        },
    ),
    Function::is("protocol/src/host-resources.ts#swap", "a5da5e1f52db7dec", |v| {
        at(v, "usedBytes") <= at(v, "totalBytes")
    }),
    Function::is("protocol/src/host-resources.ts#storage", "9aa24999beb2b981", |v| {
        let relation = match v["backing"].as_str() {
            Some("tmpfs") => "shared-memory",
            Some("disk") => "filesystem-only",
            _ => "unknown",
        };
        at(v, "availableBytes") <= at(v, "totalBytes") && v["capacityRelation"] == relation
    }),
    Function::issues(
        "protocol/src/host-resources.ts#HostResourceSnapshotSchema",
        "e5545e6759a0e879",
        check_snapshot,
    ),
    Function::is(
        "protocol/src/host-resources.ts#HostResourceSnapshotSchema.2",
        "dbbec9f754383450",
        |v| is_distinct(v.as_array().into_iter().flatten()),
    ),
    Function::is(
        "protocol/src/host-resources.ts#HostResourceSnapshotSchema.3",
        "35f450aff3c83790",
        |v| {
            let disks = v.as_array().map_or(&[][..], Vec::as_slice);
            disks.len() == 3 && is_distinct(disks.iter().map(|disk| &disk["role"]))
        },
    ),
    Function::is(
        "protocol/src/operator-host-resources.ts#OperatorHostResourcesResultSchema",
        "35bc00dfe427f5a6",
        |snapshot| {
            let Ok(snapshot) = read::<HostResourceSnapshot>(snapshot) else {
                return false;
            };
            let work = snapshot.workstreams.value();
            work.is_none_or(|work| work.scope == WorkstreamScope::CallerVisible)
                && snapshot.warnings == resource_warnings(&snapshot)
        },
    ),
];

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
        && let Some(limit) = memory.limit_bytes
        // A limit without a headroom is refused, but this reads one too: `null / limit` is 0.
        && low(memory.headroom_bytes.unwrap_or(0), limit)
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

/// The protocol that first carries CPU and memory read on Windows and macOS (#1819).
const HOST_OS_READINGS_SINCE: (i64, i64) = (2, 200);

/// Whether a client that reads `version` knows those readings. This chooses the shape of a reply only;
/// whether a daemon takes the parameter that asks for them is [`takes_host_reader`].
fn host_os_readings_known(version: Option<&ProtocolVersion>) -> bool {
    version.is_some_and(|version| (version.major, version.minor) >= HOST_OS_READINGS_SINCE)
}

/// `snapshot` as a client reading in `reader` may be sent it. The snapshot is a closed shape, so an older
/// client would refuse the whole of it, storage included, over a source it does not know: it gets CPU and
/// memory as unsupported on this platform, which is what daemons told it before 2.200.
pub fn host_resources_for_reader(
    snapshot: HostResourceSnapshot,
    reader: Option<&ProtocolVersion>,
) -> HostResourceSnapshot {
    let cpu_is_new = snapshot.cpu.source() == ResourceSource::NodeOsCpus;
    let memory_is_new = snapshot.memory.source() == ResourceSource::NodeOsMemory;
    if host_os_readings_known(reader) || !(cpu_is_new || memory_is_new) {
        return snapshot;
    }
    let mut older = snapshot;
    older.capabilities.retain(|name| {
        !(cpu_is_new && *name == ResourceCapability::Cpu) && !(memory_is_new && *name == ResourceCapability::Memory)
    });
    let reason = ResourceReason::UnsupportedPlatform;
    if cpu_is_new {
        let source = ResourceSource::LinuxProcStat;
        older.cpu = ResourceMetric::Unsupported { source, reason };
    }
    if memory_is_new {
        let source = ResourceSource::LinuxProcMeminfo;
        older.memory = ResourceMetric::Unsupported { source, reason };
    }
    older.warnings = resource_warnings(&older);
    older
}

/// `takesHostReader`: whether the daemon whose `hello` or `operator.discover` lists `host_reading_methods`
/// takes the `protocol` parameter on `method`. Only its own list says so: minors land out of order, so a
/// daemon can report a later one without the parameter, and would refuse the whole read, storage included.
pub fn takes_host_reader(host_reading_methods: Option<&[String]>, method: &str) -> bool {
    host_reading_methods.is_some_and(|listed| listed.iter().any(|name| name == method))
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
        || date::parse(collected_at) < date::parse(&host.collected_at)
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
