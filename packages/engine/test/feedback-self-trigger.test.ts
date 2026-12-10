/**
 * Self-trigger suppression (#1852, design 9.4) with one GitHub account shared by the reviewer and
 * Orrery: Orrery's own comment is recognized by its recorded id or by its verified tag, never by
 * its author; a quoted tag, a review, or an inline comment under the same account stay feedback.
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
import { routeFeedbackEvent, type FeedbackPullRequestFacts } from "../src/triggers/router.js";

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

/** The provider: one PR's conversation comments, all posted under the shared account. */
function provider() {
  const comments: { id: number; body: string }[] = [];
  let next = 700_000_000;
  let lose = false;
  const port: FeedbackCommentPort = {
    async create(_target, body) {
      comments.push({ id: ++next, body });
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
    post: (body: string) => (comments.push({ id: ++next, body }), next),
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
    await publisher.publish(intent, body, { repositoryId: 7001, prNumber: 42 });
    return gh.comments.at(-1)!;
  };
  const route = async (kind: FeedbackEvent["kind"], nativeId: number, reviewState?: "CHANGES_REQUESTED") =>
    routeFeedbackEvent({
      event: event(kind, nativeId),
      binding,
      pr,
      ...(reviewState ? { reviewState } : {}),
      ownEffects: await feedbackOwnEffects({
        outbox,
        outboxId: "github-7001",
        effectKey: KEY,
        issueComments: gh.comments,
      }),
    });
  return { outbox, gh, post, route };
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
    expect(await route("review_comment", 60_000_001, "CHANGES_REQUESTED")).toMatchObject({ decision: "accept" });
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
    const own = await feedbackOwnEffects({ outbox, outboxId: "github-7001", effectKey: KEY });
    expect([...own.commits]).toEqual(["c".repeat(40)]);
    expect(own.commentIds.size).toBe(0);
  });
});
