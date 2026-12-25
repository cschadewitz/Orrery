//! A person's comments on a view (#1972, protocol 2.143; incubating flag `agent-ui`, ADR 0016):
//! `ui.feedback.list` whenever the daemon keeps views, and `ui.feedback.add` and
//! `ui.feedback.resolve` only on a daemon that may write.
//!
//! A comment lives in its view's journal (`view.feedback.added`, `view.feedback.resolved`, #1966),
//! and its id is the id of the event that recorded it. The view service is that journal's one
//! writer, so the three methods are its own (`UiViewService::feedback_list`, `feedback_add`,
//! `feedback_resolve`) and hold what every view method holds: the view is the caller's own, decided
//! from the actor the guard bound to the call, and anyone else's answers as one that does not
//! exist. Reading the comments is `ui.read`, so a proposer reads what the person asked for.
//! Writing and resolving one are the person's own acts: the guard requires `ui.manage`, and the
//! service refuses again any caller without owner authority (`ui_caller`), so a comment is recorded
//! as the person's because the verified call was theirs. The journal refuses a comment from any
//! other author.
//!
//! This module is the method table, the wire shape of a comment, and the one thing the daemon
//! reads from a spec for a comment: which node ids it holds.

use std::collections::HashSet;

use orrery_auth::MethodTable;
use orrery_base::Json;
use orrery_js::json::parse;
use orrery_model::UiViewFeedback;
use orrery_protocol::{
    UI_FEEDBACK_ADD_METHOD, UI_FEEDBACK_ADD_PARAMS_SCHEMA, UI_FEEDBACK_LIST_METHOD, UI_FEEDBACK_LIST_PARAMS_SCHEMA,
    UI_FEEDBACK_RESOLVE_METHOD, UI_FEEDBACK_RESOLVE_PARAMS_SCHEMA, UiViewFeedbackItem,
};

use crate::caller::ui_caller;
use crate::view_methods::add;
use crate::view_service::UiViewService;

pub fn ui_feedback_methods(views: &UiViewService) -> MethodTable {
    let mut table = MethodTable::new();
    add(
        &mut table,
        views,
        UI_FEEDBACK_LIST_METHOD,
        &UI_FEEDBACK_LIST_PARAMS_SCHEMA,
        |views, params, call| async move { views.feedback_list(params, call.mutation_actor.as_ref()).await },
    );
    if !views.writable() {
        return table;
    }
    add(
        &mut table,
        views,
        UI_FEEDBACK_ADD_METHOD,
        &UI_FEEDBACK_ADD_PARAMS_SCHEMA,
        |views, params, call| async move { views.feedback_add(params, Some(&ui_caller(&call)?)).await },
    );
    add(
        &mut table,
        views,
        UI_FEEDBACK_RESOLVE_METHOD,
        &UI_FEEDBACK_RESOLVE_PARAMS_SCHEMA,
        |views, params, call| async move { views.feedback_resolve(params, Some(&ui_caller(&call)?)).await },
    );
    table
}

/// A comment as the journal folds it, as the wire answers it: the same facts, nothing added.
pub fn ui_feedback_item(item: &UiViewFeedback) -> UiViewFeedbackItem {
    UiViewFeedbackItem {
        id: item.id.clone(),
        revision: item.revision,
        node_id: item.node_id.clone(),
        text: item.text.clone(),
        author: item.author.clone(),
        at: item.at.clone(),
        addressed_in: item.addressed_in,
        resolved_at: item.resolved_at.clone(),
    }
}

/// The node ids of a stored spec: what a comment may be anchored to. Read from the spec's own
/// shape (a `root` node, and nodes under `children`) and not through the validator, so a comment
/// can still be anchored on a revision that a newer build's catalog wrote. The text is the
/// journal's sealed canonical JSON, at most 64 KiB; anything else in it answers no ids.
pub fn ui_spec_node_ids(spec: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(parsed) = parse(spec) else { return ids };
    let mut stack: Vec<&Json> = parsed.get("root").into_iter().collect();
    while let Some(node) = stack.pop() {
        let Json::Object(node) = node else { continue };
        if let Some(Json::String(id)) = node.get("id") {
            ids.insert(id.clone());
        }
        if let Some(Json::Array(children)) = node.get("children") {
            stack.extend(children);
        }
    }
    ids
}
