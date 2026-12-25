//! plan.test.ts: the pure planning algorithms. Dependency references, risk matrix, graph, decision
//! matrix, scheduler, signals, Mermaid.

mod decisions;
mod graph;
mod mermaid;
mod references;
mod risks;
mod scheduler;
mod signals;
mod vectors;

use orrery_js::json;
use orrery_model::{Decision, Dependency, Plan, Risk, WorkItem};
use orrery_schema::Parse as _;
use serde_json::{Value, json};

const T: &str = "2026-01-01T00:00:00.000Z";

fn plan() -> Plan {
    Plan::parse(&json!({ "id": "plan_1", "key": "p", "name": "P", "createdAt": T, "updatedAt": T })).expect("a plan")
}

/// `{ ...base, ...extra }`
fn with<T: serde::de::DeserializeOwned>(mut base: Value, extra: Value) -> T {
    for (key, value) in extra.as_object().expect("an object") {
        base[key] = value.clone();
    }
    json::from_value(base).expect("a planning record")
}

/// `item` with `extra` laid over it.
fn changed<T: serde::Serialize + serde::de::DeserializeOwned>(item: &T, extra: Value) -> T {
    with(json::to_value(item), extra)
}

fn item(slug: &str, extra: Value) -> WorkItem {
    let base = json!({
        "id": format!("wi_{slug}"),
        "requestId": "req_1",
        "planId": "plan_1",
        "slug": slug,
        "title": slug,
        "description": "",
        "kind": "task",
        "acceptanceCriteria": [],
        "dependsOn": [],
        "priority": "normal",
        "produced": {},
        "status": "pending",
        "createdAt": T,
        "updatedAt": T,
    });
    with(base, extra)
}

fn dep(from: &str, to: &str, extra: Value) -> Dependency {
    let mut extra = extra;
    let mut target = json!({ "kind": "work-item", "workItemId": format!("wi_{to}") });
    let mut id = format!("dep_{from}_{to}");
    if let Some(stage) = extra.as_object_mut().and_then(|extra| extra.shift_remove("stage")) {
        id += &format!("@{}", stage.as_str().expect("a stage"));
        target["stage"] = stage;
    }
    let base = json!({
        "id": id,
        "planId": "plan_1",
        "from": format!("wi_{from}"),
        "target": target,
        "type": "blocks",
        "requiredBy": "start",
        "status": "open",
        "origin": { "kind": "system" },
        "createdAt": T,
        "updatedAt": T,
    });
    with(base, extra)
}

fn risk(key: &str, likelihood: i64, impact: i64, affects: &[&str], extra: Value) -> Risk {
    let base = json!({
        "id": format!("risk_{key}"),
        "planId": "plan_1",
        "key": key,
        "title": key,
        "description": "",
        "category": "technical",
        "likelihood": likelihood,
        "impact": impact,
        "status": "open",
        "triggers": [],
        "affects": affects.iter().map(|slug| format!("wi_{slug}")).collect::<Vec<_>>(),
        "mitigatedBy": [],
        "origin": { "kind": "system" },
        "createdAt": T,
        "updatedAt": T,
    });
    with(base, extra)
}

fn decision(key: &str, extra: Value) -> Decision {
    let base = json!({
        "id": format!("dec_{key}"),
        "planId": "plan_1",
        "key": key,
        "title": key,
        "question": "",
        "status": "open",
        "criteria": [],
        "options": [],
        "scale": 10,
        "consequences": [],
        "origin": { "kind": "system" },
        "createdAt": T,
        "updatedAt": T,
    });
    with(base, extra)
}
