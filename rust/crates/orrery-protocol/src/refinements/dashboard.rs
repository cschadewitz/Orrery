//! What the schemas of the dashboard and of host resources call, from packages/protocol/src/dashboard*.ts,
//! host-resources.ts and operator-host-resources.ts.

use std::collections::HashMap;

use orrery_js::json::Value;
use orrery_js::uri::Url;
use orrery_schema::fields::{all_differ, entries, field, has, is_true, items, list, number, text, time};
use orrery_schema::{Function, RefineCtx, path};

use crate::{AGENT_HEALTH_STATES, DISPLAY_STATUSES};

pub(super) static FUNCTIONS: &[Function] = &[
    Function::issues(
        "protocol/src/dashboard-sessions.ts#DashboardSessionRowSchema",
        "1a987577c925a6f1",
        |row, ctx| {
            if time(row, "lastSeenAt") < time(row, "createdAt") {
                ctx.add_issue(path!["lastSeenAt"], "a session is seen after it is made");
            }
            if time(row, "idleExpiresAt") > time(row, "expiresAt") {
                ctx.add_issue(path!["idleExpiresAt"], "a session never idles past its end");
            }
        },
    ),
    Function::issues(
        "protocol/src/dashboard-sessions.ts#DashboardSessionsListResultSchema",
        "3c3f4d61f78c5a39",
        |list, ctx| {
            if !each_has_its_own(items(list, "sessions"), "id") {
                ctx.add_issue(path!["sessions"], "a session is listed once");
            }
        },
    ),
    Function::is(
        "protocol/src/dashboard-sessions.ts#DashboardStatusListenerSchema",
        "c39a8abdcca3b069",
        |url| {
            // A text that is no URL has its issue already.
            Url::parse(url.as_str().unwrap_or_default()).map_or(true, |url| url.path() == "/dashboard/")
        },
    ),
    Function::issues(
        "protocol/src/dashboard-sessions.ts#DashboardStatusResultSchema",
        "8330e27a7d89c4da",
        check_status,
    ),
    Function::issues(
        "protocol/src/dashboard-signin.ts#DashboardSignInPendingResultSchema",
        "7189a5d580531a1a",
        |list, ctx| {
            if !each_has_its_own(items(list, "requests"), "code") {
                ctx.add_issue(path!["requests"], "a code is listed once");
            }
        },
    ),
    Function::issues(
        "protocol/src/dashboard-signin.ts#DashboardSignInRequestSchema",
        "339b0603250d1c0b",
        |row, ctx| {
            if time(row, "expiresAt") <= time(row, "createdAt") {
                ctx.add_issue(path!["expiresAt"], "a request ends after it is made");
            }
        },
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardAgentHealthSchema",
        "5e6587f3468ddfa9",
        |agents| is_total(agents, "health", AGENT_HEALTH_STATES),
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardFleetDataSchema",
        "6be6b22f8cdb2d4d",
        |data| each_has_its_own(items(data, "members"), "id"),
    ),
    Function::issues(
        "protocol/src/dashboard.ts#DashboardFleetMemberSchema",
        "0b84426c919d1e56",
        check_fleet_member,
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardHostSchema",
        "bf01b473ed25480f",
        |host| host.pointer("/workstreams/value").is_none(),
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardInvalidatedParamsSchema",
        "5cfd2d1707bf45b9",
        |params| (text(params, "reason") == "changed") != (text(params, "collection") == "session"),
    ),
    Function::issues(
        "protocol/src/dashboard.ts#DashboardRelayedMemberSchema",
        "aba95922fcb9febd",
        check_relayed_member,
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardRunCountsSchema",
        "668288c4fdfceac2",
        |runs| is_total(runs, "counts", DISPLAY_STATUSES),
    ),
    Function::is(
        "protocol/src/dashboard.ts#DashboardSessionDataSchema",
        "f9e98f10a8329254",
        |session| {
            let scope = field(session, "scope").unwrap_or(&Value::Null);
            text(scope, "workflows") != "*" || text(scope, "workflowsCompleteness") == "complete"
        },
    ),
    Function::issues(
        "protocol/src/dashboard.ts#rowPacket",
        "0a35e630c002a04a",
        check_row_packet,
    ),
    Function::issues(
        "protocol/src/host-resources.ts#HostResourceSnapshotSchema",
        "e5545e6759a0e879",
        check_snapshot,
    ),
    Function::is(
        "protocol/src/host-resources.ts#HostResourceSnapshotSchema.2",
        "dbbec9f754383450",
        |values| all_differ(list(values)),
    ),
    Function::is(
        "protocol/src/host-resources.ts#HostResourceSnapshotSchema.3",
        "35f450aff3c83790",
        |storage| {
            // A role is one of three, and the list has three.
            each_has_its_own(list(storage), "role")
        },
    ),
    Function::is("protocol/src/host-resources.ts#cpuLimit", "726820cdba56f50b", |limit| {
        let cores = number(limit, "effectiveCores");
        cores <= number(limit, "cpusetCores") && (is_null(limit, "quotaCores") || cores <= number(limit, "quotaCores"))
    }),
    Function::is("protocol/src/host-resources.ts#memory", "bd661dd73120ad05", |memory| {
        let total = number(memory, "totalBytes");
        number(memory, "freeBytes") <= total && number(memory, "availableBytes") <= total
    }),
    Function::is(
        "protocol/src/host-resources.ts#memoryLimit",
        "a6c818d6110f67fe",
        |memory| {
            if is_null(memory, "limitBytes") {
                is_null(memory, "headroomBytes")
            } else {
                number(memory, "headroomBytes") <= number(memory, "limitBytes")
            }
        },
    ),
    Function::is(
        "protocol/src/host-resources.ts#storage",
        "9aa24999beb2b981",
        |storage| {
            let relation = match text(storage, "backing") {
                "tmpfs" => "shared-memory",
                "disk" => "filesystem-only",
                _ => "unknown",
            };
            number(storage, "availableBytes") <= number(storage, "totalBytes")
                && text(storage, "capacityRelation") == relation
        },
    ),
    Function::is("protocol/src/host-resources.ts#swap", "a5da5e1f52db7dec", |swap| {
        number(swap, "usedBytes") <= number(swap, "totalBytes")
    }),
    Function::is(
        "protocol/src/operator-host-resources.ts#OperatorHostResourcesResultSchema",
        "35bc00dfe427f5a6",
        is_operator_snapshot,
    ),
];

fn is_null(value: &Value, key: &str) -> bool {
    field(value, key) == Some(&Value::Null)
}

fn each_has_its_own(rows: &[Value], key: &str) -> bool {
    all_differ(rows.iter().filter_map(|row| field(row, key)))
}

/// `total` is the sum of the counts under `key`.
fn is_total(value: &Value, key: &str, names: &[&str]) -> bool {
    let counts = field(value, key).unwrap_or(&Value::Null);
    number(value, "total") == names.iter().map(|name| number(counts, name)).sum::<f64>()
}

fn check_status(status: &Value, ctx: &mut RefineCtx) {
    let listeners = items(status, "listeners");
    if !is_true(status, "served") && !listeners.is_empty() {
        ctx.add_issue(path!["listeners"], "a dashboard that is not served has no listener");
    }
    if !each_has_its_own(listeners, "name") {
        ctx.add_issue(path!["listeners"], "a listener is named once");
    }
    for (index, listener) in listeners.iter().enumerate() {
        if has(listener, "fingerprint") && text(listener, "name") != "lan" {
            ctx.add_issue(
                path!["listeners", index, "fingerprint"],
                "only the local network listener serves a certificate of its own",
            );
        }
    }
    if text(status, "role") == "standalone" && !items(status, "members").is_empty() {
        ctx.add_issue(path!["members"], "a standalone daemon reads no members");
    }
}

fn check_fleet_member(member: &Value, ctx: &mut RefineCtx) {
    let state = text(member, "state");
    let heard = matches!(state, "current" | "stale");
    if (state == "current") == has(member, "reason") {
        ctx.add_issue(path!["reason"], "a member says why exactly when it is not current");
    }
    if heard != has(member, "overview") {
        ctx.add_issue(path!["overview"], "only a member that answered carries its overview");
    }
    if heard != has(member, "lastHeardAt") {
        ctx.add_issue(path!["lastHeardAt"], "only a member that answered says when");
    }
    if state == "forbidden" && text(member, "reason") != "scope-restricted" {
        ctx.add_issue(path!["reason"], "a forbidden member is forbidden by the caller's scope");
    }
}

fn check_relayed_member(member: &Value, ctx: &mut RefineCtx) {
    let state = text(member, "state");
    if (state == "current") == has(member, "reason") {
        ctx.add_issue(path!["reason"], "a member says why exactly when it is not current");
    }
    if (state == "current") != has(member, "asOf") {
        ctx.add_issue(path!["asOf"], "only a member that answered says when");
    }
    if (state == "forbidden") != (text(member, "reason") == "scope-restricted") {
        ctx.add_issue(
            path!["reason"],
            "a forbidden member is forbidden by the caller's scope, and only it",
        );
    }
}

/// A row relayed from a member that did not answer holds no data.
fn check_row_packet(packet: &Value, ctx: &mut RefineCtx) {
    let state = field(packet, "member").map_or("current", |member| text(member, "state"));
    if state == "current" {
        return;
    }
    if packet.pointer("/data/unchanged").is_some() {
        return ctx.add_issue(path!["data"], "only a member that answered is unchanged");
    }
    let want = if state == "forbidden" {
        "forbidden"
    } else {
        "unavailable"
    };
    for (name, part) in entries(packet, "data") {
        if text(part, "state") != want {
            ctx.add_issue(
                path!["data", name],
                format!("a member that is {state} is {want} throughout"),
            );
        }
    }
}

const METRICS: [&str; 8] = [
    "bootId",
    "cpu",
    "cpuLimit",
    "memory",
    "memoryLimit",
    "swap",
    "swapActivity",
    "workstreams",
];

fn measurements(snapshot: &Value) -> impl Iterator<Item = &Value> {
    items(snapshot, "storage")
        .iter()
        .filter_map(|disk| field(disk, "measurement"))
}

fn check_snapshot(snapshot: &Value, ctx: &mut RefineCtx) {
    let metrics = METRICS.iter().filter_map(|name| field(snapshot, name));
    for metric in metrics.chain(measurements(snapshot)) {
        if text(metric, "status") == "available" && number(metric, "ageMs") >= number(snapshot, "expiresAfterMs") {
            ctx.add_message("expired metric cannot be available");
        }
        if time(metric, "observedAt") > time(snapshot, "collectedAt") {
            ctx.add_message("observation cannot follow collection");
        }
    }
    let mut backings = HashMap::new();
    for value in measurements(snapshot).filter_map(|measurement| field(measurement, "value")) {
        let backing = text(value, "backing");
        let prior = backings.insert(text(value, "backingId"), backing);
        if prior.is_some_and(|prior| prior != backing) {
            ctx.add_message("shared backing must have consistent type");
        }
    }
}

/// What a caller sees of the work here is their own, and the warnings are the ones the numbers give.
fn is_operator_snapshot(snapshot: &Value) -> bool {
    let work = snapshot.pointer("/workstreams/value");
    let warnings = items(snapshot, "warnings");
    let expected = resource_warnings(snapshot);
    work.is_none_or(|work| text(work, "scope") == "caller-visible")
        && warnings.len() == expected.len()
        && warnings
            .iter()
            .zip(expected)
            .all(|(warning, (code, metric, basis, threshold))| {
                text(warning, "code") == code
                    && text(warning, "metric") == metric
                    && text(warning, "basis") == basis
                    && field(warning, "threshold").and_then(Value::as_f64) == threshold
                    && text(warning, "policy") == "advisory-v1"
            })
}

/// `resourceWarnings`: each warning's code, metric, basis and threshold.
fn resource_warnings(snapshot: &Value) -> Vec<(&str, &str, &str, Option<f64>)> {
    let available = |metric: &str| {
        let metric = field(snapshot, metric)?;
        field(metric, "value").filter(|_| text(metric, "status") == "available")
    };
    let is_low = |value: &Value, part: &str, whole: &str| {
        let whole = number(value, whole);
        whole > 0.0 && number(value, part) / whole <= 0.1
    };
    let mut found = Vec::new();
    if available("cpu").is_some_and(|cpu| number(cpu, "utilizationRatio") >= 0.9) {
        found.push(("cpu-pressure", "cpu", "utilization-ratio", Some(0.9)));
    }
    if available("memory").is_some_and(|memory| is_low(memory, "availableBytes", "totalBytes")) {
        found.push(("memory-pressure", "memory", "available-ratio", Some(0.1)));
    }
    if available("memoryLimit").is_some_and(|memory| is_low(memory, "headroomBytes", "limitBytes")) {
        found.push(("memory-pressure", "memoryLimit", "headroom-ratio", Some(0.1)));
    }
    let swapped = |swap: &Value| number(swap, "inBytesPerSecond") + number(swap, "outBytesPerSecond");
    if available("swapActivity").is_some_and(|swap| swapped(swap) >= 1_048_576.0) {
        found.push((
            "swap-activity",
            "swapActivity",
            "swap-bytes-per-second",
            Some(1_048_576.0),
        ));
    }
    for disk in items(snapshot, "storage") {
        let measurement = field(disk, "measurement").unwrap_or(&Value::Null);
        let value = field(measurement, "value").filter(|_| text(measurement, "status") == "available");
        if value.is_some_and(|value| is_low(value, "availableBytes", "totalBytes")) {
            found.push(("storage-pressure", text(disk, "role"), "available-ratio", Some(0.1)));
        }
    }
    let statuses = || {
        let metrics = METRICS[..7].iter().filter_map(|name| field(snapshot, name));
        metrics
            .chain(measurements(snapshot))
            .map(|metric| text(metric, "status"))
    };
    if statuses().any(|status| !matches!(status, "available" | "stale")) {
        found.push(("partial-data", "snapshot", "missing-observation", None));
    }
    if statuses().any(|status| status == "stale") {
        found.push(("stale-data", "snapshot", "expired-observation", None));
    }
    found
}
