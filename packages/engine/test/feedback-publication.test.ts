/**
 * Publication of a finished feedback run (#1852, design 9.1 and 9.3 to 9.5), end to end against
 * a real bare remote and a scripted comment provider: gates, push and summary comment once each;
 * a lane completes only when every effect is settled; calling again (the sweep) publishes nothing
 * twice.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { FeedbackBindingSchema, type FeedbackBatch, type FeedbackBinding } from "@orrery/core";
import { EffectOutbox, FeedbackEffectRecordSchema, InMemoryDurableInbox } from "@orrery/store";
import {
  FeedbackPublication,
  feedbackEffectIds,
  verifiedEffect,
  type FeedbackCommentPort,
  type FeedbackPublicationSource,
  type FeedbackRunEvidence,
  type GitRunner,
} from "../src/triggers/publish/index.js";
import type { FeedbackPullRequestFacts } from "../src/triggers/router.js";
import { commitIn, publishFixture, spyGit, type PublishFixture } from "./feedback-git-publisher-fixture.js";

const KEY = Buffer.alloc(32, 5);
const digest = (c: string) => `sha256:${c.repeat(64)}`;
const cleanup: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
});

const binding: FeedbackBinding = FeedbackBindingSchema.parse({
  v: 1,
  bindingId: "fb_1",
  revision: 1,
  provider: "github",
  repositoryId: 42,
  repositoryName: "acme/widgets",
  workspaceId: "ws",
  state: "enabled",
  reviewers: [{ id: 5001, login: "cal" }],
  tokenAccountId: 6001,
  sourceSecret: "gh-read",
  publishSecret: "gh-write",
  workflowId: "address-feedback",
  agentId: "codex",
  verify: [["pnpm", "test"]],
  profileDigest: digest("d"),
  baseline: { maxPrNumber: 1, completedAt: "2026-12-10T00:00:00Z" },
});

async function setUp(
  options: { git?: GitRunner; evidence?: (f: PublishFixture) => Promise<FeedbackRunEvidence> } = {},
) {
  const f = await publishFixture();
  cleanup.push(() => f.remote.close());
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publication-"));
  cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const batch: FeedbackBatch = {
    v: 1,
    batchId: digest("b"),
    lane: { workspaceId: "ws", repositoryId: 42, prNumber: 7 },
    sequence: 1,
    headSha: f.head,
    bindingId: "fb_1",
    bindingRevision: 1,
    profileDigest: digest("d"),
    ruleVersion: 1,
    events: [{ eventId: "fev_1", kind: "review", nativeId: 5000001, contentDigest: digest("e") }],
    sealedAt: "2026-12-10T00:00:00Z",
  };
  const pr: FeedbackPullRequestFacts = {
    repositoryId: 42,
    prNumber: 7,
    prNodeId: "PR_7",
    state: "open",
    draft: false,
    headRepositoryId: 42,
    headBranch: "feature",
    defaultBranch: "main",
    labelIds: [],
  };
  const evidence: FeedbackRunEvidence = options.evidence
    ? await options.evidence(f)
    : {
        verify: [{ exitCode: 0 }],
        verifyLabels: ["test"],
        candidate: { commit: f.candidate, parent: f.head },
        items: [{ kind: "review", nativeId: 5000001, status: "addressed", note: "done" }],
      };
  const source: FeedbackPublicationSource = {
    binding: async () => binding,
    profileDigest: async () => digest("d"),
    evidence: async () => evidence,
    pullRequest: async () => pr,
    reviewers: async () => [{ id: 5001, login: "cal" }],
    secretValues: async () => ["a-secret-value-nobody-wrote"],
    publisherToken: async () => undefined,
    pushTarget: async () => ({ remoteUrl: f.remote.url, objectsDir: f.objectsDir }),
  };
  const comments: { id: number; body: string }[] = [];
  let loseNextComment = false;
  const port: FeedbackCommentPort = {
    async create(_target, body) {
      comments.push({ id: comments.length + 1, body });
      if (loseNextComment) {
        loseNextComment = false;
        return { status: "unknown" };
      }
      return { status: "created", commentId: comments.length };
    },
    async list() {
      return { status: "listed", comments: structuredClone(comments), complete: true };
    },
  };
  const outbox = new EffectOutbox(new InMemoryDurableInbox(FeedbackEffectRecordSchema));
  const publication = new FeedbackPublication({
    outbox,
    outboxId: "github-42",
    source,
    comments: port,
    effectKey: KEY,
    scratchRoot,
    ...(options.git ? { git: options.git } : {}),
  });
  const end = { batch, runId: "run-1", status: "completed" as const };
  return { f, outbox, publication, comments, end, loseComment: () => (loseNextComment = true) };
}

describe("feedback publication", () => {
  it("pushes the candidate, then posts one comment that says so; again publishes nothing twice", async () => {
    const spy = spyGit();
    const { f, outbox, publication, comments, end } = await setUp({ git: spy.git });
    const result = await publication.publish(end);
    expect(result).toMatchObject({ complete: true, push: { state: "success" }, comment: { state: "success" } });
    expect(await f.remote.head("feature")).toBe(f.candidate);
    expect(comments).toHaveLength(1);
    expect(comments[0]!.body).toContain(`Pushed \`${f.candidate}\` to \`feature\`.`);
    expect(comments[0]!.body.startsWith("@cal ")).toBe(true);
    expect(verifiedEffect(KEY, comments[0]!.body)).toBe(feedbackEffectIds(end.batch.batchId).comment);

    const pushes = spy.count("push");
    expect(await publication.publish(end)).toMatchObject({ complete: true });
    expect(spy.count("push")).toBe(pushes);
    expect(comments).toHaveLength(1);
    expect((await outbox.list("github-42")).map((v) => [v.intent.kind, v.state])).toEqual([
      ["push", "success"],
      ["comment", "success"],
    ]);
    expect(await publication.openBatches()).toEqual([]);
  });

  it("holds a candidate a gate refuses, pushes nothing, and says why in the comment", async () => {
    const { f, outbox, publication, comments, end } = await setUp({
      evidence: async (f) => {
        const commit = await commitIn(f.remote, f.clone, f.head, ".github/workflows/ci.yml");
        return {
          verify: [{ exitCode: 0 }],
          verifyLabels: ["test"],
          candidate: { commit, parent: f.head },
          items: [{ kind: "review", nativeId: 5000001, status: "addressed" }],
        };
      },
    });
    const result = await publication.publish(end);
    expect(result).toMatchObject({ complete: true, push: { state: "held" }, reason: "protected-path" });
    expect(await f.remote.head("feature")).toBe(f.head);
    expect(comments[0]!.body).toContain("No commit was pushed (`protected-path`).");
    expect((await outbox.get("github-42", feedbackEffectIds(end.batch.batchId).push))?.state).toBe("held");
  });

  it("comments without a push when verification failed", async () => {
    const { outbox, publication, comments, end } = await setUp({
      evidence: async () => ({
        verify: [{ exitCode: 1 }],
        verifyLabels: ["test"],
        items: [{ kind: "review", nativeId: 5000001, status: "unaddressed", note: "tests fail" }],
      }),
    });
    expect(await publication.publish(end)).toMatchObject({ complete: true, reason: "verify-failed" });
    expect(comments[0]!.body).toContain("No commit was pushed (`verify-failed`).");
    expect(comments[0]!.body).toContain("test failed");
    expect((await outbox.list("github-42")).map((v) => v.intent.kind)).toEqual(["comment"]);
  });

  it("publishes nothing for a run that did not complete", async () => {
    const { outbox, publication, comments, end } = await setUp();
    expect(await publication.publish({ ...end, status: "interrupted" })).toEqual({
      complete: true,
      reason: "run-interrupted",
    });
    expect(comments).toEqual([]);
    expect(await outbox.list("github-42")).toEqual([]);
  });

  it("keeps the lane open while the push is uncertain, comments only after it settles", async () => {
    let down = true;
    const spy = spyGit({ after: (sub) => (down && (sub === "push" || sub === "ls-remote") ? 128 : undefined) });
    const { f, publication, comments, end } = await setUp({ git: spy.git });
    expect(await publication.publish(end)).toMatchObject({ complete: false, push: { state: "uncertain" } });
    expect(comments).toEqual([]);
    expect(await publication.openBatches()).toEqual([{ batchId: end.batch.batchId, runId: "run-1" }]);
    // The push did land (the answer was lost); the sweep reads it and goes on to the comment.
    expect(await f.remote.head("feature")).toBe(f.candidate);
    down = false;
    expect(await publication.publish(end)).toMatchObject({ complete: true, push: { state: "success" } });
    expect(comments).toHaveLength(1);
    expect(spy.count("push")).toBe(1);
  });

  it("reports a branch that moved under the push, without overwriting it", async () => {
    let moved = "";
    const spy = spyGit({
      before: async (sub) => {
        if (sub === "push" && !moved) moved = await fixture.remote.commit("feature", { "theirs.txt": "x\n" });
      },
    });
    const ctx = await setUp({ git: spy.git });
    const fixture = ctx.f;
    expect(await ctx.publication.publish(ctx.end)).toMatchObject({
      complete: true,
      push: { state: "failed" },
      reason: "head-moved",
    });
    expect(await fixture.remote.head("feature")).toBe(moved);
    expect(ctx.comments[0]!.body).toContain("No commit was pushed (`head-moved`).");
  });

  it("settles a comment whose answer was lost by its tag, never posting twice", async () => {
    const { publication, comments, end, loseComment } = await setUp();
    loseComment();
    expect(await publication.publish(end)).toMatchObject({ complete: false, comment: { state: "uncertain" } });
    expect(await publication.publish(end)).toMatchObject({ complete: true, comment: { state: "success" } });
    expect(comments).toHaveLength(1);
  });
});
