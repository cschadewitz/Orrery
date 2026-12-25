//! The run, input, claim, artifact and workflow reads.

use std::rc::Rc;

use orrery_auth::method::params_of;
use orrery_auth::{Method, MethodTable};
use orrery_protocol::event_support::event_type_readable;
use orrery_protocol::generated::workflows::WorkflowsListParams;
use orrery_reads::read_model::ReadModel;

use crate::generated::methods::METHODS;

/// Adds one read, whose handler gets the model, the params and the call's context.
macro_rules! read {
    ($table:ident, $model:ident, $name:literal, |$reads:ident, $params:pat_param, $ctx:ident| $answer:expr) => {{
        let model = $model.clone();
        let schema = params_of(&METHODS, $name);
        let method = Method::new(&schema, move |$params, $ctx| {
            let $reads = model.clone();
            async move { $answer }
        });
        $table.insert($name.to_owned(), method);
    }};
}

/// `methods` of daemon/src/methods.ts, after `hello`.
pub fn add(table: &mut MethodTable, model: &Rc<ReadModel>) {
    read!(table, model, "runs.list", |reads, params, ctx| {
        reads.runs_list(&params, ctx.list_scope.as_ref()).await
    });
    read!(table, model, "runs.get", |reads, params, _ctx| {
        reads.runs_get(&params).await
    });
    read!(table, model, "runs.events", |reads, params, _ctx| {
        let mut page = reads.runs_events(&params).await?;
        // Withhold event types newer than the client's event schema; the cursors stay (#357).
        page.events
            .retain(|event| event_type_readable(event.event_type().as_str(), params.protocol.as_ref()));
        Ok(page)
    });
    read!(table, model, "inputs.list", |reads, params, ctx| {
        let mut result = reads.inputs_list(&params, ctx.list_scope.as_ref()).await?;
        result.pending_revisions = None;
        for input in &mut result.inputs {
            // Only authenticated projections may install these fields, never a legacy read model.
            input.revision = None;
            input.revision_action_id = None;
        }
        Ok(result)
    });
    read!(table, model, "claims.list", |reads, params, ctx| {
        reads.claims_list(&params, ctx.list_scope.as_ref()).await
    });
    read!(table, model, "artifacts.list", |reads, params, ctx| {
        reads.artifacts_list(&params, ctx.list_scope.as_ref()).await
    });
    read!(table, model, "artifacts.get", |reads, params, _ctx| {
        reads.artifacts_get(&params).await
    });
    read!(table, model, "workflows.list", |reads, WorkflowsListParams {}, _ctx| {
        Ok(reads.workflows_list())
    });
    read!(table, model, "workflows.get", |reads, params, _ctx| {
        reads.workflows_get(&params).await
    });
    read!(table, model, "runs.recovery", |reads, params, ctx| {
        let principal = ctx.mutation_actor.as_ref().map(|actor| actor.principal_id.as_str());
        let artifacts = ctx.read_scope.is_none_or(|scope| scope.artifacts);
        reads.runs_recovery(&params, principal, artifacts).await
    });
    read!(table, model, "runs.dryRunReport", |reads, params, _ctx| {
        reads.runs_dry_run_report(&params).await
    });
}
