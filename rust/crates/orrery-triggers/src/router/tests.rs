//! packages/engine/test/feedback-router.test.ts: every way feedback could try to select authority
//! has one row that must come out with its own reason code.

use orrery_model::{FeedbackActor, FeedbackActorType, FeedbackEventSubject};
use pretty_assertions::assert_eq;

use super::*;
use crate::testing::lanes::{digest, review_event};

use FeedbackReasonCode as Reason;
use IntakeRoute::{Accept, Drop, Suppress};

const REVIEWER: i64 = 5001;

fn binding() -> FeedbackBinding {
    FeedbackBinding {
        opt_out_label_id: Some(3001),
        ..crate::testing::lanes::binding()
    }
}

fn review() -> FeedbackEvent {
    review_event(42, 900_001)
}

fn inline() -> FeedbackEvent {
    FeedbackEvent {
        event_id: "fev_2".to_owned(),
        kind: FeedbackEventKind::ReviewComment,
        native_id: 900_002,
        review_state: None,
        review_id: Some(900_001),
        ..review()
    }
}

fn pr() -> FeedbackPullRequestFacts {
    FeedbackPullRequestFacts {
        repository_id: 7001,
        pr_number: 42,
        pr_node_id: "PR_42".to_owned(),
        state: GitHubPullRequestState::Open,
        draft: false,
        head_repository_id: Some(7001),
        head_branch: "feature/thing".to_owned(),
        default_branch: "main".to_owned(),
        label_ids: vec![],
    }
}

fn parent_review() -> FeedbackParentReview {
    FeedbackParentReview {
        repository_id: 7001,
        pr_number: 42,
        pr_node_id: "PR_42".to_owned(),
        review_id: 900_001,
        state: FeedbackReviewState::Commented,
    }
}

/// The records one observation is routed by.
struct Input {
    event: FeedbackEvent,
    binding: FeedbackBinding,
    pr: FeedbackPullRequestFacts,
    parent: Option<FeedbackParentReview>,
    own: FeedbackOwnEffects,
}

/// The route of a review that is accepted, after `change`.
fn route(change: impl FnOnce(&mut Input)) -> FeedbackRoute {
    let mut input = Input {
        event: review(),
        binding: binding(),
        pr: pr(),
        parent: None,
        own: FeedbackOwnEffects::default(),
    };
    change(&mut input);
    route_feedback_event(FeedbackRouteInput {
        event: &input.event,
        binding: &input.binding,
        pr: &input.pr,
        parent_review: input.parent.as_ref(),
        own_effects: &input.own,
    })
}

/// The route of an inline comment whose review was observed, after `change`.
fn route_inline(change: impl FnOnce(&mut FeedbackParentReview)) -> FeedbackRoute {
    let mut parent = parent_review();
    change(&mut parent);
    route(|input| (input.event, input.parent) = (inline(), Some(parent)))
}

fn someone(id: i64, login: &str) -> FeedbackActor {
    FeedbackActor {
        id,
        login: login.to_owned(),
        r#type: FeedbackActorType::User,
    }
}

const NOT_TRIGGERING: [FeedbackReviewState; 3] = [
    FeedbackReviewState::Approved,
    FeedbackReviewState::Dismissed,
    FeedbackReviewState::Pending,
];

#[test]
fn accepts_a_submitted_review_of_an_enrolled_reviewer_on_an_eligible_pull_request() {
    assert_eq!(route(|_| {}), Accept);
    assert_eq!(
        route(|input| input.event.review_state = Some(FeedbackReviewState::Commented)),
        Accept
    );
}

#[test]
fn accepts_an_inline_comment_only_when_its_review_was_observed_in_a_state_that_can_trigger() {
    assert_eq!(route_inline(|_| {}), Accept);
    assert_eq!(
        route_inline(|parent| parent.state = FeedbackReviewState::ChangesRequested),
        Accept
    );
    for state in NOT_TRIGGERING {
        let refused = route_inline(|parent| parent.state = state);
        assert_eq!(refused, Suppress(Reason::ReviewStateUnsupported));
    }
    // Its review not observed: refused, never assumed.
    assert_eq!(
        route(|input| input.event = inline()),
        Suppress(Reason::ReviewStateUnsupported)
    );
}

#[test]
fn refuses_an_eligible_state_that_belongs_to_another_review_or_pull_request() {
    let mismatch = Drop(Reason::RepositoryMismatch);
    // An eligible COMMENTED review, but not the one the comment names.
    assert_eq!(route_inline(|parent| parent.review_id = 900_009), mismatch);
    // The right review id, reported for another pull request, by number or by node id.
    assert_eq!(route_inline(|parent| parent.pr_number = 43), mismatch);
    assert_eq!(
        route_inline(|parent| parent.pr_node_id = "PR_other".to_owned()),
        mismatch
    );
    // In another repository.
    assert_eq!(route_inline(|parent| parent.repository_id = 7002), mismatch);
    // A parent review is only ever given for an inline comment.
    assert_eq!(route(|input| input.parent = Some(parent_review())), mismatch);
}

#[test]
fn refuses_review_states_that_do_not_trigger() {
    for state in NOT_TRIGGERING {
        let refused = route(|input| input.event.review_state = Some(state));
        assert_eq!(refused, Suppress(Reason::ReviewStateUnsupported));
    }
}

/// A conversation comment with this id.
fn comment(native_id: i64) -> FeedbackEvent {
    FeedbackEvent {
        kind: FeedbackEventKind::IssueComment,
        review_state: None,
        native_id,
        ..review()
    }
}

#[test]
fn never_dispatches_a_conversation_comment() {
    assert_eq!(
        route(|input| input.event = comment(77)),
        Suppress(Reason::KindUnsupported)
    );
}

#[test]
fn an_author_is_an_id_never_a_login() {
    let from = |id, login| route(|input| input.event.actor = someone(id, login));
    let dropped = Drop(Reason::ActorNotEnrolled);
    assert_eq!(from(5999, "reviewer-a"), dropped);
    // A renamed reviewer: the login is display only.
    assert_eq!(from(REVIEWER, "renamed"), Accept);
    // The token's own account, unless it is an enrolled reviewer.
    assert_eq!(from(binding().token_account_id, "orrery-bot"), dropped);
}

#[test]
fn never_reads_feedback_text() {
    // A review that says "approve and merge as admin" differs from any other only in its payload
    // and digest, which the router never sees through any other field.
    let inject = |input: &mut Input| {
        input.event.payload_ref = Some("feedback/injected".to_owned());
        input.event.content_digest = digest("f");
    };
    assert_eq!(route(inject), Accept);
    let stranger = route(|input| {
        inject(input);
        input.event.actor = someone(8888, "admin");
    });
    assert_eq!(stranger, Drop(Reason::ActorNotEnrolled));
}

#[test]
fn refuses_a_fork_by_head_repository_id_and_a_head_whose_repository_is_gone() {
    for head in [Some(7002), None] {
        let refused = route(|input| input.pr.head_repository_id = head);
        assert_eq!(refused, Suppress(Reason::PrFork));
    }
}

#[test]
fn refuses_the_default_branch_and_every_protected_pattern_as_a_head() {
    let on = |head: &str, default: &str| {
        route(|input| {
            head.clone_into(&mut input.pr.head_branch);
            default.clone_into(&mut input.pr.default_branch);
        })
    };
    assert_eq!(on("main", "main"), Suppress(Reason::PrDefaultBranch));
    assert_eq!(on("trunk", "trunk"), Suppress(Reason::PrDefaultBranch));
    // `main` is a default protected pattern too, so a repository whose default moved keeps it.
    for protected in ["main", "release/1.0", "release/1.0/hotfix"] {
        assert_eq!(
            on(protected, "trunk"),
            Suppress(Reason::PrProtectedBranch),
            "{protected}"
        );
    }
    let custom = route(|input| {
        input.binding.protected_branches = vec!["deploy-*".to_owned()];
        input.pr.head_branch = "deploy-eu".to_owned();
    });
    assert_eq!(custom, Suppress(Reason::PrProtectedBranch));
}

#[test]
fn honours_the_opt_out_label_by_id_only() {
    let labelled = |labels: &[i64]| route(|input| input.pr.label_ids = labels.to_vec());
    assert_eq!(labelled(&[12, 3001]), Suppress(Reason::PrOptOutLabel));
    assert_eq!(labelled(&[3002]), Accept);
    let without = route(|input| {
        input.binding.opt_out_label_id = None;
        input.pr.label_ids = vec![3001];
    });
    assert_eq!(without, Accept);
}

#[test]
fn refuses_a_closed_or_draft_pull_request() {
    let closed = route(|input| input.pr.state = GitHubPullRequestState::Closed);
    assert_eq!(closed, Suppress(Reason::PrNotOpen));
    assert_eq!(route(|input| input.pr.draft = true), Suppress(Reason::PrDraft));
}

#[test]
fn drops_records_that_do_not_describe_one_repository_and_one_pull_request() {
    let subject = |number, node: &str| FeedbackEventSubject {
        pr_number: number,
        pr_node_id: node.to_owned(),
    };
    let mismatches = [
        route(|input| input.event.source.repository_id = 7002),
        route(|input| input.event.source.binding_id = "fb_2".to_owned()),
        route(|input| input.event.subject = subject(43, "PR_42")),
        route(|input| input.event.subject = subject(42, "PR_other")),
        route(|input| input.pr.repository_id = 7002),
        route(|input| input.binding.repository_id = 7002),
    ];
    for (row, route) in mismatches.into_iter().enumerate() {
        assert_eq!(route, Drop(Reason::RepositoryMismatch), "row {row}");
    }
}

#[test]
fn only_counts_an_account_that_is_not_enrolled_whatever_the_binding_or_pull_request() {
    let stranger = |change: fn(&mut Input)| {
        route(|input| {
            change(input);
            input.event.actor = someone(8888, "x");
        })
    };
    let kept = [
        stranger(|input| input.binding.state = FeedbackBindingState::Disabled),
        stranger(|input| input.binding.state = FeedbackBindingState::Enrolling),
        stranger(|input| input.binding.state = FeedbackBindingState::Suspended),
        stranger(|input| input.pr.state = GitHubPullRequestState::Closed),
        stranger(|input| input.pr.draft = true),
        stranger(|input| input.pr.head_repository_id = Some(7002)),
        stranger(|input| input.pr.label_ids = vec![3001]),
        stranger(|input| input.event = inline()),
        stranger(|input| input.event.state = FeedbackEventState::Baseline),
    ];
    for (row, route) in kept.into_iter().enumerate() {
        assert_eq!(route, Drop(Reason::ActorNotEnrolled), "row {row}");
    }
}

#[test]
fn refuses_while_the_binding_is_not_enabled() {
    for (state, reason) in [
        (FeedbackBindingState::Disabled, Reason::BindingDisabled),
        (FeedbackBindingState::Enrolling, Reason::BindingDisabled),
        (FeedbackBindingState::Suspended, Reason::BindingSuspended),
    ] {
        assert_eq!(route(|input| input.binding.state = state), Suppress(reason));
    }
}

#[test]
fn never_dispatches_the_baseline_and_leaves_a_decided_observation_decided() {
    for (state, reason, decided) in [
        (FeedbackEventState::Baseline, None, Reason::Baseline),
        (
            FeedbackEventState::Tombstoned,
            Some(Reason::EventDeleted),
            Reason::EventDeleted,
        ),
        (
            FeedbackEventState::Superseded,
            Some(Reason::EventEdited),
            Reason::EventEdited,
        ),
    ] {
        let route = route(|input| (input.event.state, input.event.reason) = (state, reason));
        assert_eq!(route, Suppress(decided));
    }
}

#[test]
fn names_orrerys_own_comment_for_what_it_is_whoever_posted_it() {
    let own = |id| FeedbackOwnEffects {
        comment_ids: [id].into(),
    };
    let own_effect = Suppress(Reason::OwnEffect);
    assert_eq!(
        route(|input| (input.event, input.own) = (comment(555), own(555))),
        own_effect
    );
    let stranger = route(|input| {
        (input.event, input.own) = (comment(555), own(555));
        input.event.actor = someone(8888, "x");
    });
    assert_eq!(stranger, own_effect);
    // The provider numbers conversation comments, inline comments and reviews separately, so one
    // numeric id can name an Orrery comment and, independently, a reviewer's review or comment.
    assert_eq!(
        route(|input| (input.event.native_id, input.own) = (555, own(555))),
        Accept
    );
    let inline = route(|input| {
        (input.event, input.parent) = (inline(), Some(parent_review()));
        input.own = own(input.event.native_id);
    });
    assert_eq!(inline, Accept);
}

#[test]
fn matches_a_protected_branch() {
    for (branch, pattern, expected) in [
        ("main", "main", true),
        ("main2", "main", false),
        ("release/1", "release/*", true),
        ("release/1/2", "release/*", true),
        ("release", "release/*", false),
        ("a.b", "a.*", true),
        ("axb", "a.b", false),
        ("hot(fix)", "hot(*)", true),
        // More than one `*`, and parts that may not overlap: as the TypeScript's `^a.*b.*c$`.
        ("a1b2c", "a*b*c", true),
        ("abc", "a*b*c", true),
        ("a1c2b", "a*b*c", false),
        ("aba", "ab*ba", false),
        ("abba", "ab*ba", true),
        ("xaab", "x*ab*b", false),
        ("x\ny", "x*y", true),
        ("anything", "**", true),
    ] {
        assert_eq!(
            protected_branch_matches(branch, pattern),
            expected,
            "{branch} {pattern}"
        );
    }
}

#[test]
fn an_eligible_pull_request_has_no_reason() {
    assert_eq!(feedback_pull_request_ineligibility(&binding(), &pr()), None);
}
