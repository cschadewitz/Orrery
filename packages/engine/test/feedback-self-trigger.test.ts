/**
 * Self-trigger suppression (#1852, design 9.4) with one GitHub account shared by the reviewer and
 * Orrery: Orrery's own comment is recognized by its recorded id, or by being the exact comment of
 * a comment effect the outbox holds for this pull request (publisher account, stored digest and
 * verified tag together), never by its author alone; a quoted tag, a tagged body from another
 * pull request, a review, or an inline comment under the same account stay feedback.
 */
import { describe, expect, it } from "vitest";
import { FeedbackBindingSchema, FeedbackEventSchema, type FeedbackEvent } from "@orrery/core";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import {
  CommentPublisher,
  feedbackOwnEffects,
  renderFeedbackComment,
  type FeedbackCommentPort,
} from "../src/triggers/publish/index.js";
import {
  routeFeedbackEvent,
  type FeedbackParentReview,
  type FeedbackPullRequestFacts,
} from "../src/triggers/router.js";

const KEY = Buffer.alloc(32, 9);
const SHARED = { id: 5001, login: "casey" };
const at = "2026-12-10T12:00:00Z";
const digest = (c: string) => `sha256:${c.repeat(64)}`;

// The token's own account is also the enrolled reviewer: identity cannot separate them.
const binding = FeedbackBindingSchema.parse({
  v: 1,
  bindingId: "fb_1",
  revision: 1,
  provider: "github",
  repositoryId: 7001,
  repositoryName: "acme/widgets",
  workspaceId: "ws_1",
  state: "enabled",
  reviewers: [SHARED],
  tokenAccountId: SHARED.id,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [["pnpm", "test"]],
  profileDigest: digest("d"),
  baseline: { maxPrNumber: 40, completedAt: at },
});
const pr: FeedbackPullRequestFacts = {
  repositoryId: 7001,
  prNumber: 42,
  prNodeId: "PR_1",
  state: "open",
  draft: false,
  headRepositoryId: 7001,
  headBranch: "feature/thing",
  defaultBranch: "main",
  labelIds: [],
};
const event = (kind: FeedbackEvent["kind"], nativeId: number): FeedbackEvent =>
  FeedbackEventSchema.parse({
    v: 1,
    eventId: `fev_${nativeId}`,
    source: { provider: "github", bindingId: "fb_1", repositoryId: 7001 },
    subject: { prNumber: 42, prNodeId: "PR_1" },
    kind,
    nativeId,
    ...(kind === "review" ? { reviewState: "CHANGES_REQUESTED" } : {}),
    ...(kind === "review_comment" ? { reviewId: 900001 } : {}),
    actor: { id: SHARED.id, login: SHARED.login, type: "user" },
    observedAt: at,
    observationSeq: 0,
    headSha: "a".repeat(40),
    contentDigest: digest("b"),
    payloadRef: `feedback/${nativeId}`,
    state: "accepted",
  });

/** The review the inline comments belong to, as the scan observed it. */
const parentReview: FeedbackParentReview = {
  repositoryId: 7001,
  prNumber: 42,
  prNodeId: "PR_1",
  reviewId: 900001,
  state: "CHANGES_REQUESTED",
};

/** The provider: one PR's conversation comments, all posted under the shared account. */
function provider() {
  const comments: { id: number; body: string; authorId?: number }[] = [];
  let next = 700_000_000;
  let lose = false;
  const port: FeedbackCommentPort = {
    async create(_target, body) {
      comments.push({ id: ++next, body, authorId: SHARED.id });
      return lose ? { status: "unknown" } : { status: "created", commentId: next };
    },
    async list() {
      return { status: "listed", comments: structuredClone(comments), complete: true };
    },
  };
  return {
    port,
    comments,
    loseNext: () => (lose = true),
    post: (body: string) => (comments.push({ id: ++next, body, authorId: SHARED.id }), next),
  };
}

async function setUp() {
  const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
  const gh = provider();
  const publisher = new CommentPublisher({ outbox, outboxId: "github-7001", port: gh.port, effectKey: KEY });
  const post = async (effectId: string) => {
    const { intent, body } = publisher.prepare(
      {
        effectId,
        batchId: digest("c"),
        runId: "run-1",
        lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 },
      },
      renderFeedbackComment({
        reviewers: [SHARED],
        publication: { pushed: false, reason: "no-candidate" },
        verify: [],
        items: [{ kind: "review", nativeId: 900001, status: "unaddressed", note: "see thread" }],
        batchId: digest("c"),
        runId: "run-1",
      }),
    );
    await publisher.publish(intent, body, {
      bindingRevision: 1,
      authority: async () => ({ repositoryId: 7001, prNumber: 42, bindingRevision: 1, publisherAccountId: SHARED.id }),
    });
    return gh.comments.at(-1)!;
  };
  const own = (prNumber = 42) =>
    feedbackOwnEffects({
      outbox,
      outboxId: "github-7001",
      effectKey: KEY,
      pr: { repositoryId: 7001, prNumber },
      publisherAccountId: SHARED.id,
      issueComments: gh.comments,
    });
  /** Route one observation; an inline comment's parent review is the observed review 900001. */
  const route = async (kind: FeedbackEvent["kind"], nativeId: number) =>
    routeFeedbackEvent({
      event: event(kind, nativeId),
      binding,
      pr,
      ...(kind === "review_comment" ? { parentReview } : {}),
      ownEffects: await own(),
    });
  return { outbox, gh, publisher, post, route, own };
}

describe("self-trigger suppression under a shared account", () => {
  it("suppresses Orrery's own comment by its recorded id, even after someone edits it", async () => {
    const { gh, post, route } = await setUp();
    const own = await post("comment-1");
    expect(await route("issue_comment", own.id)).toMatchObject({ decision: "suppress", reason: "own-effect" });
    own.body = own.body.replace("see thread", "edited by a person");
    expect(await route("issue_comment", own.id)).toMatchObject({ reason: "own-effect" });
    expect(gh.comments).toHaveLength(1);
  });

  it("suppresses a comment whose creation answer was lost, by its tag, before it is reconciled", async () => {
    const { gh, outbox, post, route } = await setUp();
    gh.loseNext();
    const own = await post("comment-1");
    expect((await outbox.get("github-7001", "comment-1"))?.state).toBe("uncertain");
    expect(await route("issue_comment", own.id)).toMatchObject({ reason: "own-effect" });
  });

  it("still suppresses a lost comment once a person stopped waiting for it (#454)", async () => {
    const { gh, outbox, post, route } = await setUp();
    gh.loseNext();
    const own = await post("comment-1");
    await outbox.recordOutcome("github-7001", {
      v: 1,
      kind: "comment",
      effectId: "comment-1",
      outcome: "failed",
      reason: "settled-by-person",
      at: "2026-12-10T00:00:02Z",
    });
    expect(await route("issue_comment", own.id)).toMatchObject({ reason: "own-effect" });
  });

  it("keeps a person's comment that quotes Orrery's tagged comment as feedback", async () => {
    const { gh, post, route } = await setUp();
    const own = await post("comment-1");
    const quoted = gh.post(
      `${own.body
        .split("\n")
        .map((l) => `> ${l}`)
        .join("\n")}\n\nPlease handle the unaddressed item.`,
    );
    const appended = gh.post(`Please handle it.\n${own.body.split("\n").at(-1)}`);
    for (const id of [quoted, appended]) {
      const routed = await route("issue_comment", id);
      // Not Orrery's: decided by the ordinary rules (conversation comments do not trigger in v1).
      expect(routed).toMatchObject({ decision: "suppress", reason: "kind-unsupported" });
    }
  });

  it("never treats a review, or an inline comment carrying a copied tag, as Orrery's", async () => {
    const { post, route } = await setUp();
    await post("comment-1");
    expect(await route("review", 900001)).toEqual({ decision: "accept", ruleVersion: 1 });
    // Inline comments are not scanned for tags: the publisher never posts one.
    expect(await route("review_comment", 60_000_001)).toMatchObject({ decision: "accept" });
  });

  it("suppresses Orrery's conversation comment at the router, but routes an inline comment with its id", async () => {
    const { post, route } = await setUp();
    const mine = await post("comment-1");
    // Provider ids are per kind: an inline review comment may carry the same number as
    // Orrery's conversation comment. Only the conversation comment is Orrery's.
    expect(await route("issue_comment", mine.id)).toMatchObject({ decision: "suppress", reason: "own-effect" });
    expect(await route("review_comment", mine.id)).toEqual({ decision: "accept", ruleVersion: 1 });
    expect(await route("review", mine.id)).toEqual({ decision: "accept", ruleVersion: 1 });
  });

  it("does not take a tag made under another key, and records pushed commits for correlation", async () => {
    const { gh, outbox, route } = await setUp();
    const forger = new CommentPublisher({
      outbox: new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema)),
      outboxId: "github-7001",
      port: gh.port,
      effectKey: Buffer.alloc(32, 1),
    });
    const forged = forger.prepare(
      {
        effectId: "comment-9",
        batchId: digest("c"),
        runId: "run-9",
        lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 },
      },
      "forged",
    );
    const id = gh.post(forged.body);
    expect(await route("issue_comment", id)).toMatchObject({ reason: "kind-unsupported" });

    await outbox.recordIntent("github-7001", {
      v: 1,
      kind: "push",
      effectId: "push-1",
      batchId: digest("c"),
      runId: "run-1",
      lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 },
      ref: "refs/heads/feature/thing",
      expectedHead: "a".repeat(40),
      candidate: "c".repeat(40),
      createdAt: at,
    });
    await outbox.recordOutcome("github-7001", {
      v: 1,
      kind: "push",
      effectId: "push-1",
      outcome: "success",
      remoteHead: "c".repeat(40),
      at,
    });
    const mine = await feedbackOwnEffects({
      outbox,
      outboxId: "github-7001",
      effectKey: KEY,
      pr: { repositoryId: 7001, prNumber: 42 },
    });
    expect([...mine.commits]).toEqual(["c".repeat(40)]);
    expect(mine.commentIds.size).toBe(0);
  });

  it("matches a lost comment only to a stored intent of this exact pull request", async () => {
    const { gh, outbox, publisher, own } = await setUp();
    // A tag made with the daemon's key for an effect the outbox does not hold: not Orrery's.
    const stray = publisher.prepare(
      {
        effectId: "comment-7",
        batchId: digest("c"),
        runId: "run-7",
        lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 42 },
      },
      "never recorded",
    );
    const strayId = gh.post(stray.body);
    expect((await own()).commentIds.has(strayId)).toBe(false);

    // The effect is held for this pull request, but its tagged body appears on another one.
    gh.loseNext();
    const other = publisher.prepare(
      {
        effectId: "comment-8",
        batchId: digest("c"),
        runId: "run-8",
        lane: { workspaceId: "ws_1", repositoryId: 7001, prNumber: 43 },
      },
      "for pull request 43",
    );
    await outbox.recordIntent("github-7001", other.intent);
    const copied = gh.post(other.body);
    expect((await own(42)).commentIds.has(copied)).toBe(false);
    expect((await own(43)).commentIds.has(copied)).toBe(true);
  });

  it("does not match the exact body under another account, nor without the publisher account", async () => {
    const { gh, outbox, post } = await setUp();
    gh.loseNext();
    const lost = await post("comment-1");
    const copy = { id: 1, body: lost.body, authorId: 9999 };
    const base = {
      outbox,
      outboxId: "github-7001",
      effectKey: KEY,
      pr: { repositoryId: 7001, prNumber: 42 },
    };
    expect(
      (await feedbackOwnEffects({ ...base, publisherAccountId: SHARED.id, issueComments: [copy] })).commentIds.size,
    ).toBe(0);
    expect((await feedbackOwnEffects({ ...base, issueComments: [lost] })).commentIds.size).toBe(0);
    expect(
      (await feedbackOwnEffects({ ...base, publisherAccountId: SHARED.id, issueComments: [lost] })).commentIds,
    ).toEqual(new Set([lost.id]));
  });

  it("owns a conversation comment id only as that kind", async () => {
    const { post, own } = await setUp();
    const mine = await post("comment-1");
    const set = await own();
    expect(set.owns("issue_comment", mine.id)).toBe(true);
    // The same number as a review or an inline comment is another object at the provider.
    expect(set.owns("review_comment", mine.id)).toBe(false);
    expect(set.owns("review", mine.id)).toBe(false);
  });

  it("scopes recorded ids to the pull request", async () => {
    const { post, own } = await setUp();
    const mine = await post("comment-1");
    expect((await own(42)).commentIds.has(mine.id)).toBe(true);
    expect((await own(43)).commentIds.has(mine.id)).toBe(false);
  });
});
