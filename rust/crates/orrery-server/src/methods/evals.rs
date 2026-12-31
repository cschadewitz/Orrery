//! The eval methods (#2474, protocol 2.174 and 2.175): the reads whenever the daemon has the `evals`
//! flag and a source, the writes only on one that may write. Who is calling is what the guard
//! verified, never a parameter.

use orrery_auth::MethodTable;
use orrery_control::evals::access::CurrentPrincipal;
use orrery_control::evals::{EvalsCaller, EvalsService};
use orrery_protocol::generated::evals::{
    EVALS_CANCEL_PARAMS_SCHEMA, EVALS_EXPERIMENTS_GET_PARAMS_SCHEMA, EVALS_EXPERIMENTS_LIST_PARAMS_SCHEMA,
    EVALS_PLAN_PARAMS_SCHEMA, EVALS_REGRADE_PARAMS_SCHEMA, EVALS_START_PARAMS_SCHEMA, EVALS_SUITES_LIST_PARAMS_SCHEMA,
    EVALS_TRIALS_LIST_PARAMS_SCHEMA, EvalsCancelParams, EvalsExperimentsGetParams, EvalsPlanParams,
};

use super::row;

#[derive(Clone)]
pub struct EvalsMethods {
    pub service: EvalsService,
    /// The principal an actor's credential gives now.
    pub current: CurrentPrincipal,
}

pub fn add(table: &mut MethodTable, evals: &EvalsMethods) {
    let schema = &EVALS_SUITES_LIST_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.suites.list", |evals, params, ctx| {
        evals.service.suites(params, &EvalsCaller::of(&ctx, evals.current)?).await
    });
    let schema = &EVALS_EXPERIMENTS_LIST_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.experiments.list", |evals, params, ctx| {
        evals.service.experiments(params, &EvalsCaller::of(&ctx, evals.current)?).await
    });
    let schema = &EVALS_EXPERIMENTS_GET_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.experiments.get", |evals, params, ctx| {
        let EvalsExperimentsGetParams { experiment_id } = params;
        let caller = EvalsCaller::of(&ctx, evals.current)?;
        evals.service.experiment(&experiment_id, &caller).await
    });
    let schema = &EVALS_TRIALS_LIST_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.trials.list", |evals, params, ctx| {
        evals.service.trials(params, &EvalsCaller::of(&ctx, evals.current)?).await
    });
    if !evals.service.writable() {
        return;
    }
    let schema = &EVALS_PLAN_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.plan", |evals, params, ctx| {
        let EvalsPlanParams { suite_id } = params;
        evals.service.plan(&suite_id, &EvalsCaller::of(&ctx, evals.current)?).await
    });
    let schema = &EVALS_START_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.start", |evals, params, ctx| {
        evals.service.begin(params, &EvalsCaller::of(&ctx, evals.current)?).await
    });
    let schema = &EVALS_CANCEL_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.cancel", |evals, params, ctx| {
        let EvalsCancelParams { experiment_id } = params;
        let caller = EvalsCaller::of(&ctx, evals.current)?;
        evals.service.cancel(&experiment_id, &caller).await
    });
    let schema = &EVALS_REGRADE_PARAMS_SCHEMA;
    row!(table, with schema, evals, "evals.regrade", |evals, params, ctx| {
        evals.service.regrade(params, &EvalsCaller::of(&ctx, evals.current)?).await
    });
}
