//! What a thread's executed approvals cover, what a watch's turn may call, and the readings of an
//! action's arguments and answers.

use std::cmp::Ordering;

use orrery_base::{Json, JsonObject};
use orrery_js::{regexp, string};
use orrery_model::coordinator::{CoordinatorAction, CoordinatorMandate, CoordinatorThread};
use orrery_model::*;
use orrery_protocol::{
    CoordinatorActionsDecideParamsApproveNarrow, OPERATOR_TOOLS, OperatorToolAudience, OperatorToolDefinition,
    OperatorToolDraftApproval, OperatorToolEffect,
};
use orrery_schema::Parse;

use crate::gateway::{
    CoordinatorDaemonGrant, CoordinatorDraftGrant, is_first_use, parse_draft_receipt, parse_link_receipt,
};
use crate::memory::CoordinatorMemoryTool;
use crate::views::{CoordinatorViewGrant, PROPOSE_UI_VIEW_TOOL, parse_view_receipt};

const DRAFT_DISCARD_TOOL: &str = "discard_workflow_draft";
/// Publishing a draft (#1892): once made, the draft is gone, and so is the approval that covered it.
pub(super) const DRAFT_PUBLISH_TOOL: &str = "publish_workflow_draft";

fn definition(tool: &str) -> Option<&'static OperatorToolDefinition> {
    OPERATOR_TOOLS.iter().find(|definition| definition.name == tool)
}

/// The draft tools whose executed approval covers the draft they made or opened (#1891).
fn grants_draft(tool: &str) -> bool {
    definition(tool).is_some_and(|tool| tool.draft_approval == Some(OperatorToolDraftApproval::Grants))
}

/// Every workflow draft tool: a create, open, discard or publish of one, made as an action, ends a read
/// approval.
pub(super) fn is_draft_tool(tool: &str) -> bool {
    [DRAFT_DISCARD_TOOL, DRAFT_PUBLISH_TOOL].contains(&tool)
        || definition(tool).is_some_and(|tool| tool.draft_approval.is_some())
}

pub(super) fn draft_epoch_key(thread_id: &str, workflow_id: &str) -> String {
    format!("{thread_id}\0{workflow_id}")
}

/// The text `name` holds in an action's arguments.
pub(super) fn argument<'a>(args: Option<&'a JsonObject>, name: &str) -> Option<&'a str> {
    args?.get(name)?.as_str()
}

/// `thread`'s executed actions that `matches`, in the order the calls were made (calls of a thread are
/// made one at a time, under its action lock).
fn executed(thread: &CoordinatorThread, matches: impl Fn(&CoordinatorAction) -> bool) -> Vec<&CoordinatorAction> {
    let started = |action: &CoordinatorAction| action.started_at.clone().unwrap_or_default();
    let actions = thread.actions.values();
    let mut executed: Vec<_> = actions
        .filter(|action| action.status == CoordinatorActionStatus::Executed && matches(action))
        .collect();
    executed.sort_by(|a, b| string::locale_compare(&started(a), &started(b)));
    executed
}

/// Whether the call was made, went well, and was approved by the thread's owner.
fn approved_ok(thread: &CoordinatorThread, action: &CoordinatorAction) -> bool {
    action.outcome == Some(CoordinatorActionOutcome::Ok) && action.decided_by.as_deref() == Some(&*thread.owner)
}

/// The approval that covers `workflow_id`'s draft in `thread` (#1891): the latest executed, ok create or
/// open of it, decided by the thread's owner, whose receipt names the draft it made or opened, with no
/// executed discard or publish of it after. The gateway still checks it against the draft as it is now.
pub fn draft_grant(thread: &CoordinatorThread, workflow_id: &str) -> Option<CoordinatorDraftGrant> {
    let mut grant = None;
    let of_workflow = |action: &CoordinatorAction| argument(action.args.as_ref(), "workflowId") == Some(workflow_id);
    for action in executed(thread, of_workflow) {
        if [DRAFT_DISCARD_TOOL, DRAFT_PUBLISH_TOOL].contains(&&*action.tool) {
            // A discard or publish that may have been made ends the approval before it, whatever came after.
            if action.outcome != Some(CoordinatorActionOutcome::Failed) {
                grant = None;
            }
            continue;
        }
        if !grants_draft(&action.tool) || !approved_ok(thread, action) {
            continue;
        }
        let draft = parse_draft_receipt(action.receipt.as_deref());
        if let Some(draft) = draft.filter(|draft| draft.workflow_id == workflow_id) {
            grant = Some(CoordinatorDraftGrant {
                action_id: action.id.clone(),
                workflow_id: draft.workflow_id,
                created_at: draft.created_at,
            });
        }
    }
    grant
}

/// The approval that covers view `view_id` in `thread` (#1974): the latest executed, ok `propose_ui_view`
/// action, decided by the thread's owner, whose receipt names that view (the one its call saved as the
/// approver's own). Nothing ends it but the thread's closing: a view has no discard here, and a view the
/// person deleted refuses a revision of its own accord. The view service still checks the view is the
/// person's at the save.
pub fn view_grant(thread: &CoordinatorThread, view_id: &str) -> Option<CoordinatorViewGrant> {
    let proposed = |action: &CoordinatorAction| action.tool == PROPOSE_UI_VIEW_TOOL && approved_ok(thread, action);
    let mut proposals = executed(thread, proposed).into_iter();
    let latest = proposals.rfind(|action| parse_view_receipt(action.receipt.as_deref()) == Some(view_id))?;
    Some(CoordinatorViewGrant {
        action_id: latest.id.clone(),
        view_id: view_id.to_owned(),
    })
}

/// The first-use approval of linked daemon `daemon` in `thread` (#1899): the latest executed, ok first use
/// of it (`is_first_use`), decided by the thread's owner, with the store its receipt names (the one its
/// call verified there). Every routed call checks that daemon still names that store.
pub fn daemon_grant(thread: &CoordinatorThread, daemon: &str) -> Option<CoordinatorDaemonGrant> {
    let first_use = |action: &CoordinatorAction| {
        is_first_use(action.args.as_ref()) && action.daemon.as_deref() == Some(daemon) && approved_ok(thread, action)
    };
    executed(thread, first_use).into_iter().rev().find_map(|action| {
        let link = parse_link_receipt(action.receipt.as_deref()).filter(|link| link.daemon == daemon)?;
        Some(CoordinatorDaemonGrant {
            action_id: action.id.clone(),
            daemon: link.daemon,
            target: link.target,
        })
    })
}

/// Why `tool` may not be called in a turn a watch started (#1895), or `None` when it may: reads,
/// `memory_search`, `notify_user` and `watch_run` (which sets nothing there), and the tools a mandate can
/// cover, which reach the action path only to be decided by a mandate or refused. Never a draft tool (its
/// approval would make it at once), an `ask-always` tool, a mandate request or a memory write.
pub(super) fn watch_turn_refusal(tool: &str) -> Option<&'static str> {
    const READ_ONLY: &str = "a turn a watch started may only read and call notify_user";
    // A view (#1974) is designed only when a person asked: never in a turn nobody asked for, not even a
    // revision an approval in the thread covers, and no mandate covers one.
    if tool == PROPOSE_UI_VIEW_TOOL {
        return Some(
            "a turn a watch started never proposes a view, not even a revision an approval covers; a person asks for one",
        );
    }
    if [COORDINATOR_NOTIFY_TOOL, COORDINATOR_WATCH_TOOL, "memory_search"].contains(&tool) {
        return None;
    }
    if CoordinatorMemoryTool::named(tool).is_some() || COORDINATOR_MANDATE_NEVER_COVERS.contains(&tool) {
        return Some(READ_ONLY);
    }
    let offered = |definition: &&OperatorToolDefinition| {
        matches!(
            definition.audience,
            OperatorToolAudience::All | OperatorToolAudience::Coordinator
        )
    };
    // Unknown: the gateway answers it as no such tool.
    let definition = definition(tool).filter(offered)?;
    let allowed = definition.draft_approval.is_none()
        && (definition.effect == OperatorToolEffect::Read || COORDINATOR_MANDATE_TOOLS.contains(&tool));
    (!allowed).then_some(READ_ONLY)
}

/// The run and step a held `message_agent` action named (#1888).
pub(super) struct HeldTarget<'a> {
    pub run_id: &'a str,
    pub step_run_id: &'a str,
}

pub(super) fn held_target(action: &CoordinatorAction) -> Option<HeldTarget<'_>> {
    let args = action.args.as_ref();
    Some(HeldTarget {
        run_id: argument(args, "runId")?,
        step_run_id: argument(args, "stepRunId")?,
    })
}

/// The actor a mandate's calls are made as: its approver, with the credential they granted it with.
pub(super) fn mandate_approver(mandate: &CoordinatorMandate) -> MutationActor {
    let mut approver = MutationActor::new(mandate.approver.clone());
    approver.credential_id = Some(mandate.credential_id.clone());
    approver
}

/// A mandate request narrowed by the person's approval (#1894): the same series with at most the count
/// and time asked; `None` when `narrow` asks for more, or the request cannot be read.
pub(super) fn narrow_request(
    args: &JsonObject,
    narrow: Option<&CoordinatorActionsDecideParamsApproveNarrow>,
) -> Option<CoordinatorMandateRequest> {
    let mut request = CoordinatorMandateRequest::parse(&Json::Object(args.clone())).ok()?;
    let max_actions = narrow
        .and_then(|narrow| narrow.max_actions)
        .unwrap_or(request.max_actions);
    let minutes = narrow.and_then(|narrow| narrow.expires_in_minutes);
    let expires_in_minutes = minutes.unwrap_or(request.expires_in_minutes);
    if max_actions > request.max_actions || expires_in_minutes > request.expires_in_minutes {
        return None;
    }
    request.max_actions = max_actions;
    request.expires_in_minutes = expires_in_minutes;
    Some(request)
}

/// The run an admission's answer names, once it was accepted: what a mandate's run tools may act on.
pub(super) fn admitted_run(result: Option<&Json>) -> Vec<String> {
    let state = |answer: &Json| answer.get("state").and_then(Json::as_str).map(str::to_owned);
    let Some(answer) = result.filter(|result| result.is_object() || result.is_array()) else {
        return Vec::new();
    };
    let inner = match answer.get("result") {
        Some(inner) if state(answer).as_deref() == Some("resolved") && (inner.is_object() || inner.is_array()) => inner,
        _ => answer,
    };
    let run_id = inner.get("runId").and_then(Json::as_str);
    let named =
        run_id.filter(|run_id| state(inner).as_deref() == Some("accepted") && regexp!(r"^[^\s]{1,256}$").test(run_id));
    named.map(str::to_owned).into_iter().collect()
}

/// A mandate's order among a thread's: by when it was granted, then by id.
pub(super) fn granted_first(a: &CoordinatorMandate, b: &CoordinatorMandate) -> Ordering {
    use orrery_model::coordinator::coordinator_instant;
    let at = |mandate: &CoordinatorMandate| coordinator_instant(&mandate.granted_at);
    at(a).cmp(&at(b)).then_with(|| string::compare(&a.id, &b.id))
}
