//! Publishing a workflow draft (#1892, `publish.rs`): an `ask-always` action that no draft approval
//! covers. The agent names the revision and the review's token; the gateway reviews the person's draft
//! again itself, through the draft's approval in this thread (a covered review, which writes nothing),
//! and proposes the publish only when that review is the one the agent named. The action stores the
//! review under `reviewed`, with every other file publish writes (a starter's new templates, the layout
//! sidecar): the diff and the write set the card shows and the approval binds. When the approved call is
//! made, publish asks a check inside its own critical section, after its last await and before its first
//! write: still due, the approver's current credential may still publish, and the draft is still theirs,
//! the same draft, with the same review, about to write exactly the files shown. Anything else writes
//! nothing, and makes no folder.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_auth::method::DraftInstance;
use orrery_base::{Json, JsonObject, OrreryError};
use orrery_js::json;
use orrery_model::{COORDINATOR_ACTION_ARGS_MAX, MutationActor};
use orrery_protocol::generated::coordinator::CoordinatorReviewedPublishWrites;
use orrery_protocol::{OPERATOR_TOOLS, OperatorOperation, OperatorToolDefinition};

use super::helpers::{json_bytes, result_refs};
use super::inputs::receipt_of;
use super::routing::HERE;
use super::types::*;
use super::{Approved, CoordinatorGateway, executed, failed_call, gated, refused_lapsed};
use crate::publish::{
    PublishBoundary, PublishNow, PublishRefusal, WithReview, publish_check, reviewed_for, with_review,
};
use crate::schemas;
use crate::value::{get, text_of};

/// The draft as publish has it at its effect boundary, as its check reads it. Files that say anything the
/// check cannot compare are none, which it refuses.
fn boundary_of(draft: &DraftInstance) -> PublishBoundary {
    PublishBoundary {
        workflow_id: draft.workflow_id.clone(),
        owner: draft.owner.clone(),
        created_at: draft.created_at.clone(),
        review_token: draft.review_token.clone(),
        writes: draft.writes.as_ref().and_then(|writes| {
            let read: CoordinatorReviewedPublishWrites = json::from_value(writes.clone()).ok()?;
            (json::to_value(&read) == *writes).then_some(read)
        }),
    }
}

impl CoordinatorGateway {
    /// A publish the agent asked for (#1892): reviewed again now, as the person, through the draft's
    /// approval in this thread, and proposed with that review stored under `reviewed` only when it is
    /// the review the agent named (same revision, same token). Refused, with nothing proposed, when no
    /// approval in this thread covers the person's draft, when the draft is not the one it covers, or
    /// when the draft, the workflow or its templates changed since the agent's review. Never fails.
    /// `here`: the call named `daemon: "here"` (#1899), and the stored action keeps it, as the agent's
    /// call did.
    pub(super) async fn propose_publish(
        &self,
        actor: &MutationActor,
        tool: &OperatorToolDefinition,
        args: &JsonObject,
        scope: Option<&CoordinatorCallScope>,
        here: bool,
    ) -> GatewayCall {
        let workflow_id = text_of(args, "workflowId").unwrap_or_default();
        let refs = || vec![workflow_id.to_owned()];
        let refuse = |answer: GatewayAnswer| GatewayCall::from(answer.with_refs(refs()));
        let uncovered = || {
            refuse(GatewayAnswer::denied(
                "AUTH_FORBIDDEN",
                "no approved draft of this workflow in this thread, or the draft was discarded or replaced since: open_workflow_draft (or create_workflow_draft) asks the person first; then review_workflow_draft, then publish with its reviewToken",
            ))
        };
        let review = OPERATOR_TOOLS
            .iter()
            .find(|tool| tool.operation == OperatorOperation::ReviewWorkflowDraft);
        let grant = scope.and_then(|scope| (scope.draft_grant)(workflow_id));
        let (Some(review), Some(scope), Some(grant)) = (review, scope, grant) else {
            return uncovered();
        };
        let revision = args.get("expectedRevision").cloned().unwrap_or_default();
        let mut asked = JsonObject::new();
        asked.insert("workflowId".to_owned(), workflow_id.into());
        asked.insert("expectedRevision".to_owned(), revision.clone());
        // The review writes nothing, so there is no effect for a turn's end to wait for (`begin`).
        let quiet = CoordinatorCallScope {
            begin: None,
            ..scope.clone()
        };
        let Some(reviewed) = self.covered_draft_call(actor, review, &asked, Some(&quiet)).await else {
            return uncovered();
        };
        let result = match reviewed {
            GatewayAnswer {
                outcome: GatewayOutcome::Ok,
                result,
                ..
            } => result.unwrap_or_default(),
            GatewayAnswer {
                outcome, code, message, ..
            } => {
                let message = message.unwrap_or_else(|| "the draft could not be reviewed; nothing was proposed".into());
                return refuse(GatewayAnswer {
                    code,
                    ..GatewayAnswer::refuse(outcome, "", message)
                });
            }
        };
        if get(&result, "revision") != Some(&revision) || get(&result, "reviewToken") != args.get("reviewToken") {
            return refuse(GatewayAnswer::error(
                "CONFIG_STALE",
                "CONFIG_STALE: the draft, the workflow or the templates it brings changed since that review, or the token is not this draft's review. Call review_workflow_draft again, read the new diff, and publish with its reviewToken. Nothing was proposed.",
            ));
        }
        let mut call = args.clone();
        if here {
            call.insert("daemon".to_owned(), HERE.into());
        }
        // Every file publish writes is on the card, whole; a draft whose writes no card can show whole is
        // the person's to publish in the workflow editor, where they see them.
        let stored = match with_review(&call, &result, &grant.created_at) {
            WithReview::Stored { args, .. } => args,
            WithReview::TooMany => {
                return refuse(GatewayAnswer::denied(
                    "PUBLISH_IN_APP",
                    "this draft brings more new templates than an approval card shows; the person can publish it in the workflow editor instead. Nothing was proposed.",
                ));
            }
            WithReview::Unusable => {
                return refuse(GatewayAnswer::error(
                    "PROTOCOL_MESSAGE",
                    "the daemon returned an invalid review",
                ));
            }
        };
        if json_bytes(&stored) as i64 > COORDINATOR_ACTION_ARGS_MAX {
            return refuse(GatewayAnswer::denied(
                "PUBLISH_IN_APP",
                "this diff, with the templates and layout it writes, is too large for an approval card; the person can publish the draft in the workflow editor instead. Nothing was proposed.",
            ));
        }
        gated(tool, Some(stored))
    }

    /// Make an approved publish (#1892) as the approver: only from the review the person approved, and
    /// only if publish's effect-boundary check finds, inside its lock, that the approval is still due,
    /// the approver may still publish, and the draft is the same draft with the same review. A refused
    /// check writes nothing (`made: false`). A publish that answered without asking the check was not
    /// bound to the review, so its outcome is `Unknown`, never `Ok`. Never fails.
    pub(super) async fn execute_publish(
        &self,
        approved: &Approved<'_>,
        tool: &OperatorToolDefinition,
        record: &JsonObject,
        call: JsonObject,
    ) -> ExecutedAnswer {
        let Approved {
            approver,
            via,
            due,
            key,
            ..
        } = *approved;
        let workflow_id = text_of(&call, "workflowId").unwrap_or_default().to_owned();
        let about = |answer: ExecutedAnswer| answer.with_refs(vec![workflow_id.clone()]);
        let Some(reviewed) = reviewed_for(record, &call) else {
            return about(ExecutedAnswer::refused(
                key,
                "NOT_EXECUTABLE",
                "the approved publish carries no review of this draft; nothing was published",
            ));
        };
        if !due() {
            return about(refused_lapsed(key));
        }
        // What the effect-boundary check came to: whether it was asked, and why it refused, if it did.
        let checked = Rc::new(Cell::new(false));
        let refusal: Rc<RefCell<Option<PublishRefusal>>> = Rc::default();
        let check = {
            let (gateway, approver, tool, due) = (self.clone(), approver.clone(), *tool, due.clone());
            let (checked, refusal) = (checked.clone(), refusal.clone());
            Rc::new(move |draft: Option<&DraftInstance>| {
                checked.set(true);
                let now = PublishNow {
                    due: due(),
                    may_publish: gateway.may_cover(&approver, &tool),
                };
                let draft = draft.map(boundary_of);
                match publish_check(&reviewed, &approver.principal_id, draft.as_ref(), now) {
                    Some(refused) => {
                        refusal.replace(Some(refused));
                        Err(OrreryError::plain(refused.message))
                    }
                    None => Ok(()),
                }
            })
        };
        let answered = self
            .execute_call(CoordinatorExecution {
                approver: approver.clone(),
                method: tool.method().to_owned(),
                params: Json::Object(call),
                via: via.clone(),
                due: due.clone(),
                draft_instance: Some(check),
                write_check: None,
            })
            .await;
        let raw = match answered {
            Ok(raw) => raw,
            Err(error) => {
                // The check refused before publish wrote anything.
                if let Some(refused) = refusal.take() {
                    return about(ExecutedAnswer::refused(key, refused.code, refused.message));
                }
                if error.downcast_ref::<CoordinatorDispatchLapsed>().is_some() {
                    return about(refused_lapsed(key));
                }
                return about(failed_call(&error, true, key));
            }
        };
        let unconfirmed = |code, message| {
            about(ExecutedAnswer::without_result(
                ExecutedOutcome::Unknown,
                true,
                key,
                code,
                message,
            ))
        };
        if !checked.get() {
            return unconfirmed(
                "unbound",
                "publish answered without checking the reviewed draft; the outcome is unconfirmed",
            );
        }
        let Some(safe) = schemas::tool_output(tool, &raw) else {
            return unconfirmed(
                "receipt-malformed",
                "the daemon's answer did not fit the tool's contract; the outcome is unconfirmed",
            );
        };
        let refs = std::iter::once(workflow_id.clone()).chain(result_refs(Some(&safe)));
        let refs = refs.collect::<indexmap::IndexSet<_>>().into_iter().collect();
        executed(safe, refs, receipt_of(tool, &raw, key, &approver.principal_id))
    }
}
