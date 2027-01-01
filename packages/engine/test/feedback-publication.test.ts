/**
 * Publication of a finished feedback run (#1852, design 9.1 and 9.3 to 9.5), end to end against
 * a real bare remote and a scripted comment provider: gates, push and summary comment once each;
 * a lane completes only when every effect is settled; calling again (the sweep) publishes nothing
 * twice.
 */
import { execFile } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import {
  FakeClock,
  FeedbackBindingSchema,
  OrreryError,
  type FeedbackBatch,
  type FeedbackBinding,
  type FeedbackReasonCode,
} from "@orrery/core";
import {
  EffectOutbox,
  feedbackBatchId,
  FeedbackEffectRecordSchema,
  FeedbackLaneStore,
  InMemoryDocumentStore,
  InMemoryDurableInbox,
} from "@orrery/store";
import {
  FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
  FeedbackPublication,
  FeedbackPublishingSweep,
  feedbackEffectIds,
  verifiedEffect,
  type FeedbackCommentPort,
  type FeedbackPublicationSource,
  type FeedbackPushIntent,
  type FeedbackRunEvidence,
  type GitRunner,
} from "../src/triggers/publish/index.js";
import type { FeedbackPullRequestFacts } from "../src/triggers/router.js";
import { commitIn, publishFixture, pushIntent, spyGit, type PublishFixture } from "./feedback-git-publisher-fixture.js";

const KEY = Buffer.alloc(32, 5);
const PUBLISHER = 6002;
const exec = promisify(execFile);
/**
 * A passing receipt for the binding's one verify vector, run against `commit`'s tree. Synthetic: it
 * claims the `input-bound` assurance that no producer records yet (C3's gate holds anything else),
 * so these tests can exercise a push; `assurance` overrides it.
 */
const passed = async (
  f: PublishFixture,
  commit: string,
  exitCode = 0,
  assurance: string = FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE,
) => [
  {
    argv: ["pnpm", "test"],
    tree: (await exec("git", ["rev-parse", `${commit}^{tree}`], { cwd: f.clone, env: f.remote.env })).stdout.trim(),
    exitCode,
    assurance,
    inputs: `sha256:${"9".repeat(64)}`,
  },
];
const digest = (c: string) => `sha256:${c.repeat(64)}`;
const cleanup: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
});

const enrolled: FeedbackBinding = FeedbackBindingSchema.parse({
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
  options: {
    git?: GitRunner;
    evidence?: (f: PublishFixture) => Promise<FeedbackRunEvidence | undefined>;
    secretValues?: () => Promise<readonly string[]>;
    pullRequest?: FeedbackPublicationSource["pullRequest"];
    /** The push remote the binding names (the fixture's `file:` one by default). */
    remoteUrl?: string;
    /** The publish token for git; the stored binding (`current`) may be changed while it is read. */
    publisherToken?: (current: { binding: FeedbackBinding | undefined }) => Promise<string | undefined>;
  } = {},
) {
  const f = await publishFixture();
  cleanup.push(() => f.remote.close());
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-publication-"));
  cleanup.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const content: Omit<FeedbackBatch, "v" | "batchId" | "sealedAt"> = {
    lane: { workspaceId: "ws", repositoryId: 42, prNumber: 7 },
    sequence: 1,
    headSha: f.head,
    bindingId: "fb_1",
    bindingRevision: 1,
    profileDigest: digest("d"),
    ruleVersion: 1,
    events: [{ eventId: "fev_1", kind: "review", nativeId: 5000001, contentDigest: digest("e") }],
  };
  const batch: FeedbackBatch = {
    v: 1,
    batchId: feedbackBatchId(content),
    ...content,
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
  const evidence: FeedbackRunEvidence | undefined = options.evidence
    ? await options.evidence(f)
    : {
        verify: await passed(f, f.candidate),
        verifyLabels: ["test"],
        candidate: { commit: f.candidate, parent: f.head },
        items: [{ kind: "review", nativeId: 5000001, status: "addressed", note: "done" }],
        // Stands for independently bound verify inputs, which nothing records yet (every real
        // run's evidence is provisional: see "holds a provisional candidate" below).
        inputsBound: true,
      };
  // The binding as stored now: a test may disable, replace or remove it mid-publication.
  const current: { binding: FeedbackBinding | undefined; login: string } = { binding: enrolled, login: "cal" };
  let secretReads = 0;
  const source: FeedbackPublicationSource = {
    binding: async () => current.binding,
    profileDigest: async () => digest("d"),
    evidence: async () => evidence,
    pullRequest: options.pullRequest ?? (async () => pr),
    reviewers: async () => [{ id: 5001, login: current.login }],
    secretValues: async () => {
      secretReads++;
      return options.secretValues ? options.secretValues() : ["a-secret-value-nobody-wrote"];
    },
    publisherToken: async () => (options.publisherToken ? options.publisherToken(current) : undefined),
    publisherAccountId: async () => PUBLISHER,
    pushTarget: async () => ({ remoteUrl: options.remoteUrl ?? f.remote.url, objectsDir: f.objectsDir }),
  };
  const comments: { id: number; body: string; authorId: number }[] = [];
  let loseNextComment = false;
  let lists = 0;
  const port: FeedbackCommentPort = {
    async create(_target, body) {
      comments.push({ id: comments.length + 1, body, authorId: PUBLISHER });
      if (loseNextComment) {
        loseNextComment = false;
        return { status: "unknown" };
      }
      return { status: "created", commentId: comments.length };
    },
    async list() {
      lists++;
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
  return {
    f,
    outbox,
    publication,
    comments,
    end,
    current,
    lists: () => lists,
    secretReads: () => secretReads,
    loseComment: () => (loseNextComment = true),
  };
}

/** A push intent for this batch left in the outbox (a crash after `recordIntent`), synthetic. */
const openPush = async (s: Awaited<ReturnType<typeof setUp>>, uncertain: boolean): Promise<FeedbackPushIntent> => {
  const intent: FeedbackPushIntent = {
    ...pushIntent(s.f.head, s.f.candidate, feedbackEffectIds(s.end.batch.batchId).push),
    batchId: s.end.batch.batchId,
  };
  await s.outbox.recordIntent("github-42", intent);
  if (uncertain)
    await s.outbox.recordOutcome("github-42", {
      v: 1,
      kind: "push",
      effectId: intent.effectId,
      outcome: "uncertain",
      reason: "effect-uncertain",
      at: "2026-12-10T00:00:01Z",
    });
  return intent;
};

const unreadable = { code: 128, stdout: "", raw: Buffer.alloc(0), truncated: false, stderr: "", timedOut: false };
/** A person's stop (#454), against a lane on real stores that waits for the batch's open effect. */
describe("a person's stop of an open effect", () => {
  async function waiting(options: Parameters<typeof setUp>[0] & { reason?: FeedbackReasonCode } = {}) {
    const spy = spyGit();
    const s = await setUp({ git: spy.git, ...options });
    const { batch } = s.end;
    const ids = feedbackEffectIds(batch.batchId);
    const lanes = new FeedbackLaneStore(
      new InMemoryDocumentStore(),
      new InMemoryDocumentStore(),
      new InMemoryDocumentStore(),
    );
    const writer = { fence: 1 };
    await lanes.putBatch(batch, writer);
    await lanes.putIntent(
      {
        v: 1,
        batchId: batch.batchId,
        lane: batch.lane,
        idempotencyKey: `feedback:${batch.batchId}`,
        principalId: "feedback-trigger.fb_1",
        command: {
          workflowId: "address-feedback",
          expectedWorkflowRevision: "rev-1",
          gitRef: "refs/heads/feature",
          expectedGitRefObject: batch.headSha,
          vars: { batchId: batch.batchId, repositoryId: 42, prNumber: 7 },
        },
        createdAt: batch.sealedAt,
      },
      writer,
    );
    await lanes.recordReceipt(batch.batchId, { operationId: "op_1", runId: "run-1" }, writer);
    await lanes.write(
      {
        v: 1,
        key: batch.lane,
        generation: 0,
        fence: 1,
        state: "publishing",
        reason: options.reason ?? "effect-uncertain",
        activeBatchId: batch.batchId,
        lastSequence: 1,
        pending: [],
        rounds: 1,
        quota: { day: "2026-12-10", batches: 1 },
        updatedAt: batch.sealedAt,
      },
      null,
      writer,
    );
    const sweep = new FeedbackPublishingSweep({
      lanes,
      clock: new FakeClock(0),
      writer,
      runEnd: async () => "completed",
      publication: s.publication,
    });
    let asked = 0;
    const stop = (request: { effectId: string; reason?: string; authorize?: () => void }) =>
      sweep.settle({
        key: batch.lane,
        reason: options.reason ?? "effect-uncertain",
        authorize: () => void asked++,
        ...request,
      });
    return {
      ...s,
      spy,
      ids,
      stop,
      sweep,
      asked: () => asked,
      lane: () => lanes.get(batch.lane),
      effects: async () => (await s.outbox.list("github-42")).map((v) => [v.intent.kind, v.state]),
    };
  }
  const freed = async (s: Awaited<ReturnType<typeof waiting>>) => {
    const lane = await s.lane();
    expect(lane?.state).toBe("idle");
    expect(lane?.activeBatchId).toBeUndefined();
  };

  for (const uncertain of [true, false])
    it(`never sends ${uncertain ? "an uncertain" : "a pending"} push again, though a sweep now could`, async () => {
      // Everything a resend needs: the remote at the expected head, input-bound evidence, the authority.
      const s = await waiting();
      await openPush(s, uncertain);
      expect(await s.stop({ effectId: s.ids.push })).toMatchObject({
        by: "person",
        outcome: { kind: "push", outcome: "failed", reason: "settled-by-person" },
      });
      expect(s.spy.count("ls-remote")).toBe(1);
      expect(s.spy.count("push")).toBe(0);
      expect(await s.f.remote.head("feature")).toBe(s.f.head);
      // Then the batch's summary, its own effect, which claims neither a push nor none.
      expect(await s.effects()).toEqual([
        ["push", "failed"],
        ["comment", "success"],
      ]);
      expect(s.comments).toHaveLength(1);
      expect(s.comments[0]!.body).toContain("A push was stopped before Orrery could confirm it (`settled-by-person`).");
      expect(s.comments[0]!.body).not.toContain("No commit was pushed");
      await freed(s);
      expect(s.asked()).toBe(4);
    });

  it("is what keeps that push from being sent: a sweep in its place sends it", async () => {
    const s = await waiting();
    await openPush(s, true);
    expect(await s.publication.publish(s.end)).toMatchObject({ push: { state: "success" } });
    expect(s.spy.count("push")).toBe(1);
  });

  it("lets a push that did land stand, by reading the remote", async () => {
    const s = await waiting();
    await openPush(s, true);
    await exec("git", ["push", "-q", s.f.remote.url, `${s.f.candidate}:refs/heads/feature`], {
      cwd: s.f.clone,
      env: s.f.remote.env,
    });
    expect(await s.stop({ effectId: s.ids.push })).toMatchObject({
      by: "read",
      outcome: { outcome: "success", remoteHead: s.f.candidate },
    });
    expect(s.spy.count("push")).toBe(0);
    await freed(s);
  });

  it("stops a push nobody can read: no token, no binding, or GitHub down", async () => {
    const noToken = await waiting({ remoteUrl: "https://github.test/acme/widgets.git", git: async () => unreadable });
    const unbound = await waiting();
    unbound.current.binding = undefined;
    const down = await waiting({ pullRequest: () => Promise.reject(new Error("GitHub is down")) });
    for (const s of [noToken, unbound, down]) {
      await openPush(s, true);
      expect(await s.stop({ effectId: s.ids.push })).toMatchObject({
        by: "person",
        outcome: { outcome: "failed", reason: "settled-by-person" },
      });
      expect(s.spy.count("push")).toBe(0);
      expect((await s.outbox.get("github-42", s.ids.push))?.state).toBe("failed");
    }
  });

  it("stops nothing once the publisher's tenure ended", async () => {
    const s = await waiting({ pullRequest: () => Promise.reject(new OrreryError("REVISION_STALE", "tenure ended")) });
    await openPush(s, true);
    await expect(s.stop({ effectId: s.ids.push })).rejects.toThrow("tenure ended");
    expect(await s.effects()).toEqual([["push", "uncertain"]]);
  });

  it("reads exactly the comment it is asked about, and never posts it again", async () => {
    const landed = await waiting();
    landed.loseComment();
    expect(await landed.publication.publish(landed.end)).toMatchObject({ comment: { state: "uncertain" } });
    const pushes = landed.spy.count("push");
    const reads = landed.spy.count("ls-remote");
    expect(await landed.stop({ effectId: landed.ids.comment })).toMatchObject({
      by: "read",
      outcome: { kind: "comment", outcome: "success", commentId: 1 },
    });
    expect([landed.spy.count("push"), landed.spy.count("ls-remote")]).toEqual([pushes, reads]);
    await freed(landed);

    const gone = await waiting();
    gone.loseComment();
    await gone.publication.publish(gone.end);
    gone.comments.length = 0;
    expect(await gone.stop({ effectId: gone.ids.comment })).toMatchObject({
      by: "person",
      outcome: { kind: "comment", outcome: "failed", reason: "settled-by-person" },
    });
    expect(gone.comments).toEqual([]);
    expect(await gone.effects()).toEqual([
      ["push", "success"],
      ["comment", "failed"],
    ]);
    await freed(gone);
  });

  it("refuses an effect that is not the one the batch waits for, before it reads or writes anything", async () => {
    const pushOpen = await waiting();
    await openPush(pushOpen, true);
    const nothing = await waiting();
    // The push settled and its successor waits, for the very reason the push was shown with.
    const commentOpen = await waiting();
    commentOpen.loseComment();
    await commentOpen.publication.publish(commentOpen.end);
    // The lane still carries the push's reason, which no comment is left open for.
    const late = await waiting({ reason: "verify-provisional" });
    late.loseComment();
    await late.publication.publish(late.end);
    const cases = [
      [pushOpen, pushOpen.ids.comment],
      [nothing, nothing.ids.push],
      [nothing, nothing.ids.comment],
      [commentOpen, commentOpen.ids.push],
      [late, late.ids.comment],
      [pushOpen, "push-unknown"],
    ] as const;
    for (const [s, effectId] of cases) {
      const before = [s.spy.calls.length, s.lists(), await s.effects(), await s.lane()];
      await expect(s.stop({ effectId })).rejects.toMatchObject({ code: "REVISION_STALE" });
      expect([s.spy.calls.length, s.lists(), await s.effects(), await s.lane()]).toEqual(before);
    }
  });

  /** The right goes once the provider read has begun, and the read then proves the effect landed. */
  for (const kind of ["push", "comment"] as const)
    it(`refuses a caller revoked while a ${kind} that landed is read, and leaves the rest to the sweep`, async () => {
      const s = await waiting();
      if (kind === "push") {
        await openPush(s, true);
        await exec("git", ["push", "-q", s.f.remote.url, `${s.f.candidate}:refs/heads/feature`], {
          cwd: s.f.clone,
          env: s.f.remote.env,
        });
      } else {
        s.loseComment();
        await s.publication.publish(s.end);
      }
      const reads = () => s.spy.count("ls-remote") + s.lists();
      const [before, pushes] = [reads(), s.spy.count("push")];
      const posted = s.comments.length;
      const authorize = () => {
        if (reads() > before) throw new Error("revoked");
      };
      await expect(s.stop({ effectId: s.ids[kind], authorize })).rejects.toThrow("revoked");
      // What the read proved is the daemon's own record; nothing follows from the refused call.
      expect((await s.outbox.get("github-42", s.ids[kind]))?.state).toBe("success");
      expect(s.comments).toHaveLength(posted);
      expect(await s.lane()).toMatchObject({ state: "publishing", reason: "effect-uncertain" });
      await s.sweep.sweep();
      await freed(s);
      expect(s.comments).toHaveLength(1);
      expect(s.spy.count("push")).toBe(pushes);
    });

  it("keeps a stop written while the caller held the right, and leaves the summary to the sweep after", async () => {
    const s = await waiting();
    await openPush(s, true);
    let left = 3;
    const authorize = () => {
      if (left-- === 0) throw new Error("revoked");
    };
    expect(await s.stop({ effectId: s.ids.push, authorize })).toMatchObject({ by: "person" });
    expect(s.comments).toEqual([]);
    await s.sweep.sweep();
    await freed(s);
    expect(s.comments).toHaveLength(1);
  });

  it("writes no stop for a caller who loses the right to it, before the read or during it", async () => {
    for (const passes of [0, 1, 2]) {
      const s = await waiting();
      await openPush(s, true);
      let left = passes;
      const authorize = () => {
        if (left-- === 0) throw new Error("revoked");
      };
      await expect(s.stop({ effectId: s.ids.push, authorize })).rejects.toThrow("revoked");
      expect(s.spy.count("ls-remote")).toBe(Math.min(passes, 1));
      expect(await s.effects()).toEqual([["push", "uncertain"]]);
      expect(await s.lane()).toMatchObject({ state: "publishing", reason: "effect-uncertain" });
    }
  });
});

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
    expect(verifiedEffect(KEY, { repositoryId: 42, prNumber: 7 }, comments[0]!.body)).toBe(
      feedbackEffectIds(end.batch.batchId).comment,
    );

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

  it("holds the push when the binding changes while the publish token is read: git never pushes (#1852)", async () => {
    // A network remote, reached as the fixture's bare one: the token is asked for only there.
    const https = "https://github.test/acme/widgets.git";
    let remote = "";
    const spy = spyGit();
    const git: GitRunner = (call) =>
      spy.git({
        ...call,
        env: Object.fromEntries(Object.entries(call.env).map(([k, v]) => [k, v === https ? remote : v])),
      });
    let asked = 0;
    const { f, publication, comments, end } = await setUp({
      git,
      remoteUrl: https,
      publisherToken: async (current) => {
        asked++;
        // An update lands while the secret is read: the push was authorized under revision 1.
        current.binding = { ...enrolled, revision: 2 };
        return "token-read-under-revision-1";
      },
    });
    remote = f.remote.url;
    const result = await publication.publish(end);
    expect(asked).toBe(1);
    expect(result).toMatchObject({ push: { state: "held", outcome: { reason: "binding-not-current" } } });
    expect(spy.count("push")).toBe(0);
    expect(spy.calls.some((c) => c.credential !== undefined)).toBe(false);
    expect(await f.remote.head("feature")).toBe(f.head);
    expect(comments).toHaveLength(0);
  });

  it("holds a candidate a gate refuses, pushes nothing, and says why in the comment", async () => {
    const { f, outbox, publication, comments, end } = await setUp({
      evidence: async (f) => {
        const commit = await commitIn(f.remote, f.clone, f.head, ".github/workflows/ci.yml");
        return {
          verify: await passed(f, commit),
          verifyLabels: ["test"],
          candidate: { commit, parent: f.head },
          items: [{ kind: "review", nativeId: 5000001, status: "addressed" }],
          inputsBound: true,
        };
      },
    });
    const result = await publication.publish(end);
    expect(result).toMatchObject({ complete: true, push: { state: "held" }, reason: "protected-path" });
    expect(await f.remote.head("feature")).toBe(f.head);
    expect(comments[0]!.body).toContain("No commit was pushed (`protected-path`).");
    expect((await outbox.get("github-42", feedbackEffectIds(end.batch.batchId).push))?.state).toBe("held");
  });

  it("holds a candidate whose verify receipts are only provisional, even with inputsBound claimed, and pushes nothing", async () => {
    const { f, outbox, publication, comments, end } = await setUp({
      evidence: async (f) => ({
        verify: await passed(f, f.candidate, 0, "provisional"),
        verifyLabels: ["test"],
        candidate: { commit: f.candidate, parent: f.head },
        items: [{ kind: "review", nativeId: 5000001, status: "addressed" }],
        // Even a reader that claimed bound inputs: the receipts themselves say provisional.
        inputsBound: true,
      }),
    });
    const result = await publication.publish(end);
    expect(result).toMatchObject({ complete: true, push: { state: "held" }, reason: "verify-failed" });
    expect(await f.remote.head("feature")).toBe(f.head);
    expect(comments[0]!.body).toContain("No commit was pushed (`verify-failed`).");
    expect((await outbox.get("github-42", feedbackEffectIds(end.batch.batchId).push))?.state).toBe("held");
  });

  it("holds a provisional candidate: no push, a held effect, and a comment that claims no verification", async () => {
    const spy = spyGit();
    const { f, outbox, publication, comments, end, secretReads } = await setUp({
      git: spy.git,
      // A held push opens no secret: an unreadable one does not stop the hold being recorded.
      secretValues: async () => {
        throw new Error("an unrelated secret that cannot be read");
      },
      evidence: async (f) => ({
        verify: await passed(f, f.candidate),
        verifyLabels: ["test"],
        candidate: { commit: f.candidate, parent: f.head },
        items: [{ kind: "review", nativeId: 5000001, status: "addressed", note: "done" }],
        inputsBound: false,
      }),
    });
    expect(await publication.publish(end)).toMatchObject({
      complete: true,
      push: { state: "held", outcome: { reason: "verify-provisional" } },
      comment: { state: "success" },
      reason: "verify-provisional",
    });
    expect(spy.count("push")).toBe(0);
    expect(await f.remote.head("feature")).toBe(f.head);
    // The held push is what raises the Attention item, with its reason.
    const held = await outbox.get("github-42", feedbackEffectIds(end.batch.batchId).push);
    expect(held).toMatchObject({ state: "held", outcome: { reason: "verify-provisional" } });
    expect(comments).toHaveLength(1);
    expect(comments[0]!.body).toContain("No commit was pushed (`verify-provisional`).");
    expect(comments[0]!.body).not.toMatch(/Verification|passed/);
    expect(secretReads()).toBe(0);
  });

  it("holds a push that passed every other gate when the secret values cannot be read (#2152)", async () => {
    const { f, outbox, publication, end, secretReads } = await setUp({
      secretValues: async () => {
        throw new Error("a secret file that cannot be read");
      },
    });
    expect(await publication.publish(end)).toMatchObject({
      complete: true,
      push: { state: "held", outcome: { reason: "secret-in-diff" } },
      reason: "secret-in-diff",
    });
    expect(secretReads()).toBe(1);
    expect(await f.remote.head("feature")).toBe(f.head);
    expect(await outbox.get("github-42", feedbackEffectIds(end.batch.batchId).push)).toMatchObject({ state: "held" });
  });

  it("comments without a push when verification failed", async () => {
    const { outbox, publication, comments, end } = await setUp({
      evidence: async (f) => ({
        verify: await passed(f, f.head, 1),
        verifyLabels: ["test"],
        items: [{ kind: "review", nativeId: 5000001, status: "unaddressed", note: "tests fail" }],
        inputsBound: true,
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

  it("settles a comment whose answer was lost by its own tagged comment, never posting twice", async () => {
    const { publication, comments, end, loseComment } = await setUp();
    loseComment();
    expect(await publication.publish(end)).toMatchObject({ complete: false, comment: { state: "uncertain" } });
    expect(await publication.publish(end)).toMatchObject({ complete: true, comment: { state: "success" } });
    expect(comments).toHaveLength(1);
  });

  it("settles a lost comment by its stored intent once the render has changed, posting nothing again", async () => {
    const { outbox, publication, comments, end, current, lists, loseComment } = await setUp();
    loseComment();
    expect(await publication.publish(end)).toMatchObject({ complete: false, comment: { state: "uncertain" } });
    expect(comments).toHaveLength(1);
    // The reviewer's login changed: today's render is not the stored intent's body.
    current.login = "cal-renamed";
    expect(await publication.publish(end)).toMatchObject({
      complete: true,
      comment: { state: "success", outcome: { commentId: 1 } },
    });
    expect(comments).toHaveLength(1);
    expect(comments[0]!.body.startsWith("@cal ")).toBe(true);
    // Settled once: a later call returns the outcome and neither lists nor posts.
    const read = lists();
    expect(await publication.publish(end)).toMatchObject({ complete: true, comment: { state: "success" } });
    expect(lists()).toBe(read);
    expect(comments).toHaveLength(1);
    expect((await outbox.get("github-42", feedbackEffectIds(end.batch.batchId).comment))?.state).toBe("success");
  });

  it("leaves a lost comment uncertain after a changed render when the original is not listed", async () => {
    const { publication, comments, end, current, loseComment } = await setUp();
    loseComment();
    expect(await publication.publish(end)).toMatchObject({ comment: { state: "uncertain" } });
    comments.splice(0);
    current.login = "cal-renamed";
    expect(await publication.publish(end)).toMatchObject({ complete: false, comment: { state: "uncertain" } });
    expect(comments).toEqual([]);
  });

  it("does not settle a changed-render comment by a copy under another account", async () => {
    const { publication, comments, end, current, loseComment } = await setUp();
    loseComment();
    expect(await publication.publish(end)).toMatchObject({ comment: { state: "uncertain" } });
    comments[0]!.authorId = 9999;
    current.login = "cal-renamed";
    expect(await publication.publish(end)).toMatchObject({ complete: false, comment: { state: "uncertain" } });
    expect(comments).toHaveLength(1);
  });

  describe("authority after the intent", () => {
    it("reconciles an uncertain push read-only once the binding was disabled: no new push", async () => {
      let down = true;
      let pushes = 0;
      const spy = spyGit({ after: (sub) => (down && sub === "ls-remote" ? 128 : undefined) });
      // Every push is lost before it reaches the remote, and the remote cannot be read at first.
      const git: GitRunner = async (call) => {
        if (call.args[0] !== "push") return spy.git(call);
        pushes++;
        return { code: 128, stdout: "", raw: Buffer.alloc(0), truncated: false, stderr: "", timedOut: false };
      };
      const { f, publication, comments, end, current } = await setUp({ git });
      expect(await publication.publish(end)).toMatchObject({ complete: false, push: { state: "uncertain" } });
      expect(pushes).toBe(1);
      current.binding = { ...enrolled, revision: 2, state: "disabled" };
      down = false;
      // The remote still names the head: not applied, and not retried without authority.
      expect(await publication.publish(end)).toMatchObject({
        complete: false,
        push: { state: "uncertain", blocked: "binding-not-current" },
      });
      expect(spy.count("ls-remote")).toBe(2);
      expect(pushes).toBe(1);
      expect(await f.remote.head("feature")).toBe(f.head);
      expect(comments).toEqual([]);
      // Enabled again at the batch's revision: the authority allows exactly this push now.
      current.binding = enrolled;
      expect(await publication.publish(end)).toMatchObject({ push: { state: "uncertain" } });
      expect(pushes).toBe(2);
    });

    describe("an open push whose evidence is provisional now", () => {
      /** B10's evidence for exactly the candidate: passing, but provisional (every real run's today). */
      const provisional = async (f: PublishFixture): Promise<FeedbackRunEvidence> => ({
        verify: await passed(f, f.candidate, 0, "provisional"),
        verifyLabels: ["test"],
        candidate: { commit: f.candidate, parent: f.head },
        items: [{ kind: "review", nativeId: 5000001, status: "addressed", note: "done" }],
        inputsBound: false,
      });
      for (const uncertain of [false, true])
        it(`reconciles ${uncertain ? "an uncertain" : "a pending"} push read-only and never sends it: blocked verify-provisional`, async () => {
          const spy = spyGit();
          const s = await setUp({ git: spy.git, evidence: provisional });
          await openPush(s, uncertain);
          // The remote still names the head (nothing was applied): a resend would be a new write.
          for (const _sweep of [1, 2])
            expect(await s.publication.publish(s.end)).toMatchObject({
              complete: false,
              push: { state: uncertain ? "uncertain" : "pending", blocked: "verify-provisional" },
            });
          expect(spy.count("ls-remote")).toBe(2);
          expect(spy.count("push")).toBe(0);
          expect(await s.f.remote.head("feature")).toBe(s.f.head);
          expect(s.comments).toEqual([]);
          expect(await s.publication.openBatches()).toEqual([{ batchId: s.end.batch.batchId, runId: "run-1" }]);
        });

      it("still reports an earlier push that did land, by reading the remote", async () => {
        const spy = spyGit();
        const s = await setUp({ git: spy.git, evidence: provisional });
        await openPush(s, true);
        // Pushed before the crash; only the answer was lost.
        await exec("git", ["push", "-q", s.f.remote.url, `${s.f.candidate}:refs/heads/feature`], {
          cwd: s.f.clone,
          env: s.f.remote.env,
        });
        expect(await s.publication.publish(s.end)).toMatchObject({
          complete: true,
          push: { state: "success", outcome: { remoteHead: s.f.candidate } },
        });
        expect(spy.count("push")).toBe(0);
        expect(s.comments).toHaveLength(1);
      });

      it("refuses a resend when the evidence names another candidate, even if it passes", async () => {
        const spy = spyGit();
        const s = await setUp({
          git: spy.git,
          evidence: async (f) => {
            const other = await commitIn(f.remote, f.clone, f.head, "other.txt");
            return {
              verify: await passed(f, other),
              verifyLabels: ["test"],
              candidate: { commit: other, parent: f.head },
              items: [],
              inputsBound: true,
            };
          },
        });
        await openPush(s, true);
        expect(await s.publication.publish(s.end)).toMatchObject({
          complete: false,
          push: { state: "uncertain", blocked: "candidate-mismatch" },
        });
        expect(spy.count("push")).toBe(0);
        expect(await s.f.remote.head("feature")).toBe(s.f.head);
      });

      /** What the run's evidence says now: no report at all, or a report without a candidate. */
      const lost = {
        "a missing report": async () => undefined,
        "a report without a candidate": async (f: PublishFixture): Promise<FeedbackRunEvidence> => ({
          verify: await passed(f, f.candidate, 0, "provisional"),
          verifyLabels: ["test"],
          items: [{ kind: "review", nativeId: 5000001, status: "addressed", note: "done" }],
          inputsBound: false,
        }),
      };
      for (const [name, evidence] of Object.entries(lost)) {
        it(`reads a previously uncertain push read-only with ${name}: lane open, no resend, no summary`, async () => {
          const spy = spyGit();
          const s = await setUp({ git: spy.git, evidence });
          await openPush(s, true);
          for (const _sweep of [1, 2])
            expect(await s.publication.publish(s.end)).toMatchObject({
              complete: false,
              push: { state: "uncertain", blocked: "no-candidate" },
            });
          expect(spy.count("ls-remote")).toBe(2);
          expect(spy.count("push")).toBe(0);
          expect(await s.f.remote.head("feature")).toBe(s.f.head);
          // No summary saying nothing was pushed while that is unknown.
          expect(s.comments).toEqual([]);
          expect(await s.publication.openBatches()).toEqual([{ batchId: s.end.batch.batchId, runId: "run-1" }]);
        });

        it(`records a previously uncertain push that did land with ${name}, and never says nothing was pushed`, async () => {
          const spy = spyGit();
          const s = await setUp({ git: spy.git, evidence });
          await openPush(s, true);
          await exec("git", ["push", "-q", s.f.remote.url, `${s.f.candidate}:refs/heads/feature`], {
            cwd: s.f.clone,
            env: s.f.remote.env,
          });
          const result = await s.publication.publish(s.end);
          expect(result).toMatchObject({ complete: true, push: { state: "success" } });
          expect(result.reason).toBeUndefined();
          expect(spy.count("push")).toBe(0);
          for (const comment of s.comments) expect(comment.body).not.toContain("No commit was pushed");
        });
      }

      it("reads an open push read-only for a run that did not complete", async () => {
        const spy = spyGit();
        const s = await setUp({ git: spy.git });
        await openPush(s, false);
        expect(await s.publication.publish({ ...s.end, status: "interrupted" })).toMatchObject({
          complete: false,
          push: { state: "pending", blocked: "no-candidate" },
        });
        expect(spy.count("push")).toBe(0);
        expect(s.comments).toEqual([]);
      });

      it("resends once the current evidence for exactly that candidate is input-bound", async () => {
        const spy = spyGit();
        const s = await setUp({ git: spy.git });
        await openPush(s, true);
        expect(await s.publication.publish(s.end)).toMatchObject({ complete: true, push: { state: "success" } });
        expect(spy.count("push")).toBe(1);
        expect(await s.f.remote.head("feature")).toBe(s.f.candidate);
      });
    });

    it("never pushes or reads for an open push once the binding is gone", async () => {
      const spy = spyGit({ after: (sub) => (sub === "push" || sub === "ls-remote" ? 128 : undefined) });
      const { publication, end, current } = await setUp({ git: spy.git });
      expect(await publication.publish(end)).toMatchObject({ push: { state: "uncertain" } });
      const calls = spy.calls.length;
      current.binding = undefined;
      expect(await publication.publish(end)).toMatchObject({
        complete: false,
        push: { state: "uncertain", blocked: "binding-not-current" },
      });
      expect(spy.calls.length).toBe(calls);
    });

    it("holds the push when the binding is replaced between the gates and the push", async () => {
      const spy = spyGit({
        before: (sub) => {
          // After the gates and the first authority read, before the push, the binding is re-enrolled.
          if (sub === "update-ref" && spy.count("update-ref") === 3) ctx.current.binding = { ...enrolled, revision: 2 };
        },
      });
      const ctx = await setUp({ git: spy.git });
      const result = await ctx.publication.publish(ctx.end);
      expect(result).toMatchObject({ push: { state: "held", outcome: { reason: "binding-not-current" } } });
      expect(spy.count("push")).toBe(0);
      expect(await ctx.f.remote.head("feature")).toBe(ctx.f.head);
      // The comment is held too: the binding that authorized the batch is not the current one.
      expect(result).toMatchObject({ complete: true, comment: { state: "held" } });
      expect(ctx.comments).toEqual([]);
    });

    it("holds the comment on the no-candidate path when the binding is disabled", async () => {
      const { outbox, publication, comments, end, current } = await setUp({
        evidence: async (f) => ({
          verify: await passed(f, f.head, 1),
          verifyLabels: ["test"],
          items: [{ kind: "review", nativeId: 5000001, status: "unaddressed" }],
          inputsBound: false,
        }),
      });
      current.binding = { ...enrolled, revision: 2, state: "disabled" };
      expect(await publication.publish(end)).toMatchObject({
        complete: true,
        comment: { state: "held", outcome: { reason: "binding-not-current" } },
      });
      expect(comments).toEqual([]);
      expect((await outbox.list("github-42")).map((v) => [v.intent.kind, v.state])).toEqual([["comment", "held"]]);
    });

    it("leaves an uncertain comment uncertain when its post is not listed, posting nothing again", async () => {
      const { publication, comments, end, loseComment } = await setUp();
      loseComment();
      expect(await publication.publish(end)).toMatchObject({ comment: { state: "uncertain" } });
      comments.splice(0); // The lost post did not land after all; the provider cannot say so.
      expect(await publication.publish(end)).toMatchObject({ complete: false, comment: { state: "uncertain" } });
      expect(comments).toEqual([]);
    });
  });
});
