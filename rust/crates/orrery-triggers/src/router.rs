//! The feedback router (#452, #449; experimental flag `feedback-triggers`, #1852): a pure function
//! from one observation, the repository's binding and the pull request's current facts to
//! `Accept`, `Suppress(reason)` or `Drop(reason)`. Design: docs/feedback-triggers.md, "Router".
//!
//! Nothing here reads feedback text. The router sees provider ids, states and the binding, so
//! nothing a reviewer writes (a claimed identity, an instruction, a branch name in prose) can
//! select authority. Every check fails closed: an input it cannot place is refused with a reason,
//! never let through.
//!
//! - `Accept`: the observation joins its pull request's lane.
//! - `Suppress`: kept in the journal and counted, never dispatched.
//! - `Drop`: counted only, never kept. Everything an account that is not enrolled writes is
//!   dropped before any check that would keep it, so a stranger on a public repository cannot
//!   fill the journal, whatever the binding's or the pull request's state. A caller keeps a
//!   `Drop` out of the journal; only its count by reason is recorded.
//!
//! Checks, in order (the first that refuses decides the reason):
//! 1. the event, binding and facts describe one repository and one pull request, by id, and an
//!    inline comment's parent review is the review the comment names, on that pull request. A
//!    mismatch is a caller joining the wrong records: it is dropped, since nothing in it can be
//!    trusted to belong to this binding's journal;
//! 2. the observation is not one of Orrery's own effects (an own comment is named for what it is
//!    whoever posted it, since people and Orrery may share one account). Only conversation
//!    comments can be effects, and only ids Orrery recorded from its own effects match, by event
//!    kind as well as id, so this cannot be filled by a stranger;
//! 3. the author is an enrolled reviewer, by numeric id;
//! 4. the binding is enabled;
//! 5. the pull request is eligible by rule: open, not a draft, its head in the same repository,
//!    its head branch neither the default branch nor a protected pattern, and no opt-out label;
//! 6. the kind and review state can trigger (a submitted `CHANGES_REQUESTED` or `COMMENTED`
//!    review, or an inline comment of one, whose parent review was observed);
//! 7. the observation is not part of the enrollment baseline.
//!
//! [`FEEDBACK_ROUTER_RULE_VERSION`] is recorded on every sealed batch. Any change to what these
//! checks decide takes a new version.

use std::collections::HashSet;

use orrery_model::{
    FeedbackBinding, FeedbackBindingState, FeedbackEvent, FeedbackEventKind, FeedbackEventState, FeedbackReasonCode,
    FeedbackReviewState,
};

use crate::github::{GitHubPullRequestState, IntakeRoute};

/// The version of the rules below. A sealed batch records the version that accepted its events.
pub const FEEDBACK_ROUTER_RULE_VERSION: i64 = 1;

/// The review states that can start a run in v1.
fn triggers(state: FeedbackReviewState) -> bool {
    matches!(
        state,
        FeedbackReviewState::ChangesRequested | FeedbackReviewState::Commented
    )
}

/// A pull request as the provider reported it on the scan that observed the event. Names here
/// (branches) are compared only with the binding's own branch rules; ids decide everything else.
#[derive(Clone, Debug)]
pub struct FeedbackPullRequestFacts {
    /// The repository the pull request belongs to (its base repository).
    pub repository_id: i64,
    pub pr_number: i64,
    /// The provider's node id for the pull request, checked together with the number.
    pub pr_node_id: String,
    pub state: GitHubPullRequestState,
    pub draft: bool,
    /// The head's repository; `None` when the provider no longer has it (a deleted fork).
    pub head_repository_id: Option<i64>,
    /// The head branch's short name (`feature/x`), as the provider reports it.
    pub head_branch: String,
    /// The repository's default branch's short name.
    pub default_branch: String,
    /// The ids of the labels on the pull request.
    pub label_ids: Vec<i64>,
}

/// What Orrery itself wrote to the provider, as recorded from successful effects.
#[derive(Clone, Debug, Default)]
pub struct FeedbackOwnEffects {
    /// The ids of the conversation comments (`issue_comment`) Orrery's own comment effects posted.
    /// Orrery posts no other kind, and the provider numbers each kind on its own, so the router
    /// checks only `issue_comment` events against this set: an inline review comment or a review
    /// whose numeric id happens to be equal is not an effect.
    pub comment_ids: HashSet<i64>,
}

/// The review an inline comment belongs to, as the provider last reported it: its identity
/// together with its state, so the router can check that the state is the state of the review the
/// comment names, on the same pull request. A bare state could belong to any review.
#[derive(Clone, Debug)]
pub struct FeedbackParentReview {
    pub repository_id: i64,
    pub pr_number: i64,
    pub pr_node_id: String,
    /// The provider's numeric id for the review. Must equal the comment's `review_id`.
    pub review_id: i64,
    pub state: FeedbackReviewState,
}

#[derive(Clone, Copy)]
pub struct FeedbackRouteInput<'a> {
    pub event: &'a FeedbackEvent,
    pub binding: &'a FeedbackBinding,
    pub pr: &'a FeedbackPullRequestFacts,
    /// For a `review_comment` only: the review it belongs to, as last observed. Absent when that
    /// review was not observed, which refuses the comment; a review that is not the one the comment
    /// names, or not on the same pull request, drops it as a mismatch. Given for any other kind, it
    /// is a mismatch too.
    pub parent_review: Option<&'a FeedbackParentReview>,
    pub own_effects: &'a FeedbackOwnEffects,
}

/// The verdict, under the rules of [`FEEDBACK_ROUTER_RULE_VERSION`].
pub type FeedbackRoute = IntakeRoute;

/// Whether `branch` matches a protected-branch pattern. A pattern without `*` matches exactly;
/// each `*` matches any run of characters, `/` included, so `release/*` also protects
/// `release/1.0/hotfix`. Broader than a path glob on purpose: a protected pattern errs towards
/// protecting.
pub fn protected_branch_matches(branch: &str, pattern: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return branch == pattern;
    };
    let mut parts = rest.split('*');
    let last = parts.next_back().unwrap_or_default();
    let ends = branch.strip_prefix(first).and_then(|branch| branch.strip_suffix(last));
    let Some(mut between) = ends else { return false };
    // The leftmost match of each part leaves the most for the parts after it.
    parts.all(|part| match between.split_once(part) {
        _ if part.is_empty() => true,
        Some((_, after)) => {
            between = after;
            true
        }
        None => false,
    })
}

/// Why `pr` is not eligible under `binding`, or `None` when it is. Exposed for the batcher, which
/// re-checks eligibility on the refetched pull request before sealing.
pub fn feedback_pull_request_ineligibility(
    binding: &FeedbackBinding,
    pr: &FeedbackPullRequestFacts,
) -> Option<FeedbackReasonCode> {
    let is_protected = |pattern: &String| protected_branch_matches(&pr.head_branch, pattern);
    if pr.state != GitHubPullRequestState::Open {
        Some(FeedbackReasonCode::PrNotOpen)
    } else if pr.draft {
        Some(FeedbackReasonCode::PrDraft)
    } else if pr.head_repository_id != Some(binding.repository_id) {
        Some(FeedbackReasonCode::PrFork)
    } else if pr.head_branch == pr.default_branch {
        Some(FeedbackReasonCode::PrDefaultBranch)
    } else if binding.protected_branches.iter().any(is_protected) {
        Some(FeedbackReasonCode::PrProtectedBranch)
    } else if binding
        .opt_out_label_id
        .is_some_and(|label| pr.label_ids.contains(&label))
    {
        Some(FeedbackReasonCode::PrOptOutLabel)
    } else {
        None
    }
}

/// Route one observation. Pure: the same input always gives the same answer.
pub fn route_feedback_event(input: FeedbackRouteInput<'_>) -> FeedbackRoute {
    let FeedbackRouteInput {
        event,
        binding,
        pr,
        parent_review: parent,
        own_effects,
    } = input;
    let suppress = FeedbackRoute::Suppress;
    let mismatch = FeedbackRoute::Drop(FeedbackReasonCode::RepositoryMismatch);

    // 1. One repository, one pull request, by id. A mismatch is a caller joining the wrong
    //    records; nothing about it can be trusted, so it is counted and never kept.
    if event.source.provider != binding.provider
        || event.source.binding_id != binding.binding_id
        || event.source.repository_id != binding.repository_id
        || pr.repository_id != binding.repository_id
        || event.subject.pr_number != pr.pr_number
        || event.subject.pr_node_id != pr.pr_node_id
    {
        return mismatch;
    }
    let is_parent = |parent: &FeedbackParentReview| {
        event.kind == FeedbackEventKind::ReviewComment
            && Some(parent.review_id) == event.review_id
            && parent.repository_id == binding.repository_id
            && parent.pr_number == pr.pr_number
            && parent.pr_node_id == pr.pr_node_id
    };
    if parent.is_some_and(|parent| !is_parent(parent)) {
        return mismatch;
    }

    // 2. Orrery's own output. Only conversation comments can be effects; the ids are numbered per
    //    kind, so a review or an inline comment with an equal id is never one.
    if event.kind == FeedbackEventKind::IssueComment && own_effects.comment_ids.contains(&event.native_id) {
        return suppress(FeedbackReasonCode::OwnEffect);
    }

    // 3. The author, by numeric id only. A login is never compared. Before every check that keeps
    //    the observation, so an account that is not enrolled is only ever counted.
    if !binding.reviewers.iter().any(|reviewer| reviewer.id == event.actor.id) {
        return FeedbackRoute::Drop(FeedbackReasonCode::ActorNotEnrolled);
    }

    // 4. The binding.
    match binding.state {
        FeedbackBindingState::Enabled => {}
        FeedbackBindingState::Suspended => return suppress(FeedbackReasonCode::BindingSuspended),
        FeedbackBindingState::Disabled | FeedbackBindingState::Enrolling => {
            return suppress(FeedbackReasonCode::BindingDisabled);
        }
    }

    // 5. The pull request.
    if let Some(ineligible) = feedback_pull_request_ineligibility(binding, pr) {
        return suppress(ineligible);
    }

    // 6. What can trigger. The parent, when present, was checked above to be this comment's review.
    let state = match event.kind {
        FeedbackEventKind::Review => event.review_state,
        FeedbackEventKind::ReviewComment => parent.map(|parent| parent.state),
        FeedbackEventKind::IssueComment => return suppress(FeedbackReasonCode::KindUnsupported),
    };
    if !state.is_some_and(triggers) {
        return suppress(FeedbackReasonCode::ReviewStateUnsupported);
    }

    match event.state {
        FeedbackEventState::Accepted => FeedbackRoute::Accept,
        // 7. The baseline is never dispatched.
        FeedbackEventState::Baseline => suppress(FeedbackReasonCode::Baseline),
        // An observation already replaced, gone or refused stays where it is.
        _ => suppress(event.reason.unwrap_or(FeedbackReasonCode::KindUnsupported)),
    }
}

#[cfg(test)]
mod tests;
