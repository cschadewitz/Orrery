//! The questions waiting for a person, and the corrections a person gives instead of an answer.

use std::collections::HashMap;
use std::rc::Rc;

use orrery_admission::revision::input::{BoundaryStatus, RevisionBoundary};
use orrery_auth::{MethodContext, MethodTable};
use orrery_base::Result;
use orrery_control::revision_input::{RevisionAuthority, RevisionInputs};
use orrery_js::json::to_value;
use orrery_model::admission_retry::RetryOptions;
use orrery_model::revision_input::{ReplacePendingRevisionCommand, RevisionBoundaryView, RevisionCommand};
use orrery_protocol::generated::revision_input::{
    INPUTS_REPLACE_REVISION_PARAMS_SCHEMA, INPUTS_REVISE_PARAMS_SCHEMA, INPUTS_REVISION_PENDING_PARAMS_SCHEMA,
};
use orrery_protocol::{InputKind, InputsListParams, InputsListResult, OpenInputView, REVISION_BOUNDARY_VIEW_SCHEMA};
use orrery_reads::ReadModel;
use serde::Deserialize;

use super::{MethodSources, row};
use crate::generated::methods::METHODS;
use crate::revisions::{CallerRevisions, InputRestrictions};

/// `inputs.list`.
pub fn add(table: &mut MethodTable, model: &Rc<ReadModel>, sources: &Rc<MethodSources>) {
    let source = (model.clone(), sources.clone());
    row!(table, in METHODS, source, "inputs.list", |(reads, sources), params, call| {
        list(&reads, &sources, params, &call).await
    });
}

async fn list(
    reads: &ReadModel,
    sources: &MethodSources,
    params: InputsListParams,
    call: &MethodContext,
) -> Result<InputsListResult> {
    let mut result = reads.inputs_list(&params, call.list_scope.as_ref()).await?;
    result.pending_revisions = None;
    for input in &mut result.inputs {
        // Only authenticated projections may install these fields, never a legacy read model.
        input.revision = None;
        input.revision_action_id = None;
        input.phone_gate = None;
    }
    let revision_run_ids = (params.revision_run_ids).unwrap_or_else(|| params.run_id.into_iter().collect());
    let restrictions = match &sources.callers {
        Some(callers) => Some(InputRestrictions::begin(callers, call, &result.inputs, &revision_run_ids).await?),
        None => None,
    };
    if let Some(restrictions) = &restrictions {
        result.inputs = restrictions.project(reads, result.inputs).await?;
    }
    if let Some(revisions) = sources.revisions() {
        add_boundaries(&mut result.inputs, &revisions, call).await?;
        result.pending_revisions = Some(revisions.pending(call, &revision_run_ids).await?);
    }
    // Recheck all row and discovery-run visibility after every awaited enrichment. Changed
    // authority refuses the whole response, including protected metadata and omission counts.
    if let Some(restrictions) = &restrictions {
        restrictions.recheck().await?;
    }
    result.waiting = i64::try_from(result.inputs.len()).unwrap_or(i64::MAX);
    Ok(result)
}

/// Say of each open gate which of its options takes a correction, and what for.
async fn add_boundaries(inputs: &mut [OpenInputView], revisions: &CallerRevisions, call: &MethodContext) -> Result<()> {
    let mut boundaries: HashMap<String, Vec<RevisionBoundary>> = HashMap::new();
    for input in inputs {
        if input.kind != InputKind::Decision || input.live.is_some() {
            continue;
        }
        if !boundaries.contains_key(&input.run_id) {
            let read = revisions.boundaries(call, &input.run_id).await?;
            boundaries.insert(input.run_id.clone(), read);
        }
        input.revision = boundary_view(input, &boundaries[&input.run_id]);
    }
    Ok(())
}

/// Ambiguity is not permission to choose a destination. Status and public fields must agree with this
/// exact open input; private journal fields never cross RPC.
fn boundary_view(
    input: &OpenInputView,
    boundaries: &[RevisionBoundary],
) -> Option<orrery_protocol::RevisionBoundaryView> {
    let mut matching = boundaries.iter().filter(|boundary| {
        let target = &boundary.target;
        target.run_id == input.run_id && target.step_run_id == input.step_run_id && target.request_id == input.id
    });
    let boundary = matching.next().filter(|_| matching.next().is_none())?;
    if boundary.status != BoundaryStatus::Waiting {
        return None;
    }
    let view = to_value(&RevisionBoundaryView {
        target: boundary.target.clone(),
        capability: boundary.capability.clone(),
        destination_description: boundary.destination_description.clone(),
    });
    let view: orrery_protocol::RevisionBoundaryView = REVISION_BOUNDARY_VIEW_SCHEMA.read(&view).ok()?;
    let offered = input
        .options
        .iter()
        .any(|option| option.id == view.capability.action_id);
    offered.then_some(view)
}

/// A command and the key it is retried under.
#[derive(Deserialize)]
struct Keyed<C> {
    command: C,
    retry: RetryOptions,
}

#[derive(Deserialize)]
struct Pending {
    target: orrery_model::revision_input::PendingRevisionTarget,
}

/// `inputs.revise` and the rows beside it. Only a daemon with control has `revisions`.
pub fn add_revisions(table: &mut MethodTable, revisions: &CallerRevisions) {
    row!(
        table,
        with & INPUTS_REVISION_PENDING_PARAMS_SCHEMA,
        revisions,
        "inputs.revisionPending",
        |revisions, params, call| {
            let Pending { target } = params;
            revisions.inputs(&call)?.service.read_pending(&target).await
        }
    );
    row!(
        table,
        with & INPUTS_REVISE_PARAMS_SCHEMA,
        revisions,
        "inputs.revise",
        |revisions, params, call| {
            let Keyed::<RevisionCommand> { command, retry } = params;
            let RevisionInputs { service, access } = revisions.inputs(&call)?;
            service
                .submit(&command, retry, Rc::new(RevisionAuthority(access)))
                .await
        }
    );
    row!(
        table,
        with & INPUTS_REPLACE_REVISION_PARAMS_SCHEMA,
        revisions,
        "inputs.replaceRevision",
        |revisions, params, call| {
            let Keyed::<ReplacePendingRevisionCommand> { command, retry } = params;
            let RevisionInputs { service, access } = revisions.inputs(&call)?;
            let authority = Rc::new(RevisionAuthority(access));
            service.replace_pending(&command, retry, authority).await
        }
    );
}
