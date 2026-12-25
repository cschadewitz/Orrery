//! packages/protocol/src/host-resource-fixtures.ts

use serde_json::{Value, json};

use orrery_protocol::host_resources::{HostResourceSnapshot, WorkstreamSummary, resource_warnings};

const OBSERVED_AT: &str = "2026-10-04T12:00:00.000Z";

fn available(value: Value, source: &str) -> Value {
    let precision = match source {
        "linux-proc-meminfo" | "node-os-memory" => "estimate",
        "node-statfs" | "linux-boot-id" | "runtime-ownership" => "exact",
        _ => "counter",
    };
    json!({
        "status": "available", "value": value, "observedAt": OBSERVED_AT, "ageMs": 0,
        "source": source, "precision": precision,
    })
}

fn refused(status: &str, source: &str, reason: &str) -> Value {
    json!({"status": status, "source": source, "reason": reason})
}

pub const HOST_RESOURCE_FIXTURES: [&str; 11] = [
    "healthy",
    "pressure",
    "partial",
    "stale",
    "tmpfs",
    "cgroup-cpu-unsupported",
    "cgroup-cpu-denied",
    "cgroup-memory-unsupported",
    "cgroup-memory-denied",
    "windows",
    "macos",
];

/// `hostResourceFixture(kind)`
pub fn host_resource_fixture(kind: &str) -> HostResourceSnapshot {
    let pressure = kind == "pressure";
    let cgroup = "linux-cgroup-v2";
    let scope = "visible-cgroup-hierarchy";
    let disk = |role: &str| {
        let value = json!({
            "totalBytes": 100_000_000_000_i64,
            "availableBytes": if pressure { 1_000_000_000_i64 } else { 50_000_000_000 },
            "backing": "disk", "backingId": "fs-1", "capacityRelation": "filesystem-only",
        });
        json!({"role": role, "measurement": available(value, "node-statfs")})
    };
    let memory_limit = |current: i64| {
        let value = json!({
            "limitBytes": 4_000_000_000_i64, "currentBytes": current,
            "headroomBytes": 4_000_000_000 - current, "scope": scope,
        });
        available(value, cgroup)
    };
    let mut s = json!({
        "version": 1,
        "target": "daemon-machine",
        "daemonInstanceId": "10000000-0000-4000-8000-000000000001",
        "hostId": "10000000-0000-4000-8000-000000000002",
        "hostIdentityScope": "collector-instance",
        "bootId": available(json!("10000000-0000-4000-8000-000000000003"), "linux-boot-id"),
        "sequence": 1,
        "collectedAt": OBSERVED_AT,
        "ageMs": 0,
        "refreshAfterMs": 5000,
        "expiresAfterMs": 15000,
        "observationScope": "os-visible-machine",
        "physicalHostCapacity": "unknown",
        "configuredLimits": "not-collected",
        "capabilities": ["cpu", "memory", "swap", "swapActivity", "cpuLimit", "memoryLimit", "storage"],
        "cpu": available(
            json!({"utilizationRatio": if pressure { 0.98 } else { 0.2 }, "intervalMs": 5000, "logicalCores": 8}),
            "linux-proc-stat",
        ),
        "cpuLimit": available(
            json!({"effectiveCores": 2, "quotaCores": 2, "cpusetCores": 8, "scope": scope}),
            cgroup,
        ),
        "memory": available(
            json!({
                "totalBytes": 16_000_000_000_i64,
                "availableBytes": if pressure { 100_000_000_i64 } else { 8_000_000_000 },
                "freeBytes": 50_000_000,
            }),
            "linux-proc-meminfo",
        ),
        "memoryLimit": memory_limit(1_000_000_000),
        "swap": available(
            json!({"totalBytes": 2_000_000_000, "usedBytes": 1_000_000_000}),
            "linux-proc-meminfo",
        ),
        "swapActivity": available(
            json!({
                "inBytesPerSecond": if pressure { 2_000_000 } else { 0 },
                "outBytesPerSecond": 0,
                "intervalMs": 5000,
            }),
            "linux-proc-vmstat",
        ),
        "storage": [disk("store"), disk("workspace"), disk("temp")],
        "workstreams": refused("permission-denied", "runtime-ownership", "not-authorized"),
        "warnings": [],
    });
    let unsupported = || refused("unsupported", cgroup, "unsupported-source");
    let denied = || refused("permission-denied", cgroup, "permission-denied");
    match kind {
        "partial" => {
            s["cpuLimit"] = unsupported();
            s["memoryLimit"] = denied();
            s["swapActivity"] = refused("unavailable", "linux-proc-vmstat", "timeout");
        }
        "cgroup-cpu-unsupported" | "cgroup-cpu-denied" => {
            s["cpuLimit"] = if kind == "cgroup-cpu-denied" {
                denied()
            } else {
                unsupported()
            };
            s["memoryLimit"] = memory_limit(3_800_000_000);
        }
        "cgroup-memory-unsupported" => s["memoryLimit"] = unsupported(),
        "cgroup-memory-denied" => s["memoryLimit"] = denied(),
        "stale" => {
            let expire = |metric: &mut Value| {
                metric["status"] = json!("stale");
                metric["ageMs"] = json!(20_000);
                metric["reason"] = json!("expired");
            };
            s["ageMs"] = json!(20_000);
            for key in [
                "bootId",
                "cpu",
                "cpuLimit",
                "memory",
                "memoryLimit",
                "swap",
                "swapActivity",
            ] {
                expire(&mut s[key]);
            }
            for at in 0..3 {
                expire(&mut s["storage"][at]["measurement"]);
            }
        }
        "tmpfs" => {
            let value = json!({
                "totalBytes": 2_000_000_000, "availableBytes": 1_000_000_000,
                "backing": "tmpfs", "backingId": "fs-2", "capacityRelation": "shared-memory",
            });
            s["storage"][2]["measurement"] = available(value, "node-statfs");
        }
        // What a Windows or macOS daemon measures (#1819): CPU, memory and storage.
        "windows" | "macos" => {
            s["capabilities"] = json!(["cpu", "memory", "storage"]);
            s["cpu"] = available(
                json!({"utilizationRatio": 0.2, "intervalMs": 5000, "logicalCores": 8}),
                "node-os-cpus",
            );
            let free = (kind == "macos").then_some(50_000_000);
            s["memory"] = available(
                json!({
                    "totalBytes": 16_000_000_000_i64, "availableBytes": 8_000_000_000_i64, "freeBytes": free,
                }),
                "node-os-memory",
            );
            for (key, source) in [
                ("bootId", "linux-boot-id"),
                ("cpuLimit", cgroup),
                ("memoryLimit", cgroup),
                ("swap", "linux-proc-meminfo"),
                ("swapActivity", "linux-proc-vmstat"),
            ] {
                s[key] = refused("unsupported", source, "unsupported-platform");
            }
            for at in 0..3 {
                let value = &mut s["storage"][at]["measurement"]["value"];
                value["backing"] = json!("unknown");
                value["capacityRelation"] = json!("unknown");
            }
        }
        _ => {}
    }
    let mut snapshot = HostResourceSnapshot::parse(&s).expect("a fixture");
    snapshot.warnings = resource_warnings(&snapshot);
    snapshot
}

/// `workstreamSummaryFixture(kind)`. Authorized summaries contain counts only; missing authority is
/// a separate metric state.
pub fn workstream_summary_fixture(kind: &str) -> WorkstreamSummary {
    if kind == "denied" {
        return host_resource_fixture("healthy").workstreams;
    }
    let some = |count: i64| if kind == "empty" { 0 } else { count };
    let value = json!({
        "scope": "caller-visible",
        "coverage": "authorized-run-set",
        "complete": kind != "partial",
        "activeRoots": some(2),
        "executingRuns": some(1),
        "waitingRuns": some(1),
        "blockedRuns": some(1),
        "uncertainRuns": i64::from(kind == "partial"),
    });
    serde_json::from_value(available(value, "runtime-ownership")).expect("a fixture")
}
