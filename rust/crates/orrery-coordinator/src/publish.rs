//! Publishing a workflow through the coordinator (#1892, C3.2; incubating flag `coordinator`, ADR
//! 0014): what the action gate adds for `publish_workflow_draft`, an `ask-always` action.
//!
//! Publishing changes stored configuration for every later run, so it is always the person's own
//! decision on the reviewed diff, and nothing else decides it: no draft approval covers it, and a
//! mandate never does (`COORDINATOR_ASK_ALWAYS_TOOLS`, refused by the journal's reducer).
//!
//! When the agent asks to publish, naming the draft's revision and the `reviewToken` its review
//! answered, the gateway reviews the draft again itself, as the person, through the draft's own
//! approval in this thread (a covered `workflowDrafts.review`, which writes nothing and is checked
//! against the very draft the approval made or opened). A publish with no such approval, at another
//! revision, or naming a token that is not the review's now, is refused before anything is
//! proposed. Otherwise the action stores, beside the agent's arguments, that review under `reviewed`
//! (`CoordinatorReviewedPublishSchema`): the published text, exactly the bytes publish writes, the
//! versions, the draft's identity (`draftCreatedAt`), the token, and every other file publish writes
//! (`writes`): where the workflow file is, a starter's new templates with their whole text, and the
//! layout sidecar as it is now and as publish writes it. The card draws all of it, and the approval
//! binds all of it by `argsDigest`. A draft whose writes a card cannot draw whole (more new templates
//! than `COORDINATOR_PUBLISH_TEMPLATES_MAX`, or more than an action's arguments hold) is not
//! proposed: the person publishes it in the workflow editor.
//!
//! When the approved call is made, every check is made again, last of all synchronously inside
//! publish's own critical section (the configuration writer lock and the draft's lock), after its
//! last await and before its first write (`publish_check`): the approval is still before its
//! `executeBy`, the approver's current credential may still publish and the approvals still offer it,
//! and the draft is still the approver's, the same draft (`createdAt`), with the same review now
//! (`reviewToken`, which binds the revision, the published file, the written bytes, the templates and
//! the layout), about to write exactly the files the card showed (`writes`). Anything else refuses
//! the call with nothing written and no folder made (`attempted: false`). A publish
//! that answered without asking the check is never reported `ok`: its outcome is `unknown`.
//!
//! From packages/daemon/src/coordinator/publish.ts.

use orrery_base::{Json, JsonObject, json};
use orrery_js::{json, regexp};

use crate::value::{text_of, without};
use orrery_protocol::{
    COORDINATOR_PUBLISH_TEMPLATES_MAX, COORDINATOR_REVIEWED_KEY, CoordinatorReviewedPublish,
    CoordinatorReviewedPublishWrites, WorkflowDraftPublishResult, WorkflowDraftReview,
};
use orrery_schema::Parse;

/// Whether the tool of `operation` publishes a workflow draft, so that its action carries the review
/// it publishes.
pub fn publishes_draft(operation: &str) -> bool {
    operation == "publishWorkflowDraft"
}

/// A publish action's arguments as the agent made the call: without the daemon's review.
pub fn agent_publish_args(args: &JsonObject) -> JsonObject {
    without(args, COORDINATOR_REVIEWED_KEY)
}

/// What [`with_review`] makes of a review.
#[derive(Clone, Debug, PartialEq)]
pub enum WithReview {
    Stored {
        args: JsonObject,
        reviewed: Box<CoordinatorReviewedPublish>,
    },
    /// The draft brings more new templates than a card draws.
    TooMany,
    /// The review cannot be stored (a daemon's answer without its writes included).
    Unusable,
}

/// The arguments a publish action stores: the agent's call and the daemon's review of the draft, with
/// every file it writes.
pub fn with_review(call: &JsonObject, review: &Json, draft_created_at: &str) -> WithReview {
    let (Some(review), Some(workflow_id)) = (WorkflowDraftReview::parse(review).ok(), text_of(call, "workflowId"))
    else {
        return WithReview::Unusable;
    };
    let Some(writes) = review.writes else {
        return WithReview::Unusable;
    };
    if writes.templates.len() as i64 > COORDINATOR_PUBLISH_TEMPLATES_MAX {
        return WithReview::TooMany;
    }
    let Ok(reviewed) = CoordinatorReviewedPublish::parse(&json!({
        "workflowId": workflow_id,
        "revision": review.revision,
        "draftCreatedAt": draft_created_at,
        "baseVersion": review.base_version,
        "nextVersion": review.next_version,
        "baseText": review.base_text,
        "text": review.text,
        "reviewToken": review.review_token,
        "writes": writes,
    })) else {
        return WithReview::Unusable;
    };
    let mut args = call.clone();
    args.insert(COORDINATOR_REVIEWED_KEY.to_owned(), json::to_value(&reviewed));
    WithReview::Stored {
        args,
        reviewed: Box::new(reviewed),
    }
}

/// The review an approved publish action carries, when it is one the agent's call can be made from:
/// the same workflow, revision and token the call names. `None`: the call is not made.
pub fn reviewed_for(record: &JsonObject, call: &JsonObject) -> Option<CoordinatorReviewedPublish> {
    let reviewed = CoordinatorReviewedPublish::parse(record.get(COORDINATOR_REVIEWED_KEY)?).ok()?;
    let named = Some(reviewed.workflow_id.as_str()) == text_of(call, "workflowId")
        && Some(reviewed.revision) == call.get("expectedRevision").and_then(Json::as_i64)
        && Some(reviewed.review_token.as_str()) == text_of(call, "reviewToken");
    named.then_some(reviewed)
}

/// Why an approved publish was refused at its effect boundary, with nothing written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublishRefusal {
    /// `lapsed`, `AUTH_FORBIDDEN`, `DRAFT_REPLACED`, `REVIEW_CHANGED` or `WRITES_CHANGED`.
    pub code: &'static str,
    pub message: &'static str,
}

/// The draft as publish has it at its effect boundary: which draft it is, and its review now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishBoundary {
    pub workflow_id: String,
    pub owner: String,
    pub created_at: String,
    pub review_token: Option<String>,
    /// Every file publish is about to write besides the workflow's text, exactly as it writes it.
    pub writes: Option<CoordinatorReviewedPublishWrites>,
}

/// Whether the approval may still be used, asked at the effect boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublishNow {
    pub due: bool,
    pub may_publish: bool,
}

/// The check an approved publish carries to its effect boundary (see the file comment): `None`
/// when the publish may be made now, or why not. It reads nothing but its arguments.
pub fn publish_check(
    reviewed: &CoordinatorReviewedPublish,
    approver: &str,
    draft: Option<&PublishBoundary>,
    now: PublishNow,
) -> Option<PublishRefusal> {
    let refuse = |code, message| Some(PublishRefusal { code, message });
    if !now.due {
        return refuse("lapsed", "the approval lapsed before the publish was made");
    }
    if !now.may_publish {
        return refuse(
            "AUTH_FORBIDDEN",
            "the approver may no longer publish this workflow through the coordinator",
        );
    }
    let Some(draft) = draft.filter(|draft| {
        draft.workflow_id == reviewed.workflow_id
            && draft.owner == approver
            && draft.created_at == reviewed.draft_created_at
    }) else {
        return refuse(
            "DRAFT_REPLACED",
            "the draft is not the one the person reviewed: it was discarded, replaced or is someone else's",
        );
    };
    if draft.review_token.as_ref() != Some(&reviewed.review_token) {
        return refuse(
            "REVIEW_CHANGED",
            "the draft, the workflow file, its templates or its layout changed since the reviewed diff the person approved",
        );
    }
    // Exactly the files the card showed, with exactly their bytes: no more, no fewer, nothing else.
    if draft.writes.as_ref() != Some(&reviewed.writes) {
        return refuse(
            "WRITES_CHANGED",
            "publish would write files, or bytes, other than the ones the person approved",
        );
    }
    None
}

/// What a [`publish_receipt`] names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishReceipt {
    pub workflow_id: String,
    pub version: String,
    pub activation: String,
    pub generation: String,
}

/// The receipt an approved publish answers with: the workflow, the version it published, how its
/// configuration activation came out, and the generation active after it. `None` for an answer that
/// is not a publish's, or whose parts cannot be named in one receipt.
pub fn publish_receipt(result: Option<&Json>) -> Option<String> {
    let published = WorkflowDraftPublishResult::parse(result?).ok()?;
    let receipt = format!(
        "workflow-published:{}@{}/{}/{}",
        published.workflow_id,
        published.version,
        published.apply.outcome.as_str(),
        published.apply.status.active_generation
    );
    parse_publish_receipt(Some(&receipt)).is_some().then_some(receipt)
}

/// What a [`publish_receipt`] names, or `None` for any other receipt.
pub fn parse_publish_receipt(receipt: Option<&str>) -> Option<PublishReceipt> {
    let named = regexp!(r"^workflow-published:([a-z0-9][a-z0-9-]{0,127})@(\S{1,64})\/([a-z-]{1,32})\/(\S{1,64})$")
        .exec(receipt?)?;
    let part = |index| named.get(index).map(str::to_owned);
    Some(PublishReceipt {
        workflow_id: part(1)?,
        version: part(2)?,
        activation: part(3)?,
        generation: part(4)?,
    })
}
