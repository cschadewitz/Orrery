//! The plan reads and the plan writes.

use std::rc::Rc;

use orrery_auth::MethodTable;
use orrery_control::plan_control::PlanControlModel;
use orrery_protocol::generated::plan::PlansListParams;
use orrery_reads::plan_model::PlanModel;

use super::row;
use crate::generated::methods::{PLAN_CONTROL_METHODS, PLAN_METHODS};

/// `planMethods` of daemon/src/methods.ts.
pub fn add(table: &mut MethodTable, model: &Rc<PlanModel>) {
    row!(table, in PLAN_METHODS, model, "plans.list", |plans, PlansListParams {}, ctx| {
        plans.plans_list(ctx.plan_scope.as_deref()).await
    });
    row!(table, in PLAN_METHODS, model, "plan.get", |plans, params, _ctx| {
        plans.plan_get(&params).await
    });
    row!(table, in PLAN_METHODS, model, "items.list", |plans, params, _ctx| {
        plans.items_list(&params).await
    });
    row!(table, in PLAN_METHODS, model, "schedule.get", |plans, params, _ctx| {
        plans.schedule_get(&params).await
    });
    row!(table, in PLAN_METHODS, model, "schedule.explain", |plans, params, ctx| {
        plans.schedule_explain(&params, ctx.plan_run_visible.as_ref()).await
    });
    row!(table, in PLAN_METHODS, model, "dependencies.list", |plans, params, _ctx| {
        plans.dependencies_list(&params).await
    });
    row!(table, in PLAN_METHODS, model, "risks.list", |plans, params, _ctx| {
        plans.risks_list(&params).await
    });
    row!(table, in PLAN_METHODS, model, "decisions.list", |plans, params, _ctx| {
        plans.decisions_list(&params).await
    });
    row!(table, in PLAN_METHODS, model, "journal.list", |plans, params, _ctx| {
        plans.journal_list(&params).await
    });
}

/// `planControlMethods` of daemon/src/methods.ts.
pub fn add_control(table: &mut MethodTable, model: &Rc<PlanControlModel>) {
    row!(table, in PLAN_CONTROL_METHODS, model, "dependencies.waive", |plans, params, _ctx| {
        plans.waive_dependency(&params).await
    });
    row!(table, in PLAN_CONTROL_METHODS, model, "decisions.decide", |plans, params, _ctx| {
        plans.decide(&params).await
    });
    row!(table, in PLAN_CONTROL_METHODS, model, "decisions.reopen", |plans, params, _ctx| {
        plans.reopen(&params).await
    });
    row!(table, in PLAN_CONTROL_METHODS, model, "risks.update", |plans, params, _ctx| {
        plans.update_risk(&params).await
    });
}
