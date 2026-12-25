//! Generated from packages/protocol/src/claims.ts by rust/schema-export. Do not edit.

use orrery_schema::Schema;
use serde::Deserialize;
use serde::Serialize;

use super::status::DisplayStatus;
use super::views::WorkItemView;

pub const CLAIMS_LIST_METHOD: &str = "claims.list";

pub const CLAIMS_RELEASE_METHOD: &str = "claims.release";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimOwnerView {
    pub run_id: String,
    /// The owning run's name, when its log is still there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The step's status: `running`, or `waiting` while its turn is held for a person.
    pub status: DisplayStatus,
    /// True when no log for `runId` exists any more - the store was rolled back under the claim.
    pub missing: bool,
    /// True when the claim may be released without `--force`: the owner cannot resume.
    pub releasable: bool,
}

impl ClaimOwnerView {
    /// The fields without a default. The others have theirs.
    pub fn new(run_id: String, status: DisplayStatus, missing: bool, releasable: bool) -> Self {
        Self {
            run_id,
            name: None,
            status,
            missing,
            releasable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimView {
    pub work_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item: Option<WorkItemView>,
    /// The branch of the owning run's fan-out that holds it; a second branch is not the owner.
    pub branch: String,
    /// The step run that took the claim. Informational - a later attempt of the same node still owns it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_run_id: Option<String>,
    pub claimed_at: String,
    pub owner: ClaimOwnerView,
}

impl ClaimView {
    /// The fields without a default. The others have theirs.
    pub fn new(work_item_id: String, branch: String, claimed_at: String, owner: ClaimOwnerView) -> Self {
        Self {
            work_item_id,
            work_item: None,
            branch,
            step_run_id: None,
            claimed_at,
            owner,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimsListParams {
    /// Only the claims this run holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimsListResult {
    /// Oldest claim first.
    pub claims: Vec<ClaimView>,
    pub as_of: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimsReleaseParams {
    pub work_item_id: String,
    /// Release even though the owning run could still resume. Without it a live, paused or
    /// waiting owner is refused with `RUN_STATE` and that run's status, which is the same
    /// refusal `orrery claims release` gives and the same one `ClaimView.owner.releasable`
    /// predicts - so a client can grey the action out rather than call it and be told.
    pub force: bool,
}

impl ClaimsReleaseParams {
    /// The fields without a default. The others have theirs.
    pub fn new(work_item_id: String) -> Self {
        Self {
            work_item_id,
            force: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimsReleaseResult {
    /// The claim as it stood when it was taken away, with the owner it was taken from.
    pub claim: ClaimView,
    /// What releasing did *not* fix, in words, when there is something. The claim decides who
    /// may launch the item; the item's own status is projected from the owning run's log, and a
    /// dead run's log never moves on - so an item left `in-progress` is still treated as running
    /// by the scheduler. `orrery claims release` prints exactly this to stderr; a client shows it
    /// rather than letting a person wonder why the item did not become ready.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub as_of: String,
}

impl ClaimsReleaseResult {
    /// The fields without a default. The others have theirs.
    pub fn new(claim: ClaimView, as_of: String) -> Self {
        Self {
            claim,
            note: None,
            as_of,
        }
    }
}

/// `ClaimOwnerViewSchema`
pub static CLAIM_OWNER_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 186);
/// `ClaimViewSchema`
pub static CLAIM_VIEW_SCHEMA: Schema = Schema::at(&super::GRAPH, 187);
/// `ClaimsListParamsSchema`
pub static CLAIMS_LIST_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 188);
/// `ClaimsListResultSchema`
pub static CLAIMS_LIST_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 190);
/// `ClaimsReleaseParamsSchema`
pub static CLAIMS_RELEASE_PARAMS_SCHEMA: Schema = Schema::at(&super::GRAPH, 192);
/// `ClaimsReleaseResultSchema`
pub static CLAIMS_RELEASE_RESULT_SCHEMA: Schema = Schema::at(&super::GRAPH, 193);
orrery_schema::parsed!(ClaimOwnerView, CLAIM_OWNER_VIEW_SCHEMA);
orrery_schema::parsed!(ClaimView, CLAIM_VIEW_SCHEMA);
orrery_schema::parsed!(ClaimsListParams, CLAIMS_LIST_PARAMS_SCHEMA);
orrery_schema::parsed!(ClaimsListResult, CLAIMS_LIST_RESULT_SCHEMA);
orrery_schema::parsed!(ClaimsReleaseParams, CLAIMS_RELEASE_PARAMS_SCHEMA);
orrery_schema::parsed!(ClaimsReleaseResult, CLAIMS_RELEASE_RESULT_SCHEMA);
