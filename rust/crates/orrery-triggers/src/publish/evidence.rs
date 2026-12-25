//! What a finished address-feedback run recorded, as publication reads it (#1852, experimental flag
//! `feedback-triggers`; design 8 and 9.3): the `report` node's artifact and the `candidate` node's,
//! mapped onto `FeedbackRunEvidence`.
//!
//! Read from the run's artifacts only, and only those this run produced. Fails closed:
//!
//! - No report from this run, or one that is not for the batch (another batch id or head), or that
//!   does not parse: `None`, and nothing is published.
//! - No candidate artifact, one for another batch, run or parent, or a report whose verification
//!   did not pass: no candidate. The reason the candidate node gave, when it gave one, is kept.
//!
//! - Verify receipts: each entry of the report's `verify` list names the `feedback-verify` artifact
//!   the verify step recorded for that vector (B10's `FeedbackVerifyCheck`: the exact argv, the
//!   tree the verify checkout held just before the command and once it exited, the exit code). It
//!   maps to one receipt for the gates (`FeedbackVerifyReceipt`: `argv`, `tree`, `exit_code`) only
//!   when that artifact is this run's, of that kind, named for the entry's vector, parses, gives the
//!   report's exit code, and its tree did not change while the command ran. Anything else maps to a
//!   receipt that matches no approved check, so the gate holds the push (`verify-failed`): a check
//!   is never assumed to be the configured one, nor to have run on the candidate. This reads what
//!   the run recorded; it does not by itself establish who produced it (the verify step's trusted
//!   command grant does, B3/B10).
//! - Provisional: a receipt or candidate of the checkout path says `assurance: "provisional"`
//!   (candidate `v: 2`): its verify ran in a writable checkout whose ignored inputs are not bound,
//!   so a passing check is not proof of what it read. One with no mark (the earlier `v: 1` shape)
//!   is no better. Either is read, and the evidence says `inputs_bound: false`, which the gates hold
//!   as `verify-provisional` (an explicit refusal, with an Attention item, never a push). A mark
//!   this reader does not know does not parse: no receipt, or no candidate.
//! - Input-bound (#2150), only from the bound verify path's own steps (`steps`): a receipt maps
//!   with `assurance: "input-bound"` and its inputs' digest only when it says so with its inputs,
//!   on its tree, and was recorded by the run's one completed `verify` step of node type
//!   `custom:feedback-commands` (not reused from another run), which lists it among its results and
//!   whose own result says `input-bound` with exactly those inputs. The evidence says
//!   `inputs_bound: true` only when every receipt maps so and the candidate says `input-bound` on
//!   that tree, recorded by a completed `custom:feedback-candidate` step that ran here. An artifact
//!   anything else recorded, a mark on the receipt alone, or no `steps` at all: not bound.
//!
//! A step that ran again records a new version of its artifact; the latest version counts.

use orrery_js::json as js;
use orrery_model::{Artifact, FeedbackBatch, FeedbackReasonCode, StepRun, StepStatus};
use orrery_schema::Parse as _;

use super::comment_publisher::{FeedbackCommentItem, FeedbackItemStatus};
use super::gates::{
    FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE, FeedbackPublicationEvidence, FeedbackRunCandidate, FeedbackVerifyReceipt,
};
use super::publication::FeedbackRunEvidence;
use crate::address_feedback::{
    FEEDBACK_REPORT_KIND, FEEDBACK_VERIFY_KIND, FEEDBACK_VERIFY_NODE, feedback_verify_receipt_name,
};
use crate::address_feedback_candidate::{FEEDBACK_CANDIDATE_KIND, FEEDBACK_CANDIDATE_TYPE, FEEDBACK_COMMANDS_TYPE};
use crate::generated::triggers_address_feedback_candidate::FeedbackVerifyInputs;
use crate::generated::triggers_publish_evidence::{
    Candidate, CandidateV1Reason, CandidateV2Assurance, Report, ReportItems, ReportItemsStatus, ReportVerify,
    VerifyCheck, VerifyCheckAssurance,
};

/// Whether `step` completed here, as a step of `node_type`.
fn completed_here(step: &StepRun, node_type: &str) -> bool {
    step.status == StepStatus::Completed && step.reused_from.is_none() && step.node_type == node_type
}

/// Whether `step` recorded `artifact`: it is named as its producer and lists it among its results.
fn recorded(step: &StepRun, artifact: &Artifact) -> bool {
    let listed = |result: &orrery_model::StepResult| result.artifact_ids.contains(&artifact.id);
    artifact.produced_by.step_run_id.as_ref() == Some(&step.id) && step.result.as_ref().is_some_and(listed)
}

/// The bound verify step, with its own inputs: the run's one completed `verify` step says
/// `input-bound` with them.
fn bound_verify<'a>(steps: &[&'a StepRun]) -> Option<(&'a StepRun, FeedbackVerifyInputs)> {
    let mut done = steps
        .iter()
        .filter(|step| step.node_id == FEEDBACK_VERIFY_NODE && step.status == StepStatus::Completed);
    let (Some(step), None) = (done.next(), done.next()) else {
        return None;
    };
    let data = &step
        .result
        .as_ref()
        .filter(|_| completed_here(step, FEEDBACK_COMMANDS_TYPE))?
        .data;
    if data.get("assurance")?.as_str() != Some(FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE) {
        return None;
    }
    let inputs = FeedbackVerifyInputs::parse(data.get("inputs")?).ok()?;
    Some((step, inputs))
}

/// `run_id`'s latest artifact of `kind`.
fn latest<'a>(artifacts: &[&'a Artifact], kind: &str, run_id: &str) -> Option<&'a Artifact> {
    let own = artifacts
        .iter()
        .filter(|a| a.kind == kind && a.produced_by.run_id == run_id);
    // Of two that tie, the first.
    own.copied().reduce(|found, artifact| {
        let is_later = (artifact.version, &artifact.created_at) > (found.version, &found.created_at);
        if is_later { artifact } else { found }
    })
}

/// The check that `entry` of the report names, when its artifact is this run's record of it.
fn verify_check<'a>(
    artifacts: &[&'a Artifact],
    run_id: &str,
    position: usize,
    entry: &ReportVerify,
) -> Option<(&'a Artifact, VerifyCheck)> {
    let artifact = artifacts.iter().find(|artifact| artifact.id == entry.artifact_id)?;
    if entry.index != position as i64
        || artifact.kind != FEEDBACK_VERIFY_KIND
        || artifact.name != feedback_verify_receipt_name(position)
        || artifact.produced_by.run_id != run_id
    {
        return None;
    }
    let check = VerifyCheck::parse(&js::to_value(&artifact.data)).ok()?;
    let unchanged = check.tree_after.as_ref() == Some(&check.tree);
    (check.exit_code == entry.exit_code && unchanged).then_some((*artifact, check))
}

/// The evidence `run_id` recorded for `batch`, or `None` when its report is missing or not for the
/// batch. `steps` are the run's steps, which input-bound evidence must name as its producer.
pub fn feedback_run_evidence<'a>(
    batch: &FeedbackBatch,
    run_id: &str,
    artifacts: impl IntoIterator<Item = &'a Artifact>,
    steps: impl IntoIterator<Item = &'a StepRun>,
) -> Option<FeedbackRunEvidence> {
    let artifacts: Vec<_> = artifacts.into_iter().collect();
    let steps: Vec<_> = steps.into_iter().collect();
    let bound = bound_verify(&steps);
    let report = latest(&artifacts, FEEDBACK_REPORT_KIND, run_id)?;
    let report = Report::parse(&js::to_value(&report.data)).ok()?;
    if report.batch_id != batch.batch_id || report.head_sha != batch.head_sha {
        return None;
    }
    let receipt = |(position, entry): (usize, &ReportVerify)| {
        let Some((artifact, check)) = verify_check(&artifacts, run_id, position, entry) else {
            return FeedbackVerifyReceipt {
                argv: Vec::new(),
                tree: String::new(),
                exit_code: entry.exit_code,
                assurance: None,
                inputs: None,
            };
        };
        let inputs = bound.as_ref().filter(|(step, inputs)| {
            check.assurance == Some(VerifyCheckAssurance::InputBound)
                && check.inputs.as_ref() == Some(inputs)
                && inputs.tree == check.tree
                && recorded(step, artifact)
        });
        FeedbackVerifyReceipt {
            argv: check.argv,
            tree: check.tree,
            exit_code: check.exit_code,
            assurance: inputs.map(|_| FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE.to_owned()),
            inputs: inputs.map(|(_, inputs)| inputs.work.clone()),
        }
    };
    let mut evidence = FeedbackRunEvidence {
        publication: FeedbackPublicationEvidence {
            verify: report.verify.iter().enumerate().map(receipt).collect(),
            candidate: None,
            // Settled below: true only for the bound verify path's own receipts and candidate.
            inputs_bound: false,
        },
        verify_labels: report.verify.into_iter().map(|entry| entry.name).collect(),
        items: report.items.into_iter().map(comment_item).collect(),
        candidate_reason: None,
    };
    if !report.verify_passed {
        evidence.candidate_reason = Some(FeedbackReasonCode::VerifyFailed);
        return Some(evidence);
    }
    let recorded_candidate = latest(&artifacts, FEEDBACK_CANDIDATE_KIND, run_id).and_then(|artifact| {
        let candidate = Candidate::parse(&js::to_value(&artifact.data)).ok()?;
        let is_ours = candidate.batch_id() == batch.batch_id
            && candidate.run_id() == run_id
            && candidate.parent() == batch.head_sha;
        is_ours.then_some((artifact, candidate))
    });
    let made = recorded_candidate
        .as_ref()
        .and_then(|(_, candidate)| candidate.candidate());
    let (Some((artifact, candidate)), Some(commit)) = (&recorded_candidate, made) else {
        let said = recorded_candidate
            .as_ref()
            .and_then(|(_, candidate)| candidate.reason());
        evidence.candidate_reason = Some(match said {
            Some(CandidateV1Reason::VerifyFailed) => FeedbackReasonCode::VerifyFailed,
            Some(CandidateV1Reason::CandidateMismatch) => FeedbackReasonCode::CandidateMismatch,
            Some(CandidateV1Reason::NoCandidate) | None => FeedbackReasonCode::NoCandidate,
        });
        return Some(evidence);
    };
    let receipts = &evidence.publication.verify;
    let says_bound = match candidate {
        Candidate::V1(_) => false,
        Candidate::V2(candidate) => bound.as_ref().is_some_and(|(_, inputs)| {
            candidate.assurance == CandidateV2Assurance::InputBound && candidate.tree.as_ref() == Some(&inputs.tree)
        }),
    };
    let by_its_step = |step: &&StepRun| completed_here(step, FEEDBACK_CANDIDATE_TYPE) && recorded(step, artifact);
    evidence.publication.inputs_bound = says_bound
        && !receipts.is_empty()
        && receipts.iter().all(|receipt| receipt.assurance.is_some())
        && steps.iter().any(by_its_step);
    evidence.publication.candidate = Some(FeedbackRunCandidate {
        commit: commit.to_owned(),
        parent: candidate.parent().to_owned(),
    });
    Some(evidence)
}

fn comment_item(item: ReportItems) -> FeedbackCommentItem {
    FeedbackCommentItem {
        kind: item.kind,
        native_id: item.native_id,
        status: match item.status {
            ReportItemsStatus::Addressed => FeedbackItemStatus::Addressed,
            ReportItemsStatus::Unaddressed => FeedbackItemStatus::Unaddressed,
            ReportItemsStatus::NeedsDecision => FeedbackItemStatus::NeedsDecision,
        },
        note: Some(item.note).filter(|note| !note.is_empty()),
    }
}

#[cfg(test)]
mod tests;
