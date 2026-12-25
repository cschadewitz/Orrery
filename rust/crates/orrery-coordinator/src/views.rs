//! Views the coordinator designs (#1974, U2.3; flags `coordinator` and `agent-ui`, ADR 0014 and
//! ADR 0016): what the action gate adds for `propose_ui_view`.
//!
//! A proposal is never made on the agent's say-so. The gateway reads the spec first, with the
//! validator `ui.views.validate` runs (`validateUiSpec`, pure), and refuses an invalid one back to
//! the model with the validator's issues: nothing is proposed. A valid one becomes an action whose
//! arguments carry, beside the agent's, the daemon's reading of it under `proposed`
//! (`CoordinatorProposedViewSchema`, protocol 2.164): new or revision, the title, every data source
//! it binds once with the permission the catalog says its read needs, and how many notes,
//! components and addressed comments it has. The card draws that, never the spec's rows, and the
//! approval's `argsDigest` binds it with the spec it was read from.
//!
//! Ask once per view. The first proposal of a view in a thread is a card: a new draft, or a revision
//! of a view no approval in this thread covers yet. An executed, ok proposal, decided by the thread's
//! owner, answers with the view it saved (`view_receipt`); from then on that approval covers later
//! `propose_ui_view` calls of the same view in the same thread (`CoordinatorViewGrant`, which the
//! service reads from the journal). Such a call is made at once, as the person's current credential,
//! through the same execute path, with `via` naming the covering action, and journaled with
//! `coveredBy`; its last check, at the guarded dispatch, is that the turn has not ended and the
//! person may still make it. A revision only adds a revision: nothing here keeps, activates, pins,
//! renames or deletes a view, and the person still decides which revision they see.
//!
//! Every save is made under the approver's principal through the coordinator's own route, so the
//! view service records it as an agent's (`author.via`: route `coordinator`, the thread and the
//! action), and the view belongs to the thread.
//!
//! Never: in a turn a watch started (the service refuses it by name, before the gateway), under a
//! mandate (`propose_ui_view` is not among `COORDINATOR_MANDATE_TOOLS`), or on a linked daemon.
//!
//! From packages/daemon/src/coordinator/views.ts.

use orrery_base::{Json, JsonObject};
use orrery_js::{json, regexp, string};
use orrery_model::UI_VIEW_ID_SCHEMA;
use orrery_protocol::agent_ui_limits::canonical_json;
use orrery_protocol::agent_ui_spec::{
    NewerMinor, UiReadNode, UiSpecIssue, UiSpecIssueCode, ui_nodes, ui_spec_sources, validate_ui_spec,
};

use crate::value::{path, without};
use orrery_protocol::{
    COORDINATOR_PROPOSED_VIEW_KEY, CoordinatorProposedView, CoordinatorProposedViewKind, CoordinatorProposedViewSources,
};
use orrery_schema::Parse;

/// The tool a coordinator designs and revises a view with.
pub const PROPOSE_UI_VIEW_TOOL: &str = "propose_ui_view";

/// Whether the tool of `operation` proposes a view (`ui.views.save` as a model calls it).
pub fn proposes_view(operation: &str) -> bool {
    operation == "uiPropose"
}

/// The approval that covers one view in one thread (#1974): the executed, ok proposal, decided by the
/// thread's owner, whose receipt names the view it saved. Read from the journal by the service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorViewGrant {
    pub action_id: String,
    pub view_id: String,
}

fn is_ui_view_id(id: &str) -> bool {
    UI_VIEW_ID_SCHEMA.accepts(&id.into())
}

/// The receipt an approved proposal answers with: the view it saved, as the approver's own.
pub fn view_receipt(view_id: &str) -> String {
    format!("ui-view:{view_id}")
}

/// The view a [`view_receipt`] names, or `None` for any other receipt.
pub fn parse_view_receipt(receipt: Option<&str>) -> Option<&str> {
    let id = receipt?.strip_prefix("ui-view:")?;
    is_ui_view_id(id).then_some(id)
}

/// The view a `ui.views.save` answer names (`view.id`), or `None` when it names none.
pub fn saved_view_id(result: Option<&Json>) -> Option<&str> {
    let id = path(result?, &["view", "id"])?.as_str()?;
    is_ui_view_id(id).then_some(id)
}

/// The most issues a refusal tells the model.
const ISSUES_TOLD: usize = 20;

/// The validator's issues as one bounded line the model can act on: path, code and message each.
pub fn issues_line(issues: &[UiSpecIssue]) -> String {
    let told: Vec<String> = issues
        .iter()
        .take(ISSUES_TOLD)
        .map(|issue| {
            let at = if issue.path.is_empty() { "(spec)" } else { &issue.path };
            let message = regexp!(r"\s+", "g").replace(&issue.message, " ");
            format!(
                "{at}: {} ({})",
                issue.code.as_str(),
                string::slice(&message, 0, Some(160))
            )
        })
        .collect();
    let more = match issues.len().checked_sub(ISSUES_TOLD) {
        Some(more @ 1..) => format!("; and {more} more"),
        _ => String::new(),
    };
    format!("{}{more}", told.join("; "))
}

/// The daemon's reading of a proposal, or the validator's issues when the spec is not a view this
/// daemon would save. Pure: the same arguments always read the same. `args` are the tool's parsed
/// arguments (`UiProposeViewParams`).
pub fn read_proposal(args: &JsonObject) -> Result<CoordinatorProposedView, Vec<UiSpecIssue>> {
    let spec = validate_ui_spec(args.get("spec"), NewerMinor::Refuse)?.spec;
    // Every bound source once, in the order it is first bound, with the permission the catalog says
    // its read needs: the view reads it as the person looking at it, never as the agent.
    let mut sources: Vec<CoordinatorProposedViewSources> = Vec::new();
    for bound in ui_spec_sources(&spec.data) {
        let source = bound.source;
        if sources.iter().any(|known| known.source == source) {
            continue;
        }
        // The writer's validator refuses a source this build does not know, so every one has one.
        let Some(permission) = bound.permission else {
            return Err(vec![UiSpecIssue {
                path: "data".to_owned(),
                code: UiSpecIssueCode::UnknownSource,
                message: format!("the catalog has no source {source}"),
            }]);
        };
        sources.push(CoordinatorProposedViewSources {
            source: source.to_owned(),
            permission: permission.to_owned(),
        });
    }
    let nodes = ui_nodes(&spec.root).map(|entry| entry.node);
    let (mut notes, mut components) = (0, 0);
    for node in nodes {
        components += 1;
        if matches!(node, UiReadNode::Note(_)) {
            notes += 1;
        }
    }
    let view_id = args.get("viewId").and_then(Json::as_str).map(str::to_owned);
    let count = |length: usize| i64::try_from(length).unwrap_or(i64::MAX);
    Ok(CoordinatorProposedView {
        kind: if view_id.is_none() {
            CoordinatorProposedViewKind::New
        } else {
            CoordinatorProposedViewKind::Revision
        },
        expected_revision: view_id
            .is_some()
            .then(|| args.get("expectedRevision").and_then(Json::as_i64))
            .flatten(),
        view_id,
        title: spec.title.clone(),
        sources,
        notes,
        components,
        addresses: count(args.get("addresses").and_then(Json::as_array).map_or(0, Vec::len)),
        spec_bytes: count(string::byte_len(&canonical_json(&json::to_value(&spec)))),
    })
}

/// The arguments a proposal's action stores: the agent's call and, under `proposed`, the daemon's reading.
pub fn with_proposal(call: &JsonObject, proposed: &CoordinatorProposedView) -> JsonObject {
    let mut stored = call.clone();
    stored.insert(COORDINATOR_PROPOSED_VIEW_KEY.to_owned(), json::to_value(proposed));
    stored
}

/// The agent's call a stored proposal was made for: its arguments without the daemon's reading.
pub fn agent_view_args(args: &JsonObject) -> JsonObject {
    without(args, COORDINATOR_PROPOSED_VIEW_KEY)
}

/// Why an approved proposal must not be made as stored, or `None` when it may: the reading the
/// card showed must be there, and reading the approved call again now must give exactly it.
pub fn proposal_changed(record: &JsonObject, call: &JsonObject) -> Option<&'static str> {
    let Some(stored) = record.get(COORDINATOR_PROPOSED_VIEW_KEY) else {
        return Some("the approved proposal carries no reading of the view; nothing was saved");
    };
    let stored = CoordinatorProposedView::parse(stored).ok();
    let now = read_proposal(call).ok();
    (stored.is_none() || stored != now).then_some("the view no longer reads as the card showed it; nothing was saved")
}
