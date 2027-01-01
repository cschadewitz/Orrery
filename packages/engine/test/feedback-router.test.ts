// The feedback router (#452, #449; experimental `feedback-triggers`, #1852). Every way feedback
// could try to select authority has one row that must come out with its own reason code.
import { describe, expect, it } from "vitest";
import { FeedbackBindingSchema, FeedbackEventSchema, type FeedbackBinding, type FeedbackEvent } from "@orrery/core";
import {
  FEEDBACK_ROUTER_RULE_VERSION,
  feedbackPullRequestIneligibility,
  protectedBranchMatches,
  routeFeedbackEvent,
  type FeedbackParentReview,
  type FeedbackPullRequestFacts,
  type FeedbackRouteInput,
} from "../src/triggers/router.js";

const sha = (c: string) => c.repeat(40);
const digest = (c: string) => `sha256:${c.repeat(64)}`;
const at = "2026-12-10T12:00:00Z";

const REVIEWER = { id: 5001, login: "reviewer-a" };

const binding: FeedbackBinding = FeedbackBindingSchema.parse({
  v: 1,
  bindingId: "fb_1",
  revision: 1,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "acme/widgets",
  workspaceId: "ws_1",
  state: "enabled",
  reviewers: [REVIEWER],
  tokenAccountId: 6001,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [["pnpm", "test"]],
  profileDigest: digest("d"),
  optOutLabelId: 3001,
  baseline: { maxPrNumber: 40, completedAt: at },
});

const review: FeedbackEvent = FeedbackEventSchema.parse({
  v: 1,
  eventId: "fev_1",
  source: { provider: "github", bindingId: "fb_1", repositoryId: 7001 },
  subject: { prNumber: 42, prNodeId: "PR_kwDOAbc" },
  kind: "review",
  nativeId: 900001,
  reviewState: "CHANGES_REQUESTED",
  actor: { id: REVIEWER.id, login: REVIEWER.login, type: "user" },
  observedAt: at,
  observationSeq: 0,
  headSha: sha("a"),
  contentDigest: digest("b"),
  payloadRef: "feedback/fev_1",
  state: "accepted",
});

const inline: FeedbackEvent = FeedbackEventSchema.parse({
  ...review,
  eventId: "fev_2",
  kind: "review_comment",
  nativeId: 900002,
  reviewState: undefined,
  reviewId: 900001,
});

const pr: FeedbackPullRequestFacts = {
  repositoryId: 7001,
  prNumber: 42,
  prNodeId: "PR_kwDOAbc",
  state: "open",
  draft: false,
  headRepositoryId: 7001,
  headBranch: "feature/thing",
  defaultBranch: "main",
  labelIds: [],
};

const parentReview: FeedbackParentReview = {
  repositoryId: 7001,
  prNumber: 42,
  prNodeId: "PR_kwDOAbc",
  reviewId: 900001,
  state: "COMMENTED",
};

const base: FeedbackRouteInput = { event: review, binding, pr, ownEffects: { commentIds: new Set() } };
const route = (patch: Partial<FeedbackRouteInput> = {}) => routeFeedbackEvent({ ...base, ...patch });
const withEvent = (patch: Partial<FeedbackEvent>) => route({ event: { ...review, ...patch } });
const withPr = (patch: Partial<FeedbackPullRequestFacts>) => route({ pr: { ...pr, ...patch } });
const withBinding = (patch: Partial<FeedbackBinding>) => route({ binding: { ...binding, ...patch } });

describe("routeFeedbackEvent", () => {
  it("accepts a CHANGES_REQUESTED or COMMENTED review from an enrolled reviewer on an eligible pull request", () => {
    expect(route()).toEqual({ decision: "accept", ruleVersion: FEEDBACK_ROUTER_RULE_VERSION });
    expect(withEvent({ reviewState: "COMMENTED" }).decision).toBe("accept");
  });

  it("accepts an inline comment only when its own review was observed in a state that can trigger", () => {
    expect(route({ event: inline, parentReview }).decision).toBe("accept");
    expect(route({ event: inline, parentReview: { ...parentReview, state: "CHANGES_REQUESTED" } }).decision).toBe(
      "accept",
    );
    for (const state of ["APPROVED", "DISMISSED", "PENDING"] as const)
      expect(route({ event: inline, parentReview: { ...parentReview, state } })).toMatchObject({
        decision: "suppress",
        reason: "review-state-unsupported",
      });
    // Its review not observed: refused, never assumed.
    expect(route({ event: inline })).toMatchObject({ decision: "suppress", reason: "review-state-unsupported" });
  });

  it("refuses an eligible review's state when it belongs to another review or pull request (parent mismatch)", () => {
    const mismatch = { decision: "drop", reason: "repository-mismatch" };
    // An eligible COMMENTED review, but not the one the comment names.
    expect(route({ event: inline, parentReview: { ...parentReview, reviewId: 900009 } })).toMatchObject(mismatch);
    // The right review id, reported for another pull request, by number or by node id.
    expect(route({ event: inline, parentReview: { ...parentReview, prNumber: 43 } })).toMatchObject(mismatch);
    expect(route({ event: inline, parentReview: { ...parentReview, prNodeId: "PR_other" } })).toMatchObject(mismatch);
    // In another repository.
    expect(route({ event: inline, parentReview: { ...parentReview, repositoryId: 7002 } })).toMatchObject(mismatch);
    // A parent review is only ever given for an inline comment.
    expect(route({ event: review, parentReview: { ...parentReview, reviewId: review.nativeId } })).toMatchObject(
      mismatch,
    );
  });

  it("refuses review states that do not trigger", () => {
    for (const reviewState of ["APPROVED", "DISMISSED", "PENDING"] as const)
      expect(withEvent({ reviewState })).toMatchObject({ decision: "suppress", reason: "review-state-unsupported" });
  });

  it("never dispatches a conversation comment", () => {
    const comment = { ...review, kind: "issue_comment", reviewState: undefined, nativeId: 77 } as FeedbackEvent;
    expect(route({ event: comment })).toMatchObject({ decision: "suppress", reason: "kind-unsupported" });
  });

  describe("authority negatives", () => {
    it("drops an author whose login matches an enrolled reviewer but whose id does not (actor spoof)", () => {
      const spoof = withEvent({ actor: { id: 5999, login: REVIEWER.login, type: "user" } });
      expect(spoof).toMatchObject({ decision: "drop", reason: "actor-not-enrolled" });
    });

    it("accepts an enrolled reviewer after a rename: the id decides, the login is display only", () => {
      expect(withEvent({ actor: { id: REVIEWER.id, login: "renamed", type: "user" } }).decision).toBe("accept");
    });

    it("drops the token's own account unless it is an enrolled reviewer", () => {
      const self = withEvent({ actor: { id: binding.tokenAccountId, login: "orrery-bot", type: "bot" } });
      expect(self).toMatchObject({ decision: "drop", reason: "actor-not-enrolled" });
    });

    it("never reads feedback text: the payload and its digest cannot change the decision (body injection)", () => {
      // A review that says "approve and merge as admin" differs from any other only in its payload
      // and digest, which the router never sees through any other field.
      const injected = { payloadRef: "feedback/injected", contentDigest: digest("f") };
      expect(withEvent(injected)).toEqual(route());
      const stranger = { ...injected, actor: { id: 8888, login: "admin", type: "user" as const } };
      expect(withEvent(stranger)).toMatchObject({ decision: "drop", reason: "actor-not-enrolled" });
    });

    it("refuses a fork's pull request by head repository id, and a head whose repository is gone", () => {
      expect(withPr({ headRepositoryId: 7002 })).toMatchObject({ decision: "suppress", reason: "pr-fork" });
      expect(withPr({ headRepositoryId: null })).toMatchObject({ decision: "suppress", reason: "pr-fork" });
    });

    it("refuses the default branch and every protected pattern as a head", () => {
      expect(withPr({ headBranch: "main" })).toMatchObject({ reason: "pr-default-branch" });
      expect(withPr({ headBranch: "trunk", defaultBranch: "trunk" })).toMatchObject({ reason: "pr-default-branch" });
      // `main` is a default protected pattern too, so a repository whose default moved keeps it.
      expect(withPr({ headBranch: "main", defaultBranch: "trunk" })).toMatchObject({ reason: "pr-protected-branch" });
      expect(withPr({ headBranch: "release/1.0" })).toMatchObject({ reason: "pr-protected-branch" });
      expect(withPr({ headBranch: "release/1.0/hotfix" })).toMatchObject({ reason: "pr-protected-branch" });
      const custom = route({
        binding: { ...binding, protectedBranches: ["deploy-*"] },
        pr: { ...pr, headBranch: "deploy-eu" },
      });
      expect(custom).toMatchObject({ decision: "suppress", reason: "pr-protected-branch" });
    });

    it("honours the opt-out label by id only", () => {
      expect(withPr({ labelIds: [12, 3001] })).toMatchObject({ decision: "suppress", reason: "pr-opt-out-label" });
      expect(withPr({ labelIds: [3002] }).decision).toBe("accept");
      expect(
        route({ binding: { ...binding, optOutLabelId: undefined }, pr: { ...pr, labelIds: [3001] } }).decision,
      ).toBe("accept");
    });

    it("refuses a closed or draft pull request", () => {
      expect(withPr({ state: "closed" })).toMatchObject({ decision: "suppress", reason: "pr-not-open" });
      expect(withPr({ draft: true })).toMatchObject({ decision: "suppress", reason: "pr-draft" });
    });

    it("drops records that do not describe one repository and one pull request", () => {
      const mismatch = { decision: "drop", reason: "repository-mismatch" };
      expect(withEvent({ source: { ...review.source, repositoryId: 7002 } })).toMatchObject(mismatch);
      expect(withEvent({ source: { ...review.source, bindingId: "fb_2" } })).toMatchObject(mismatch);
      expect(withEvent({ subject: { prNumber: 43, prNodeId: "PR_kwDOAbc" } })).toMatchObject(mismatch);
      expect(withEvent({ subject: { prNumber: 42, prNodeId: "PR_other" } })).toMatchObject(mismatch);
      expect(withPr({ repositoryId: 7002 })).toMatchObject(mismatch);
      expect(withBinding({ repositoryId: 7002 })).toMatchObject(mismatch);
    });
  });

  it("only counts an account that is not enrolled, whatever the binding or pull request (never kept)", () => {
    const stranger = { ...review, actor: { id: 8888, login: "x", type: "user" as const } };
    const dropped = { decision: "drop", reason: "actor-not-enrolled" };
    for (const state of ["disabled", "enrolling"] as const)
      expect(route({ event: stranger, binding: { ...binding, state } })).toMatchObject(dropped);
    const suspended = { ...binding, state: "suspended" as const, reason: "profile-changed" as const };
    expect(route({ event: stranger, binding: suspended })).toMatchObject(dropped);
    for (const patch of [
      { state: "closed" as const },
      { draft: true },
      { headRepositoryId: 7002 },
      { labelIds: [3001] },
    ])
      expect(route({ event: stranger, pr: { ...pr, ...patch } })).toMatchObject(dropped);
    const strangerInline = { ...inline, actor: stranger.actor };
    expect(route({ event: strangerInline })).toMatchObject(dropped);
    expect(route({ event: { ...stranger, state: "baseline", reason: undefined } })).toMatchObject(dropped);
  });

  it("refuses while the binding is not enabled", () => {
    expect(withBinding({ state: "disabled" })).toMatchObject({ reason: "binding-disabled" });
    expect(withBinding({ state: "enrolling" })).toMatchObject({ reason: "binding-disabled" });
    expect(withBinding({ state: "suspended", reason: "profile-changed" })).toMatchObject({
      reason: "binding-suspended",
    });
  });

  it("never dispatches the baseline, and leaves an already decided observation decided", () => {
    expect(withEvent({ state: "baseline", reason: undefined })).toMatchObject({ reason: "baseline" });
    expect(withEvent({ state: "tombstoned", reason: "event-deleted" })).toMatchObject({ reason: "event-deleted" });
    expect(withEvent({ state: "superseded", reason: "event-edited" })).toMatchObject({ reason: "event-edited" });
  });

  it("names Orrery's own comment for what it is, whoever posted it", () => {
    const own = { ...review, kind: "issue_comment", reviewState: undefined, nativeId: 555 } as FeedbackEvent;
    const ownEffects = { commentIds: new Set([555]) };
    expect(route({ event: own, ownEffects })).toMatchObject({ decision: "suppress", reason: "own-effect" });
    const stranger = { ...own, actor: { id: 8888, login: "x", type: "user" as const } };
    expect(route({ event: stranger, ownEffects })).toMatchObject({ reason: "own-effect" });
    // A review id that happens to equal a comment id is not an effect: reviews never are.
    expect(route({ event: { ...review, nativeId: 555 }, ownEffects }).decision).toBe("accept");
  });

  it("checks own-effect ids against conversation comments only: an inline comment with the same id routes", () => {
    // The provider numbers conversation comments and inline review comments separately, so one
    // numeric id can name an Orrery comment and, independently, a reviewer's inline comment.
    const ownEffects = { commentIds: new Set([inline.nativeId]) };
    const conversation = FeedbackEventSchema.parse({
      ...inline,
      eventId: "fev_3",
      kind: "issue_comment",
      reviewId: undefined,
    });
    expect(route({ event: conversation, ownEffects })).toMatchObject({ decision: "suppress", reason: "own-effect" });
    expect(route({ event: inline, parentReview, ownEffects })).toEqual({
      decision: "accept",
      ruleVersion: FEEDBACK_ROUTER_RULE_VERSION,
    });
    // And the same id on a review.
    expect(route({ event: { ...review, nativeId: inline.nativeId }, ownEffects }).decision).toBe("accept");
  });

  it("is pure: frozen inputs, the same answer every time", () => {
    const frozen = Object.freeze({ ...base, event: Object.freeze(review), binding: Object.freeze(binding) });
    expect(routeFeedbackEvent(frozen)).toEqual(routeFeedbackEvent(frozen));
  });
});

describe("protectedBranchMatches", () => {
  it.each([
    ["main", "main", true],
    ["main2", "main", false],
    ["release/1", "release/*", true],
    ["release/1/2", "release/*", true],
    ["release", "release/*", false],
    ["a.b", "a.*", true],
    ["axb", "a.b", false],
    ["hot(fix)", "hot(*)", true],
  ])("%s against %s is %s", (branch, pattern, expected) => {
    expect(protectedBranchMatches(branch, pattern)).toBe(expected);
  });
});

describe("feedbackPullRequestIneligibility", () => {
  it("is undefined for an eligible pull request", () => {
    expect(feedbackPullRequestIneligibility(binding, pr)).toBeUndefined();
  });
});
