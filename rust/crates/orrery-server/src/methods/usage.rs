//! `usage.summary` (#345, protocol 2.186): the usage ledger's sums, over the runs the caller may see.

use std::rc::Rc;

use orrery_auth::MethodTable;
use orrery_protocol::generated::usage::USAGE_SUMMARY_PARAMS_SCHEMA;
use orrery_reads::usage_model::UsageModel;

use super::row;

pub fn add(table: &mut MethodTable, model: &Rc<UsageModel>) {
    let schema = &USAGE_SUMMARY_PARAMS_SCHEMA;
    row!(table, with schema, model, "usage.summary", |usage, params, ctx| {
        usage.summary(params, ctx.plan_run_visible.as_ref()).await
    });
}
