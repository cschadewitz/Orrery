/**
 * Feedback triggers end to end (#1852, C10; incubating flag `feedback-triggers`): a review on the
 * fake GitHub, through the intake journal, a sealed batch, admission as the trigger principal, an
 * owned root worktree, a scripted edit, verify and the trusted candidate, to publication.
 *
 * Main holds every push as `verify-provisional` (verify inputs are not bound independently yet), so
 * the first case asserts that hold through the production evidence path. The second case marks the
 * run's evidence input-bound in the test composition only (`inputBound`, as the C6b cross-check
 * does) to show the push and comment path to the end: two rounds, then an approval ends the loop.
 */
import { execFileSync } from "node:child_process";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { feedbackEffectIds } from "@orrery/engine";
import { silentLogger } from "@orrery/core";
import { InMemoryLeaseStore } from "@orrery/store";
import { syncHead } from "@orrery/testing/bare-remote";
import { createFeedbackIntake } from "../src/feedback-intake.js";
import {
  BRANCH,
  createFeedbackWorld,
  openFeedbackDaemon,
  type FeedbackDaemon,
  type FeedbackWorld,
} from "./feedback-pipeline-fixture.js";

const cleanup: (() => Promise<unknown>)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "feedback-triggers"));
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
  vi.unstubAllEnvs();
});

async function world(): Promise<FeedbackWorld> {
  const w = await createFeedbackWorld();
  cleanup.push(() => w.close());
  return w;
}
async function daemon(w: FeedbackWorld, options: Parameters<typeof openFeedbackDaemon>[1]): Promise<FeedbackDaemon> {
  const d = await openFeedbackDaemon(w, options);
  cleanup.push(() => d.close());
  return d;
}
/** Every update the remote's branch ever had, oldest first: pushes are counted, never inferred. */
const branchLog = (w: FeedbackWorld) =>
  execFileSync("git", ["reflog", "show", "--format=%H", `refs/heads/${BRANCH}`], {
    cwd: w.remote.dir,
    env: w.remote.env,
    encoding: "utf8",
  })
    .trim()
    .split("\n")
    .reverse();
const tagged = (w: FeedbackWorld) =>
  w.github.issueComments(w.repositoryId, w.prNumber).filter((c) => c.body.includes("orrery-effect"));

const SLOW = 120_000;

describe("feedback triggers end to end, with the flag on", () => {
  it(
    "holds the push as verify-provisional through the production evidence path, and says so once",
    async () => {
      const w = await world();
      // A held push opens no catalog value: one that cannot be read does not stop the hold.
      const d = await daemon(w, {
        fence: 1,
        catalogValue: async () => {
          throw new Error("an unrelated secret file that cannot be read");
        },
      });
      const head = (await w.remote.head(BRANCH))!;

      // Enrollment's baseline, then the binding is enabled; nothing before it is dispatched.
      await d.cycle();
      expect(await d.binding()).toMatchObject({ state: "enabled", baseline: { maxPrNumber: w.prNumber } });

      const review = w.github.submitReview(w.repositoryId, w.prNumber, {
        userId: w.reviewerId,
        state: "CHANGES_REQUESTED",
        body: "Please mark what you addressed in src.txt.",
      });
      const { sealed, dispatched, recovered, published } = await d.cycle();

      // Journal: one accepted observation of the review, its text only in protected storage.
      const accepted = (await d.events()).filter((e) => e.state === "accepted");
      expect(accepted).toEqual([expect.objectContaining({ kind: "review", nativeId: review.id })]);
      // Batch: sealed against the pull request's head, holding exactly that event.
      expect(sealed).toEqual([{ kind: "sealed", batch: expect.objectContaining({ headSha: head }) }]);
      const batch = (sealed[0] as { batch: { batchId: string; events: { eventId: string }[] } }).batch;
      expect(batch.events.map((e) => e.eventId)).toEqual([accepted[0]!.eventId]);
      // Admission: one run, as the trigger principal, from the batch's intent.
      expect(dispatched).toEqual([expect.objectContaining({ kind: "running", batchId: batch.batchId })]);
      const intent = await d.lanes.getIntent(batch.batchId);
      expect(intent).toMatchObject({
        idempotencyKey: `feedback.${batch.batchId}`,
        principalId: `feedback-trigger.${(await d.binding()).bindingId}`,
        command: { gitRef: `refs/heads/${BRANCH}`, expectedGitRefObject: head },
        receipt: { runId: expect.any(String) },
      });
      const [run] = await d.runs();
      expect(run).toMatchObject({ id: intent!.receipt!.runId, status: "completed" });
      const state = await d.app.orchestrator.getState(run!.id);
      // An owned root worktree of the pull request's head.
      expect(state.run.workspace.rootProvisioning).toMatchObject({ ref: `refs/heads/${BRANCH}`, baseCommit: head });
      const candidate = Object.values(state.artifacts).find((a) => a.kind === "feedback-candidate")?.data;
      expect(candidate).toMatchObject({ v: 2, parent: head, candidate: expect.any(String), assurance: "provisional" });

      // Run ended: the recovery sweep hands it to publication, which holds the push.
      expect(recovered).toEqual([expect.objectContaining({ kind: "publishing" })]);
      expect(published).toEqual([
        expect.objectContaining({ kind: "held", result: expect.objectContaining({ reason: "verify-provisional" }) }),
      ]);
      const ids = feedbackEffectIds(batch.batchId);
      expect(await d.outbox.get(d.outboxId, ids.push)).toMatchObject({
        state: "held",
        outcome: { reason: "verify-provisional" },
      });
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "held", reason: "verify-provisional" });
      // Nothing was pushed: the branch was never updated after the pull request opened.
      expect(await w.remote.head(BRANCH)).toBe(head);
      expect(branchLog(w)).toEqual([head]);
      // One summary comment, tagged, saying why, and claiming no verification.
      const comments = tagged(w);
      expect(comments).toHaveLength(1);
      expect(comments[0]!.body).toContain("verify-provisional");
      expect(comments[0]!.body).not.toMatch(/Verification|passed/);

      // Further cycles change nothing: no second run, push or comment.
      await d.cycle();
      await d.cycle();
      expect(await d.runs()).toHaveLength(1);
      expect(tagged(w)).toHaveLength(1);
      expect(branchLog(w)).toEqual([head]);
      expect(d.failedExecutions).toEqual([]);
      expect(d.catalogReads()).toBe(0);
    },
    SLOW,
  );

  it(
    "with test-only input-bound evidence: pushes and comments once per round, a second round, then an approval ends the loop",
    async () => {
      const w = await world();
      const d = await daemon(w, { fence: 1, inputBound: true });
      const head = (await w.remote.head(BRANCH))!;
      await d.cycle();

      // Round 1.
      w.github.submitReview(w.repositoryId, w.prNumber, {
        userId: w.reviewerId,
        state: "CHANGES_REQUESTED",
        body: "Please mark what you addressed.",
        comments: [{ path: "src.txt", line: 1, body: "Here." }],
      });
      const first = await d.cycle();
      expect(first.sealed).toEqual([{ kind: "sealed", batch: expect.objectContaining({ headSha: head }) }]);
      const batch1 = (first.sealed[0] as { batch: { batchId: string; events: unknown[] } }).batch;
      // The review and its inline comment, in one batch.
      expect(batch1.events).toHaveLength(2);
      expect(first.published).toEqual([expect.objectContaining({ kind: "ended" })]);
      const pushed1 = (await w.remote.head(BRANCH))!;
      expect(pushed1).not.toBe(head);
      expect(await d.outbox.get(d.outboxId, feedbackEffectIds(batch1.batchId).push)).toMatchObject({
        state: "success",
        intent: { expectedHead: head, candidate: pushed1 },
      });
      // Exactly the run's candidate, on the batch's head, as trusted code.
      expect(execFileSync("git", ["rev-parse", `${pushed1}^`], { cwd: w.remote.dir, encoding: "utf8" }).trim()).toBe(
        head,
      );
      expect(branchLog(w)).toEqual([head, pushed1]);
      // A push that passed the earlier gates was scanned for the catalog's values.
      expect(d.catalogReads()).toBeGreaterThan(0);
      expect(tagged(w)).toHaveLength(1);
      expect(tagged(w)[0]!.body).toContain("@cal");
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "idle", rounds: 1 });

      // GitHub moves the pull request's head to the pushed commit. Orrery's own push and comment
      // are not feedback: nothing is journaled as accepted, no batch, no run.
      await syncHead(w.github, w.remote, w.repositoryId, w.prNumber);
      const quiet = await d.cycle();
      expect(quiet.sealed.filter((o) => o.kind === "sealed")).toEqual([]);
      expect(await d.runs()).toHaveLength(1);

      // Round 2, on the new head.
      w.github.submitReview(w.repositoryId, w.prNumber, {
        userId: w.reviewerId,
        state: "COMMENTED",
        body: "One more.",
      });
      const second = await d.cycle();
      expect(second.sealed).toEqual([{ kind: "sealed", batch: expect.objectContaining({ headSha: pushed1 }) }]);
      expect(second.published).toEqual([expect.objectContaining({ kind: "ended" })]);
      const pushed2 = (await w.remote.head(BRANCH))!;
      expect(branchLog(w)).toEqual([head, pushed1, pushed2]);
      expect(tagged(w)).toHaveLength(2);
      expect(await d.runs()).toHaveLength(2);
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "idle", rounds: 2 });

      // An approval from the enrolled reviewer ends the loop: the round count resets, no run.
      await syncHead(w.github, w.remote, w.repositoryId, w.prNumber);
      w.github.submitReview(w.repositoryId, w.prNumber, { userId: w.reviewerId, state: "APPROVED" });
      await d.cycle();
      await d.cycle();
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "idle", rounds: 0 });
      expect(await d.runs()).toHaveLength(2);
      expect(branchLog(w)).toEqual([head, pushed1, pushed2]);
      expect(tagged(w)).toHaveLength(2);
      expect(d.failedExecutions).toEqual([]);
    },
    SLOW,
  );
});

describe("with the flag off", () => {
  it("builds no intake, so nothing is journaled, dispatched or published", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const w = await world();
    expect(
      createFeedbackIntake({
        configDir: w.configDir,
        storeDir: `${w.configDir}/store`,
        workspaceId: "ws",
        config: () => ({}) as never,
        credentials: { currentForPrincipal: () => [] },
        leases: new InMemoryLeaseStore(),
        holder: "daemon",
        logger: silentLogger,
      }),
    ).toBeUndefined();
  });
});
