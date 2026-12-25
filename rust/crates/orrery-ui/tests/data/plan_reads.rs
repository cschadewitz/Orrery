//! The plan reads a view's data comes from, for these tests only.
//!
//! The daemon's plan read model (packages/daemon/src/plan-model.ts) has no Rust port yet, so its
//! methods are not in the server's table. These are the six of them that the tests call, over the
//! real plan service, its real schedule and the real param schemas, in the shapes that model
//! answers: each answer is read through the method's own result schema. When the model is ported,
//! this file goes and the fixture's daemon is given the model instead.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_auth::method::{Method, MethodContext, MethodTable};
use orrery_base::{Clock, Json, Result, json};
use orrery_core::plan::{
    ScheduleInput, compact_schedule, compute_schedule, decision_blocks, is_open_risk, risk_level, risk_score,
};
use orrery_js::json::to_value;
use orrery_js::string::locale_compare;
use orrery_model::WorkItem;
use orrery_plan::{PlanService, PlanSnapshot};
use orrery_protocol::*;
use orrery_schema::Schema;
use orrery_store::Stores;

/// The order `items.list` returns in, and the order the counts are reported in.
const CLASSIFICATIONS: [&str; 7] = ["ready", "running", "waiting", "held", "unschedulable", "done", "failed"];

struct PlanReads {
    plan: PlanService,
    stores: Rc<Stores>,
    clock: Rc<dyn Clock>,
}

/// The plan reads as methods, for the daemon's table.
pub fn plan_methods(plan: PlanService, stores: Rc<Stores>, clock: Rc<dyn Clock>) -> MethodTable {
    let reads = Rc::new(PlanReads { plan, stores, clock });
    let mut table = MethodTable::new();
    let mut add = |name: &str, params: &Schema, result: &Schema| {
        let (reads, method, result) = (reads.clone(), name.to_owned(), result.clone());
        let handle = Method::json(params, move |params, ctx| {
            let (reads, method, result) = (reads.clone(), method.clone(), result.clone());
            async move {
                let mut answer = reads.answer(&method, &params, &ctx).await?;
                answer["asOf"] = json!(reads.clock.iso_now());
                Ok(result
                    .safe_parse(&answer)
                    .unwrap_or_else(|error| panic!("{method}: {error:?}")))
            }
        });
        table.insert(name.to_owned(), handle);
    };
    add("plans.list", &PLANS_LIST_PARAMS_SCHEMA, &PLANS_LIST_RESULT_SCHEMA);
    add("items.list", &ITEMS_LIST_PARAMS_SCHEMA, &ITEMS_LIST_RESULT_SCHEMA);
    add("schedule.get", &SCHEDULE_GET_PARAMS_SCHEMA, &SCHEDULE_GET_RESULT_SCHEMA);
    add(
        "dependencies.list",
        &DEPENDENCIES_LIST_PARAMS_SCHEMA,
        &DEPENDENCIES_LIST_RESULT_SCHEMA,
    );
    add("risks.list", &RISKS_LIST_PARAMS_SCHEMA, &RISKS_LIST_RESULT_SCHEMA);
    add(
        "decisions.list",
        &DECISIONS_LIST_PARAMS_SCHEMA,
        &DECISIONS_LIST_RESULT_SCHEMA,
    );
    table
}

/// `value` with these fields too; one that is null is left out.
fn with(value: &impl serde::Serialize, fields: Json) -> Json {
    let mut value = to_value(value);
    for (name, field) in fields.as_object().unwrap() {
        if !field.is_null() {
            value[name] = field.clone();
        }
    }
    value
}

/// Whether a list filter keeps a value: an absent or empty one keeps all of them.
fn keeps(filter: &Json, value: &Json) -> bool {
    let filter = filter.as_array().filter(|wanted| !wanted.is_empty());
    filter.is_none_or(|wanted| wanted.contains(value))
}

/// One plan as one call reads it.
struct Pass {
    snapshot: PlanSnapshot,
    schedule: orrery_core::plan::Schedule,
}

impl Pass {
    /// Where the scheduler put an item. A cancelled one is `failed` on the wire.
    fn classification(&self, id: &str) -> &'static str {
        let schedule = &self.schedule;
        let settled = &schedule.settled;
        let has = |ids: &[String]| ids.iter().any(|held| held == id);
        if schedule.ready.iter().any(|item| item.work_item_id == id) {
            "ready"
        } else if has(&schedule.running) {
            "running"
        } else if schedule.waiting.iter().any(|item| item.work_item_id == id) {
            "waiting"
        } else if schedule.held.iter().any(|item| item.work_item_id == id) {
            "held"
        } else if has(&settled.done) {
            "done"
        } else if has(&settled.failed) || has(&settled.cancelled) {
            "failed"
        } else {
            "unschedulable"
        }
    }

    fn item(&self, id: &str) -> Option<&WorkItem> {
        self.snapshot.items.iter().find(|item| item.id == id)
    }

    /// Work items as another object links to them.
    fn refs(&self, ids: &[String]) -> Json {
        let refs = ids.iter().map(|id| {
            let slug = self.item(id).map_or(id, |item| &item.slug);
            json!({ "id": id, "slug": slug })
        });
        refs.collect()
    }
}

impl PlanReads {
    async fn answer(&self, method: &str, params: &Json, ctx: &MethodContext) -> Result<Json> {
        if method == "plans.list" {
            return self.plans(ctx).await;
        }
        let pass = self.pass(params["planId"].as_str().unwrap()).await?;
        match method {
            "items.list" => self.items(&pass, params).await,
            "schedule.get" => Ok(self.schedule(&pass)),
            "dependencies.list" => Ok(dependencies(&pass, params)),
            "risks.list" => Ok(risks(&pass, params)),
            _ => Ok(decisions(&pass, params)),
        }
    }

    async fn pass(&self, plan_id: &str) -> Result<Pass> {
        let snapshot = self.plan.snapshot(plan_id).await?;
        let schedule = compute_schedule(&ScheduleInput {
            plan: &snapshot.plan,
            items: &snapshot.items,
            dependencies: &snapshot.dependencies,
            risks: &snapshot.risks,
            decisions: &snapshot.decisions,
            now: &self.clock.iso_now(),
            policy: None,
            in_scope: None,
            running: &[],
        });
        Ok(Pass { snapshot, schedule })
    }

    async fn plans(&self, ctx: &MethodContext) -> Result<Json> {
        let mut plans = self.plan.list_plans().await?;
        // A plan the caller may not see costs it nothing: no snapshot, no schedule, no failure.
        plans.retain(|plan| {
            ctx.plan_scope
                .as_ref()
                .is_none_or(|allowed| allowed(&plan.id, &plan.key))
        });
        plans.sort_by(|a, b| locale_compare(&a.created_at, &b.created_at).then_with(|| locale_compare(&a.id, &b.id)));
        let mut views = Vec::new();
        for plan in &plans {
            let pass = self.pass(&plan.id).await?;
            let mut counts = json!({});
            for name in CLASSIFICATIONS {
                let items = pass.snapshot.items.iter();
                counts[name] = json!(items.filter(|item| pass.classification(&item.id) == name).count());
            }
            views.push(with(plan, json!({ "title": plan.name, "counts": counts })));
        }
        Ok(json!({ "plans": views }))
    }

    async fn items(&self, pass: &Pass, params: &Json) -> Result<Json> {
        let claims = self.stores.claims.list().await?;
        let claims: HashMap<&str, &str> = claims
            .iter()
            .map(|claim| (claim.work_item_id.as_str(), claim.run_id.as_str()))
            .collect();
        let text = params["text"].as_str().map(|text| text.trim().to_lowercase());
        let mut rows: Vec<&WorkItem> = pass.snapshot.items.iter().collect();
        rows.retain(|item| {
            let holds =
                |text: &String| item.slug.to_lowercase().contains(text) || item.title.to_lowercase().contains(text);
            keeps(&params["status"], &to_value(&item.status))
                && keeps(&params["classification"], &json!(pass.classification(&item.id)))
                && params["requestId"]
                    .as_str()
                    .is_none_or(|request| request == item.request_id)
                && text.as_ref().is_none_or(holds)
        });
        let place = |item: &WorkItem| {
            let class = pass.classification(&item.id);
            let ready = pass
                .schedule
                .ready
                .iter()
                .position(|ready| ready.work_item_id == item.id);
            (CLASSIFICATIONS.iter().position(|name| *name == class), ready)
        };
        rows.sort_by(|a, b| {
            let by_place = place(a).cmp(&place(b));
            by_place
                .then_with(|| locale_compare(&a.created_at, &b.created_at))
                .then_with(|| locale_compare(&a.id, &b.id))
        });
        let (total, offset) = (rows.len(), params["offset"].as_u64().unwrap() as usize);
        let limit = params["limit"].as_u64().unwrap() as usize;
        let views = rows.into_iter().skip(offset).take(limit).map(|item| {
            let mut view = with(
                item,
                json!({
                    "priorityBand": item.priority,
                    "classification": pass.classification(&item.id),
                    "risk": pass.schedule.exposure.get(&item.id),
                    "claim": claims.get(item.id.as_str()).map(|run| json!({ "runId": run })),
                }),
            );
            // The band was under this name; the score is there for an item still in the ordering.
            view.as_object_mut().unwrap().shift_remove("priority");
            if let Some(priority) = pass.schedule.priorities.get(&item.id) {
                view["priority"] = to_value(priority);
            }
            view
        });
        Ok(json!({ "items": views.collect::<Json>(), "total": total }))
    }

    fn schedule(&self, pass: &Pass) -> Json {
        let schedule = &pass.schedule;
        let ready = schedule.ready.iter().map(|item| {
            let priority = &item.priority;
            with(item, json!({ "score": priority.score, "reasons": priority.reasons }))
        });
        let waiting = schedule.waiting.iter().map(|item| {
            let on: Vec<&String> = item.waiting_on.iter().map(|on| &on.detail).collect();
            with(item, json!({ "on": on }))
        });
        let view = with(
            &compact_schedule(schedule, &pass.snapshot.items),
            json!({
                "planId": pass.snapshot.plan.id,
                "ready": ready.collect::<Json>(),
                "waiting": waiting.collect::<Json>(),
                "held": schedule.held,
                "unschedulable": schedule.unschedulable,
                "asOf": self.clock.iso_now(),
            }),
        );
        json!({ "schedule": view })
    }
}

fn dependencies(pass: &Pass, params: &Json) -> Json {
    // No test names an item, so the filter by one is left to the model.
    assert!(params["workItemId"].is_null());
    let rows = pass.snapshot.dependencies.iter();
    let rows = rows.filter(|edge| keeps(&params["status"], &to_value(&edge.status)));
    let views = rows.map(|edge| {
        let mut target = to_value(&edge.target);
        if let Some(item) = target["workItemId"].as_str().and_then(|id| pass.item(id)) {
            target["slug"] = json!(item.slug);
        }
        let decisions = &pass.snapshot.decisions;
        if let Some(decision) = decisions.iter().find(|decision| target["decisionId"] == *decision.id) {
            target["key"] = json!(decision.key);
        }
        with(
            edge,
            json!({
                "fromSlug": pass.item(&edge.from).map(|item| &item.slug),
                "target": target,
                "evaluation": pass.schedule.dependency_states[&edge.id],
            }),
        )
    });
    json!({ "dependencies": views.collect::<Json>() })
}

fn risks(pass: &Pass, params: &Json) -> Json {
    assert!(params["workItemId"].is_null());
    let plan = &pass.snapshot.plan;
    let mut rows: Vec<_> = pass.snapshot.risks.iter().collect();
    rows.retain(|risk| keeps(&params["status"], &to_value(&risk.status)));
    rows.sort_by(|a, b| {
        let by_score = Reverse(risk_score(a)).cmp(&Reverse(risk_score(b)));
        by_score.then_with(|| locale_compare(&a.key, &b.key))
    });
    let views = rows.into_iter().map(|risk| {
        with(
            risk,
            json!({
                "score": risk_score(risk),
                "level": risk_level(risk_score(risk), &plan.risk_matrix),
                "open": is_open_risk(risk),
                "affects": pass.refs(&risk.affects),
                "mitigatedBy": pass.refs(&risk.mitigated_by),
            }),
        )
    });
    json!({
        "risks": views.collect::<Json>(),
        "matrix": plan.risk_matrix,
        "appetite": plan.policy.risk_appetite,
    })
}

/// Without the preview of a matrix nobody has evaluated (#173).
fn decisions(pass: &Pass, params: &Json) -> Json {
    let rows = pass.snapshot.decisions.iter();
    let rows = rows.filter(|decision| keeps(&params["status"], &to_value(&decision.status)));
    let views = rows.map(|decision| {
        let blocks = decision_blocks(&decision.id, &pass.snapshot.dependencies);
        with(decision, json!({ "blocks": pass.refs(&blocks) }))
    });
    json!({ "decisions": views.collect::<Json>() })
}
