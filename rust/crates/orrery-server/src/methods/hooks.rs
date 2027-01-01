//! Hooks over the daemon (docs/hooks.md, experimental flag `hooks`): the reads (#1938) and the owner's
//! acts (#1944).

use std::rc::Rc;

use orrery_auth::{MethodContext, MethodTable};
use orrery_base::Result;
use orrery_control::hooks_model::{HookActor, HooksModel};
use orrery_protocol::{
    HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA, HOOKS_DELIVERIES_RETRY_PARAMS_SCHEMA, HOOKS_GET_PARAMS_SCHEMA,
    HOOKS_LIST_PARAMS_SCHEMA, HOOKS_REVOKE_PARAMS_SCHEMA, HOOKS_TEST_PARAMS_SCHEMA, HOOKS_TRUST_PARAMS_SCHEMA,
    HooksDeliveriesListParams, HooksTestParams, hook_delivery_for_reader, hooks_test_for_reader,
};

use super::row;

/// Who is acting on hooks (#1944), as the guard bound the call: the principal as it is now, and where
/// its audit line goes. An error: this caller may not act.
pub type ActingOnHooks = Rc<dyn Fn(&MethodContext) -> Result<HookActor>>;

#[derive(Clone)]
pub struct HookMethods {
    pub model: Rc<HooksModel>,
    /// Without it the daemon has the reads alone.
    pub actor: Option<ActingOnHooks>,
}

/// `writes` is whether this daemon drives runs: a read-only one reads hooks and never acts on them.
pub fn add(table: &mut MethodTable, hooks: &HookMethods, writes: bool) {
    let HookMethods { model, actor } = hooks;
    // Definitions are configuration; a last outcome only from a run the caller may read.
    let schema = &HOOKS_LIST_PARAMS_SCHEMA;
    row!(table, with schema, model, "hooks.list", |hooks, params, ctx| {
        let visible = ctx.plan_run_visible.as_ref();
        hooks.list(params, visible).await
    });
    let schema = &HOOKS_GET_PARAMS_SCHEMA;
    row!(table, with schema, model, "hooks.get", |hooks, params, ctx| {
        let visible = ctx.plan_run_visible.as_ref();
        hooks.get(params, visible).await
    });
    // 2.134: a read; a run's deliveries only from a run the caller may read, as a last outcome.
    let schema = &HOOKS_DELIVERIES_LIST_PARAMS_SCHEMA;
    row!(table, with schema, model, "hooks.deliveries.list", |hooks, params, ctx| {
        let visible = ctx.plan_run_visible.as_ref();
        let params: HooksDeliveriesListParams = params;
        let assurance = params.assurance;
        let mut result = hooks.deliveries(params, visible).await?;
        result.deliveries = (result.deliveries.into_iter())
            .map(|delivery| hook_delivery_for_reader(delivery, assurance))
            .collect();
        Ok(result)
    });
    // 2.132-2.134: the owner's acts.
    let Some(actor) = actor.as_ref().filter(|_| writes && model.acting()) else {
        return;
    };
    let acting = (model.clone(), actor.clone());
    let schema = &HOOKS_TRUST_PARAMS_SCHEMA;
    row!(table, with schema, acting, "hooks.trust", |(hooks, actor), params, ctx| {
        let actor = actor(&ctx)?;
        hooks.trust(params, actor).await
    });
    let schema = &HOOKS_REVOKE_PARAMS_SCHEMA;
    row!(table, with schema, acting, "hooks.revoke", |(hooks, actor), params, ctx| {
        let actor = actor(&ctx)?;
        hooks.revoke(params, actor).await
    });
    // A test runs the real program: only where an authoritative writable-roots check is wired.
    if model.testing() {
        let schema = &HOOKS_TEST_PARAMS_SCHEMA;
        row!(table, with schema, acting, "hooks.test", |(hooks, actor), params, ctx| {
            actor(&ctx)?;
            let params: HooksTestParams = params;
            let assurance = params.assurance;
            let result = hooks.test(params, ctx.plan_run_visible.as_ref()).await?;
            Ok(hooks_test_for_reader(result, assurance))
        });
    }
    let schema = &HOOKS_DELIVERIES_RETRY_PARAMS_SCHEMA;
    row!(table, with schema, acting, "hooks.deliveries.retry", |(hooks, actor), params, ctx| {
        actor(&ctx)?;
        let mut result = hooks.retry(params, ctx.plan_run_visible.as_ref()).await?;
        result.delivery = hook_delivery_for_reader(result.delivery, false);
        Ok(result)
    });
}
