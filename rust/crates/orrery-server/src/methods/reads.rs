//! The run, input, claim, artifact and workflow reads, and the search over them.

use std::rc::Rc;

use orrery_auth::MethodTable;
use orrery_protocol::RunsGetResultContinuation;
use orrery_protocol::event_support::event_type_readable;
use orrery_protocol::generated::workflows::WorkflowsListParams;
use orrery_reads::read_model::ReadModel;

use super::{MethodSources, row};
use crate::generated::methods::METHODS;

/// `methods` of daemon/src/methods.ts, after `hello`.
pub fn add(table: &mut MethodTable, model: &Rc<ReadModel>, sources: &Rc<MethodSources>) {
    let enriched = (model.clone(), sources.clone());
    row!(table, in METHODS, enriched, "runs.list", |(reads, sources), params, ctx| {
        let mut page = reads.runs_list(&params, ctx.list_scope.as_ref()).await?;
        // Which runs a feedback trigger admitted (2.81, #1852).
        if let Some(triggers) = &sources.triggers {
            triggers.with_triggers(&mut page.runs).await?;
        }
        Ok(page)
    });
    row!(table, in METHODS, enriched, "runs.get", |(reads, sources), params, ctx| {
        let mut result = reads.runs_get(&params).await?;
        if let Some(triggers) = &sources.triggers {
            triggers.with_triggers(std::slice::from_mut(&mut result.run)).await?;
        }
        if let (Some(callers), Some(source)) = (&sources.callers, &sources.admission_execution_source)
            && let Some(view) = callers.admission_execution(source, &ctx, &params.run_id).await?
        {
            result.admission_execution = Some(view);
        }
        if let Some((continuations, callers)) = sources.continuations() {
            let access = callers.continuation(&ctx)?;
            let expected = continuations.expected_boundary(&params.run_id, access).await?;
            result.continuation = expected
                .filter(|boundary| !boundary.is_empty())
                .map(|expected_boundary| RunsGetResultContinuation { expected_boundary });
        }
        Ok(result)
    });
    row!(table, in METHODS, model, "runs.events", |reads, params, _ctx| {
        let mut page = reads.runs_events(&params).await?;
        // Withhold event types newer than the client's event schema; the cursors stay (#357).
        page.events
            .retain(|event| event_type_readable(event.event_type().as_str(), params.protocol.as_ref()));
        Ok(page)
    });
    row!(table, in METHODS, model, "inputs.list", |reads, params, ctx| {
        let mut result = reads.inputs_list(&params, ctx.list_scope.as_ref()).await?;
        result.pending_revisions = None;
        for input in &mut result.inputs {
            // Only authenticated projections may install these fields, never a legacy read model.
            input.revision = None;
            input.revision_action_id = None;
        }
        Ok(result)
    });
    row!(table, in METHODS, model, "claims.list", |reads, params, ctx| {
        reads.claims_list(&params, ctx.list_scope.as_ref()).await
    });
    row!(table, in METHODS, model, "artifacts.list", |reads, params, ctx| {
        reads.artifacts_list(&params, ctx.list_scope.as_ref()).await
    });
    row!(table, in METHODS, model, "artifacts.get", |reads, params, _ctx| {
        reads.artifacts_get(&params).await
    });
    row!(
        table,
        in METHODS,
        model,
        "workflows.list",
        |reads, WorkflowsListParams {}, _ctx| Ok(reads.workflows_list())
    );
    row!(table, in METHODS, model, "workflows.get", |reads, params, _ctx| {
        reads.workflows_get(&params).await
    });
    row!(table, in METHODS, model, "search", |reads, params, ctx| {
        reads.search(&params, ctx.read_scope).await
    });
    row!(table, in METHODS, model, "runs.recovery", |reads, params, ctx| {
        let principal = ctx.mutation_actor.as_ref().map(|actor| actor.principal_id.as_str());
        let artifacts = ctx.read_scope.is_none_or(|scope| scope.artifacts);
        reads.runs_recovery(&params, principal, artifacts).await
    });
    row!(table, in METHODS, model, "runs.dryRunReport", |reads, params, _ctx| {
        reads.runs_dry_run_report(&params).await
    });
}
