//! `remotes.*` (#1206, #1229): the delegation remotes this daemon enrolls.

use orrery_auth::MethodTable;
use orrery_core::features::feature_enabled;
use orrery_delegation::remotes_model::RemotesModel;
use orrery_protocol::generated::remotes::{
    REMOTES_BINDING_PARAMS_SCHEMA, REMOTES_ENROLL_PARAMS_SCHEMA, REMOTES_LIST_PARAMS_SCHEMA, RemotesListParams,
};

use super::row;

pub fn add(table: &mut MethodTable, model: &RemotesModel) {
    row!(
        table,
        with & REMOTES_LIST_PARAMS_SCHEMA,
        model,
        "remotes.list",
        |remotes, RemotesListParams {}, _ctx| Ok(remotes.list())
    );
    row!(
        table,
        with & REMOTES_BINDING_PARAMS_SCHEMA,
        model,
        "remotes.binding",
        |remotes, params, _ctx| remotes.binding(&params)
    );
    // With the experimental flag only, like the bindings it reads.
    if feature_enabled("tailnet-hosts") {
        row!(
            table,
            with & REMOTES_BINDING_PARAMS_SCHEMA,
            model,
            "remotes.tailnetBinding",
            |remotes, params, _ctx| remotes.tailnet_binding(&params)
        );
    }
    row!(
        table,
        with & REMOTES_ENROLL_PARAMS_SCHEMA,
        model,
        "remotes.enroll",
        |remotes, params, ctx| {
            // The caller, as the guard authenticated it: a coordinator link's owner (#1899).
            let caller = ctx.mutation_actor.as_ref().map(|actor| actor.principal_id.clone());
            remotes.enroll(params, caller).await
        }
    );
}
