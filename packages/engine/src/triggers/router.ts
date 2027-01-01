/**
 * The feedback router (#452, #449; experimental flag `feedback-triggers`, #1852): a pure function
 * from one observation, the repository's binding and the pull request's current facts to
 * `accept`, `suppress(reason)` or `drop(reason)`. Design: docs/feedback-triggers.md, "Router".
 *
 * Nothing here reads feedback text. The router sees provider ids, states and the binding, so
 * nothing a reviewer writes (a claimed identity, an instruction, a branch name in prose) can
 * select authority. Every check fails closed: an input it cannot place is refused with a reason,
 * never let through.
 *
 * - `accept`: the observation joins its pull request's lane.
 * - `suppress`: kept in the journal and counted, never dispatched.
 * - `drop`: counted only, never kept. Everything an account that is not enrolled writes is
 *   dropped before any check that would keep it, so a stranger on a public repository cannot
 *   fill the journal, whatever the binding's or the pull request's state. A caller keeps a
 *   `drop` out of the journal; only its count by reason is recorded.
 *
 * Checks, in order (the first that refuses decides the reason):
 * 1. the event, binding and facts describe one repository and one pull request, by id, and an
 *    inline comment's parent review is the review the comment names, on that pull request. A
 *    mismatch is a caller joining the wrong records: it is dropped, since nothing in it can be
 *    trusted to belong to this binding's journal;
 * 2. the observation is not one of Orrery's own effects (an own comment is named for what it is
 *    whoever posted it, since people and Orrery may share one account). Only conversation
 *    comments can be effects, and only ids Orrery recorded from its own effects match, by event
 *    kind as well as id, so this cannot be filled by a stranger;
 * 3. the author is an enrolled reviewer, by numeric id;
 * 4. the binding is enabled;
 * 5. the pull request is eligible by rule: open, not a draft, its head in the same repository,
 *    its head branch neither the default branch nor a protected pattern, and no opt-out label;
 * 6. the kind and review state can trigger (a submitted `CHANGES_REQUESTED` or `COMMENTED`
 *    review, or an inline comment of one, whose parent review was observed);
 * 7. the observation is not part of the enrollment baseline.
 *
 * `FEEDBACK_ROUTER_RULE_VERSION` is recorded on every sealed batch. Any change to what these
 * checks decide takes a new version.
 */
import type {
  FeedbackBinding,
  FeedbackEvent,
  FeedbackReasonCode,
  FeedbackReviewState,
  GitHubNumericId,
} from "@orrery/core";

/** The version of the rules below. A sealed batch records the version that accepted its events. */
export const FEEDBACK_ROUTER_RULE_VERSION = 1;

/** The review states that can start a run in v1. */
const TRIGGER_REVIEW_STATES: ReadonlySet<FeedbackReviewState> = new Set(["CHANGES_REQUESTED", "COMMENTED"]);

/**
 * A pull request as the provider reported it on the scan that observed the event. Names here
 * (branches) are compared only with the binding's own branch rules; ids decide everything else.
 */
export interface FeedbackPullRequestFacts {
  /** The repository the pull request belongs to (its base repository). */
  readonly repositoryId: GitHubNumericId;
  readonly prNumber: GitHubNumericId;
  /** The provider's node id for the pull request, checked together with the number. */
  readonly prNodeId: string;
  readonly state: "open" | "closed";
  readonly draft: boolean;
  /** The head's repository; `null` when the provider no longer has it (a deleted fork). */
  readonly headRepositoryId: GitHubNumericId | null;
  /** The head branch's short name (`feature/x`), as the provider reports it. */
  readonly headBranch: string;
  /** The repository's default branch's short name. */
  readonly defaultBranch: string;
  /** The ids of the labels on the pull request. */
  readonly labelIds: readonly GitHubNumericId[];
}

/** What Orrery itself wrote to the provider, as recorded from successful effects. */
export interface FeedbackOwnEffects {
  /**
   * The ids of the conversation comments (`issue_comment`) Orrery's own comment effects posted.
   * Orrery posts no other kind, and the provider numbers each kind on its own, so the router
   * checks only `issue_comment` events against this set: an inline review comment or a review
   * whose numeric id happens to be equal is not an effect.
   */
  readonly commentIds: ReadonlySet<GitHubNumericId>;
}

/**
 * The review an inline comment belongs to, as the provider last reported it: its identity
 * together with its state, so the router can check that the state is the state of the review the
 * comment names, on the same pull request. A bare state could belong to any review.
 */
export interface FeedbackParentReview {
  readonly repositoryId: GitHubNumericId;
  readonly prNumber: GitHubNumericId;
  readonly prNodeId: string;
  /** The provider's numeric id for the review. Must equal the comment's `reviewId`. */
  readonly reviewId: GitHubNumericId;
  readonly state: FeedbackReviewState;
}

export interface FeedbackRouteInput {
  readonly event: FeedbackEvent;
  readonly binding: FeedbackBinding;
  readonly pr: FeedbackPullRequestFacts;
  /**
   * For a `review_comment` only: the review it belongs to, as last observed. Absent when that
   * review was not observed, which refuses the comment; a review that is not the one the comment
   * names, or not on the same pull request, drops it as a mismatch. Given for any other kind, it
   * is a mismatch too.
   */
  readonly parentReview?: FeedbackParentReview;
  readonly ownEffects: FeedbackOwnEffects;
}

export type FeedbackRoute =
  | { readonly decision: "accept"; readonly ruleVersion: number }
  | { readonly decision: "suppress" | "drop"; readonly reason: FeedbackReasonCode; readonly ruleVersion: number };

const accept: FeedbackRoute = { decision: "accept", ruleVersion: FEEDBACK_ROUTER_RULE_VERSION };
const suppress = (reason: FeedbackReasonCode): FeedbackRoute => ({
  decision: "suppress",
  reason,
  ruleVersion: FEEDBACK_ROUTER_RULE_VERSION,
});
const drop = (reason: FeedbackReasonCode): FeedbackRoute => ({
  decision: "drop",
  reason,
  ruleVersion: FEEDBACK_ROUTER_RULE_VERSION,
});

/**
 * Whether `branch` matches a protected-branch pattern. A pattern without `*` matches exactly;
 * each `*` matches any run of characters, `/` included, so `release/*` also protects
 * `release/1.0/hotfix`. Broader than a path glob on purpose: a protected pattern errs towards
 * protecting.
 */
export function protectedBranchMatches(branch: string, pattern: string): boolean {
  if (!pattern.includes("*")) return branch === pattern;
  const parts = pattern.split("*").map((part) => part.replace(/[.+?^${}()|[\]\\]/g, "\\$&"));
  return new RegExp(`^${parts.join(".*")}$`, "s").test(branch);
}

/**
 * Why `pr` is not eligible under `binding`, or `undefined` when it is. Exposed for the batcher,
 * which re-checks eligibility on the refetched pull request before sealing.
 */
export function feedbackPullRequestIneligibility(
  binding: Pick<FeedbackBinding, "repositoryId" | "protectedBranches" | "optOutLabelId">,
  pr: FeedbackPullRequestFacts,
): FeedbackReasonCode | undefined {
  if (pr.state !== "open") return "pr-not-open";
  if (pr.draft) return "pr-draft";
  if (pr.headRepositoryId !== binding.repositoryId) return "pr-fork";
  if (pr.headBranch === pr.defaultBranch) return "pr-default-branch";
  if (binding.protectedBranches.some((pattern) => protectedBranchMatches(pr.headBranch, pattern)))
    return "pr-protected-branch";
  if (binding.optOutLabelId !== undefined && pr.labelIds.includes(binding.optOutLabelId)) return "pr-opt-out-label";
  return undefined;
}

/** Route one observation. Pure: the same input always gives the same answer. */
export function routeFeedbackEvent(input: FeedbackRouteInput): FeedbackRoute {
  const { event, binding, pr } = input;

  // 1. One repository, one pull request, by id. A mismatch is a caller joining the wrong
  //    records; nothing about it can be trusted, so it is counted and never kept.
  if (
    event.source.provider !== binding.provider ||
    event.source.bindingId !== binding.bindingId ||
    event.source.repositoryId !== binding.repositoryId ||
    pr.repositoryId !== binding.repositoryId ||
    event.subject.prNumber !== pr.prNumber ||
    event.subject.prNodeId !== pr.prNodeId
  )
    return drop("repository-mismatch");
  const parent = input.parentReview;
  if (
    parent !== undefined &&
    (event.kind !== "review_comment" ||
      parent.reviewId !== event.reviewId ||
      parent.repositoryId !== binding.repositoryId ||
      parent.prNumber !== pr.prNumber ||
      parent.prNodeId !== pr.prNodeId)
  )
    return drop("repository-mismatch");

  // 2. Orrery's own output. Only conversation comments can be effects; the ids are numbered per
  //    kind, so a review or an inline comment with an equal id is never one.
  if (event.kind === "issue_comment" && input.ownEffects.commentIds.has(event.nativeId)) return suppress("own-effect");

  // 3. The author, by numeric id only. A login is never compared. Before every check that keeps
  //    the observation, so an account that is not enrolled is only ever counted.
  if (!binding.reviewers.some((reviewer) => reviewer.id === event.actor.id)) return drop("actor-not-enrolled");

  // 4. The binding.
  if (binding.state === "suspended") return suppress("binding-suspended");
  if (binding.state !== "enabled") return suppress("binding-disabled");

  // 5. The pull request.
  const ineligible = feedbackPullRequestIneligibility(binding, pr);
  if (ineligible) return suppress(ineligible);

  // 6. What can trigger.
  if (event.kind === "review") {
    if (event.reviewState === undefined || !TRIGGER_REVIEW_STATES.has(event.reviewState))
      return suppress("review-state-unsupported");
  } else if (event.kind === "review_comment") {
    // `parent`, when present, was checked above to be this comment's review.
    if (parent === undefined || !TRIGGER_REVIEW_STATES.has(parent.state)) return suppress("review-state-unsupported");
  } else return suppress("kind-unsupported");

  // 7. The baseline is never dispatched.
  if (event.state === "baseline") return suppress("baseline");
  // An observation already replaced, gone or refused stays where it is.
  if (event.state !== "accepted") return suppress(event.reason ?? "kind-unsupported");

  return accept;
}
