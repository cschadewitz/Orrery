//! The eval methods (#2474, #2476, protocol 2.174, 2.175 and 2.177): the reads whenever the daemon has the
//! `evals` flag and a source, the writes only on one that may write. Who is calling is what the guard
//! verified, never a parameter.

use orrery_auth::MethodTable;
use orrery_control::evals::access::CurrentPrincipal;
use orrery_control::evals::{EvalSuitesService, EvalsCaller, EvalsService};
use orrery_protocol::generated::eval_suites::{
    EVALS_CASES_FROM_RUN_PARAMS_SCHEMA, EVALS_SUITES_CHECK_PARAMS_SCHEMA, EVALS_SUITES_CHOICES_PARAMS_SCHEMA,
    EVALS_SUITES_GET_PARAMS_SCHEMA, EVALS_SUITES_SAVE_PARAMS_SCHEMA, EvalsSuitesChoicesParams, EvalsSuitesGetParams,
};
use orrery_protocol::generated::evals::{
    EVALS_CANCEL_PARAMS_SCHEMA, EVALS_EXPERIMENTS_GET_PARAMS_SCHEMA, EVALS_EXPERIMENTS_LIST_PARAMS_SCHEMA,
    EVALS_PLAN_PARAMS_SCHEMA, EVALS_REGRADE_PARAMS_SCHEMA, EVALS_START_PARAMS_SCHEMA, EVALS_SUITES_LIST_PARAMS_SCHEMA,
    EVALS_TRIALS_LIST_PARAMS_SCHEMA, EvalsCancelParams, EvalsExperimentsGetParams, EvalsPlanParams,
};

use super::row;

#[derive(Clone)]
pub struct EvalsMethods {
    pub service: EvalsService,
    /// Writing suites (#2476): only where the daemon has the configuration's files.
    pub suites: Option<EvalSuitesService>,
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
    if let Some(suites) = &evals.suites {
        edit_methods(table, &(suites.clone(), evals.current.clone()));
    }
}

fn edit_methods(table: &mut MethodTable, edit: &(EvalSuitesService, CurrentPrincipal)) {
    let schema = &EVALS_SUITES_GET_PARAMS_SCHEMA;
    row!(table, with schema, edit, "evals.suites.get", |edit, params, ctx| {
        let (suites, current) = edit;
        let EvalsSuitesGetParams { file } = params;
        suites.get(file, &EvalsCaller::of(&ctx, current)?).await
    });
    let schema = &EVALS_SUITES_CHOICES_PARAMS_SCHEMA;
    row!(table, with schema, edit, "evals.suites.choices", |edit, params, ctx| {
        let (suites, current) = edit;
        let EvalsSuitesChoicesParams {} = params;
        suites.choices(&EvalsCaller::of(&ctx, current)?)
    });
    let schema = &EVALS_SUITES_CHECK_PARAMS_SCHEMA;
    row!(table, with schema, edit, "evals.suites.check", |edit, params, ctx| {
        let (suites, current) = edit;
        suites.check(params, &EvalsCaller::of(&ctx, current)?).await
    });
    let schema = &EVALS_SUITES_SAVE_PARAMS_SCHEMA;
    row!(table, with schema, edit, "evals.suites.save", |edit, params, ctx| {
        let (suites, current) = edit;
        suites.save(params, &EvalsCaller::of(&ctx, current)?).await
    });
    let schema = &EVALS_CASES_FROM_RUN_PARAMS_SCHEMA;
    row!(table, with schema, edit, "evals.cases.fromRun", |edit, params, ctx| {
        let (suites, current) = edit;
        suites.case_from_run(params, &EvalsCaller::of(&ctx, current)?).await
    });
}
