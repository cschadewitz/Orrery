/**
 * Feedback triggers' failure matrix (#1852, C10; experimental flag `feedback-triggers`), on the same
 * composed pipeline as the end-to-end acceptance (`feedback-pipeline-fixture.ts`).
 *
 * - **Crash and restart.** A daemon process (`feedback-pipeline-child.ts`) is SIGKILLed at each
 *   named boundary of the write order; a daemon restarted over the same store with a higher fence
 *   runs on. After it, the same three invariants always hold: no accepted event lost, no second run
 *   for a batch, no second publication for an effect. Each point also has its expected end state.
 * - **Authority negatives.** A spoofed actor, a fork, a protected path, a revoked principal and a
 *   changed profile each produce a specific reason code and no run, or no push.
 * - **Loops.** Orrery's own comment and push start nothing, a review quoting Orrery's tagged comment
 *   is still only feedback, and the round limit holds the lane until an approval.
 * - **Two daemons** on one store: only the lease holder polls; a stale fence cannot seal or publish.
 *
 * Cases that push run verify on bound inputs (`bound`: the production `systemFeedbackVerifyIsolation`
 * given to the trusted nodes), so the run's own steps record the input-bound evidence publication
 * needs; nothing marks it in the test. They need a host that offers bound verify inputs (Linux with
 * a usable system bubblewrap): elsewhere they do not run, and where
 * `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify inputs workflow) its absence fails them.
 * Without bound inputs every push is held (`verify-provisional`), and the hold path has its own
 * crash points here, which run everywhere.
 */
import { execFile, execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { childBundle } from "@orrery/testing/child-bundle";
import { syncHead } from "@orrery/testing/bare-remote";
import { issueTriggerPrincipal, triggersModel } from "@orrery/daemon";
import {
  BINDING_ID,
  BRANCH,
  createFeedbackWorld,
  feedbackVerifyOffer,
  openFeedbackDaemon,
  type FeedbackDaemon,
  type FeedbackWorld,
} from "./feedback-pipeline-fixture.js";

const cleanup: (() => Promise<unknown>)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
  vi.unstubAllEnvs();
});
const SLOW = 180_000;
const HOUR = 3_600_000;
/** Whether the push cases run here: the host offers bound verify inputs, or the run requires them. */
const pushes = (await feedbackVerifyOffer()) !== undefined || process.env["ORRERY_REQUIRE_VERIFY_ISOLATION"] === "1";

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
/** Every commit the remote's branch was ever moved to, oldest first (from its reflog). */
const branchLog = (w: FeedbackWorld) =>
  execFileSync("git", ["reflog", "show", "--format=%H", `refs/heads/${BRANCH}`], {
    cwd: w.remote.dir,
    env: w.remote.env,
    encoding: "utf8",
  })
    .trim()
    .split("\n")
    .reverse();
/** The effect ids of the tagged comments on the pull request, one entry per comment. */
const commentEffects = (w: FeedbackWorld) =>
  w.github
    .issueComments(w.repositoryId, w.prNumber)
    .map((c) => /<!-- orrery-effect v1 (\S+) [0-9a-f]{64} -->$/.exec(c.body)?.[1])
    .filter((id): id is string => id !== undefined);

/** The three invariants, after any crash and restart. */
async function invariants(w: FeedbackWorld, d: FeedbackDaemon) {
  const batches = await d.batches();
  const lanes = await d.lanes.list();
  // 1. No accepted event lost: each is in a sealed batch or still pending in its lane.
  const held = new Set([...batches.flatMap((b) => b.events.map((e) => e.eventId)), ...lanes.flatMap((l) => l.pending)]);
  for (const event of await d.events()) if (event.state === "accepted") expect(held).toContain(event.eventId);
  // 2. No second run for a batch.
  const runs = await d.runs();
  const perBatch = new Map<string, number>();
  for (const run of runs) {
    const batchId = (await d.app.orchestrator.getState(run.id)).run.vars["batchId"] as string;
    perBatch.set(batchId, (perBatch.get(batchId) ?? 0) + 1);
  }
  for (const [, count] of perBatch) expect(count).toBe(1);
  // 3. No second publication for an effect: each push effect moved the branch at most once, and
  //    each comment effect has at most one comment.
  const pushes = branchLog(w).slice(1);
  expect(new Set(pushes).size).toBe(pushes.length);
  expect(pushes.length).toBeLessThanOrEqual(batches.length);
  const comments = commentEffects(w);
  expect(new Set(comments).size).toBe(comments.length);
  return { batches, runs, pushes, comments };
}

const childSource = fileURLToPath(new URL("./feedback-pipeline-child.ts", import.meta.url));
/** Run one daemon process over the world until it dies at `point` (or finishes without reaching it). */
async function crashAt(w: FeedbackWorld, point: string, bound: boolean): Promise<"killed" | "done"> {
  const bundled = childBundle("feedback-pipeline-child", { entries: { child: childSource } })?.child;
  const args = [
    ...(bundled ? [bundled] : ["--import", "tsx", childSource]),
    w.root,
    "2",
    String(HOUR),
    point,
    bound ? "1" : "0",
  ];
  try {
    const { stdout } = await promisify(execFile)(process.execPath, args, {
      timeout: 120_000,
      env: { ...process.env, ORRERY_EXPERIMENTAL: "feedback-triggers" },
    });
    return stdout === "done" ? "done" : "killed";
  } catch (error) {
    const e = error as { signal?: string; code?: number; stderr?: string };
    if (e.signal === "SIGKILL" || e.code === 87) return "killed";
    throw new Error(`the daemon process failed: ${e.stderr ?? String(error)}`, { cause: error });
  }
}

/** A world with an enabled binding and one review waiting to be read. */
async function reviewed() {
  const w = await world();
  const first = await openFeedbackDaemon(w, { fence: 1 });
  await first.cycle();
  await first.close();
  w.github.submitReview(w.repositoryId, w.prNumber, {
    userId: w.reviewerId,
    state: "CHANGES_REQUESTED",
    body: "Please mark what you addressed.",
  });
  return w;
}

/** Restart over the same store with a higher fence, and run until nothing moves. */
async function restart(w: FeedbackWorld, bound: boolean) {
  const d = await daemon(w, { fence: 3, skewMs: 4 * HOUR, bound });
  for (let i = 0; i < 4; i++) await d.cycle();
  return d;
}

/** What the restarted daemon has settled at, per crash point. */
interface Settled {
  lane: Record<string, unknown>;
  pushes: number;
  comments: number;
  /** The outbox's state per effect kind, when it has one. */
  effects?: Partial<Record<"push" | "comment", string>>;
}
const published: Settled = { lane: { state: "idle" }, pushes: 1, comments: 1 };

describe("crash at each named boundary, then restart", () => {
  // On the push path (verify on bound inputs: the run's own input-bound evidence), so publication is reached.
  const pushPath: [string, Settled][] = [
    ["after-payload", published],
    ["after-record", published],
    ["after-checkpoint", published],
    ["after-batch", published],
    ["after-intent", published],
    // Killed inside admission, claim bound and nothing created: the dispatcher finds the claim
    // unfinished and hands it to the recovery sweep, which reconciles it and creates the run.
    ["after-admission-material", published],
    // Killed after admission reserved the run's execution policy and before the run existed: the
    // reconcile finds no run, so it creates the reserved one under the same reservation.
    ["after-policy-reserved", published],
    // Killed inside admission after the run was created and before its execution policy was
    // published: admission reserved that policy before creating the run (#2151), so the
    // recovery sweep's reconcile publishes exactly it and accepts the same run.
    ["after-run-created", published],
    ["after-admission", published],
    // The run's process died mid-step: the batch ends as interrupted, nothing is published.
    ["after-candidate-commit", { lane: { state: "held", reason: "run-interrupted" }, pushes: 0, comments: 0 }],
    ["after-push-intent", published],
    ["before-push", published],
    ["after-push", published],
    ["after-push-outcome", published],
    // A comment intent with no comment found is never posted again on its own: it stays
    // uncertain, and the lane stays occupied, named for an operator (Attention).
    [
      "after-comment-intent",
      {
        lane: { state: "publishing", reason: "effect-uncertain" },
        pushes: 1,
        comments: 0,
        effects: { push: "success", comment: "uncertain" },
      },
    ],
    ["after-comment", published],
    ["after-comment-outcome", published],
  ];
  for (const [point, expected] of pushPath)
    it.runIf(pushes)(
      `${point}: nothing lost, one run, one publication per effect`,
      async () => {
        const w = await reviewed();
        expect(await crashAt(w, point, true)).toBe("killed");
        await settled(w, await restart(w, true), expected);
      },
      SLOW,
    );

  // On the hold path (provisional verify, no bound inputs), the push is held and only the comment is posted.
  const held: Settled = { lane: { state: "held", reason: "verify-provisional" }, pushes: 0, comments: 1 };
  const holdPath: [string, Settled][] = [
    // A push intent opened before the hold was recorded stays open: it is never sent on
    // provisional evidence (blocked, `verify-provisional`), so no comment follows and the lane
    // stays occupied, named for an operator (Attention).
    [
      "after-push-intent",
      {
        lane: { state: "publishing", reason: "verify-provisional" },
        pushes: 0,
        comments: 0,
        effects: { push: "pending" },
      },
    ],
    ["after-push-outcome", held],
    ["after-comment", held],
    ["after-comment-outcome", held],
  ];
  for (const [point, expected] of holdPath)
    it(
      `${point} on the hold path: never pushed, at most one comment`,
      async () => {
        const w = await reviewed();
        expect(await crashAt(w, point, false)).toBe("killed");
        await settled(w, await restart(w, false), expected);
      },
      SLOW,
    );
});

async function settled(w: FeedbackWorld, d: FeedbackDaemon, expected: Settled) {
  const { batches, runs, pushes, comments } = await invariants(w, d);
  expect(batches).toHaveLength(1);
  expect(runs).toHaveLength(1);
  expect(await d.lanes.get(d.key())).toMatchObject(expected.lane);
  expect(pushes).toHaveLength(expected.pushes);
  expect(comments).toHaveLength(expected.comments);
  if (expected.effects) {
    const effects = Object.fromEntries(
      (await d.outbox.list(d.outboxId)).map((entry) => [entry.intent.kind, entry.state]),
    );
    expect(effects).toEqual(expected.effects);
  }
  if (expected.lane["state"] === "publishing") {
    // What `serve` answers: the lane, with why its effect is open, and a change that says so.
    const { trigger } = await triggersModel({ source: d.reads.source }).get({
      bindingId: BINDING_ID,
      laneStates: ["publishing"],
    });
    expect(trigger.laneViews).toEqual([
      expect.objectContaining({ prNumber: w.prNumber, state: "publishing", reason: expected.lane["reason"] }),
    ]);
    expect(d.changes).toContainEqual(
      expect.objectContaining({ bindingId: BINDING_ID, kind: "lane", prNumber: w.prNumber }),
    );
  }
  expect(d.failedExecutions).toEqual([]);
}

/** A world whose binding is enabled by its first cycle, with that daemon. */
async function enabled(options: Parameters<typeof openFeedbackDaemon>[1] = { fence: 1 }, binding = {}) {
  const w = await createFeedbackWorld({ binding });
  cleanup.push(() => w.close());
  const d = await daemon(w, options);
  await d.cycle();
  expect(await d.binding()).toMatchObject({ state: "enabled" });
  return { w, d };
}
const review = (w: FeedbackWorld, userId: number, body = "Please mark what you addressed.", prNumber = w.prNumber) =>
  w.github.submitReview(w.repositoryId, prNumber, { userId, state: "CHANGES_REQUESTED", body });

describe("authority negatives: a reason code, and no run or no push", () => {
  it(
    "binds the reviewer by id: a stranger renamed to the enrolled login is never journaled",
    async () => {
      const { w, d } = await enabled();
      w.github.renameUser(w.reviewerId, "cal-moved");
      w.github.renameUser(w.strangerId, "cal");
      const spoofed = review(w, w.strangerId);
      const real = review(w, w.reviewerId);
      await d.intake.tick();
      const events = await d.events();
      // Accounts outside the enrollment are dropped before the journal; the enrolled id is not.
      expect(events.map((e) => e.nativeId)).not.toContain(spoofed.id);
      expect(events.find((e) => e.nativeId === real.id)).toMatchObject({
        state: "accepted",
        actor: { id: w.reviewerId, login: "cal-moved" },
      });
    },
    SLOW,
  );

  it(
    "starts nothing for a pull request from a fork: it is never scanned",
    async () => {
      const { w, d } = await enabled();
      const fork = w.github.addRepository("mallory", "widgets");
      const pr = w.github.openPullRequest(w.repositoryId, {
        head: { ref: "feature/fork", sha: (await w.remote.head(BRANCH))!, repositoryId: fork.id },
        authorId: w.strangerId,
      });
      review(w, w.reviewerId, "From a fork.", pr.number);
      await d.cycle();
      await d.cycle();
      expect((await d.events()).filter((e) => e.subject.prNumber === pr.number)).toEqual([]);
      expect(await d.lanes.get(d.key(pr.number))).toBeUndefined();
      expect(await d.runs()).toEqual([]);
    },
    SLOW,
  );

  it.runIf(pushes)(
    "holds the push when the run touched a protected path, even on input-bound evidence",
    async () => {
      const { w, d } = await enabled({ fence: 1, agent: "protected-path", bound: true });
      const head = (await w.remote.head(BRANCH))!;
      review(w, w.reviewerId);
      await d.cycle();
      expect(await d.runs()).toHaveLength(1);
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "held", reason: "protected-path" });
      expect(branchLog(w)).toEqual([head]);
      expect(commentEffects(w)).toHaveLength(1);
    },
    SLOW,
  );

  it(
    "asks nothing once the trigger principal is revoked, before or after the batch sealed",
    async () => {
      // After the batch sealed: the dispatcher's gate suspends the binding, and no run is admitted.
      const { w, d } = await enabled();
      review(w, w.reviewerId);
      await d.intake.tick();
      await d.batcher.intake(await d.binding());
      d.advance(120_000);
      expect(await d.batcher.pass(await d.binding())).toEqual([expect.objectContaining({ kind: "sealed" })]);
      await d.auth.credentials.revoke((await d.binding()).principal!.credentialId);
      expect(await d.dispatcher.pass(await d.binding())).toEqual([{ kind: "suspended", reason: "principal-revoked" }]);
      expect(await d.binding()).toMatchObject({ state: "suspended", reason: "principal-revoked" });
      await d.cycle();
      expect(await d.runs()).toEqual([]);
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "sealed" });

      // Before anything is read: no source secret for a revoked principal, so the source is
      // blocked before any request and nothing is journaled.
      const other = await enabled();
      await other.d.auth.credentials.revoke((await other.d.binding()).principal!.credentialId);
      review(other.w, other.w.reviewerId);
      await other.d.cycle();
      expect(other.d.intake.health()).toEqual([
        expect.objectContaining({ bindingId: BINDING_ID, state: "blocked", reason: "source-secret-unavailable" }),
      ]);
      expect((await other.d.events()).filter((e) => e.state === "accepted")).toEqual([]);
      expect(await other.d.runs()).toEqual([]);
    },
    SLOW,
  );

  it(
    "reads no source token for a trigger principal without the token grant (#2152)",
    async () => {
      // A credential as a build before the grant issued it: it still resolves, and reads no token.
      const { w, d } = await enabled();
      const binding = await d.binding();
      await d.auth.credentials.revoke(binding.principal!.credentialId);
      const principal = await issueTriggerPrincipal(d.auth.credentials, binding);
      await d.bindings.update(binding.bindingId, binding.revision, (b) => ({ ...b, principal }));
      review(w, w.reviewerId);
      await d.cycle();
      expect(d.intake.health()).toEqual([
        expect.objectContaining({ bindingId: BINDING_ID, state: "blocked", reason: "source-secret-unavailable" }),
      ]);
      expect((await d.events()).filter((e) => e.state === "accepted")).toEqual([]);
      expect(await d.runs()).toEqual([]);
    },
    SLOW,
  );

  it(
    "suspends the binding when its profile changed, and admits nothing",
    async () => {
      let digest = "";
      const { w, d } = await enabled({ fence: 1, profileDigest: () => digest || `sha256:${"d".repeat(64)}` });
      digest = `sha256:${"e".repeat(64)}`;
      review(w, w.reviewerId);
      await d.cycle();
      expect(await d.binding()).toMatchObject({ state: "suspended", reason: "profile-changed" });
      expect(await d.runs()).toEqual([]);
    },
    SLOW,
  );
});

describe("loops", () => {
  it.runIf(pushes)(
    "takes a review quoting Orrery's tagged comment as feedback only, even from the publisher's own account",
    async () => {
      // The publisher token's account is also an enrolled reviewer (a shared account).
      const { w, d } = await enabled({ fence: 1, bound: true });
      review(w, w.reviewerId);
      await d.cycle();
      await syncHead(w.github, w.remote, w.repositoryId, w.prNumber);
      const [own] = w.github.issueComments(w.repositoryId, w.prNumber);
      // Orrery's own comment and push: nothing accepted, nothing sealed.
      await d.cycle();
      expect((await d.events()).filter((e) => e.state === "accepted")).toHaveLength(1);
      expect(await d.batches()).toHaveLength(1);

      // A review that quotes the tagged comment, tag and all, is a review: one more round.
      const quoted = review(w, w.reviewerId, `> ${own!.body.split("\n").join("\n> ")}\n\nAlso this.`);
      await d.cycle();
      expect((await d.events()).find((e) => e.nativeId === quoted.id)).toMatchObject({ state: "accepted" });
      expect(await d.runs()).toHaveLength(2);
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "idle", rounds: 2 });
      expect(commentEffects(w)).toHaveLength(2);
    },
    SLOW,
  );

  it.runIf(pushes)(
    "holds the lane at the round limit until an approval",
    async () => {
      const { w, d } = await enabled({ fence: 1, bound: true });
      for (let round = 1; round <= 3; round++) {
        review(w, w.reviewerId, `Round ${round}.`);
        await d.cycle();
        await syncHead(w.github, w.remote, w.repositoryId, w.prNumber);
        expect(await d.lanes.get(d.key())).toMatchObject({ state: "idle", rounds: round });
      }
      const pushed = branchLog(w);
      expect(pushed).toHaveLength(4);
      // A fourth round is held: its event is kept, nothing runs.
      review(w, w.reviewerId, "Round 4.");
      await d.cycle();
      await d.cycle();
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "held", reason: "round-limit", rounds: 3 });
      expect(await d.runs()).toHaveLength(3);
      expect(branchLog(w)).toEqual(pushed);
      const { pending } = (await d.lanes.get(d.key()))!;
      expect(pending).toHaveLength(1);

      // An approval resets the count: the kept review goes on, as the first round of a new count.
      w.github.submitReview(w.repositoryId, w.prNumber, { userId: w.reviewerId, state: "APPROVED" });
      await d.cycle();
      expect(await d.lanes.get(d.key())).toMatchObject({ state: "idle", rounds: 1, pending: [] });
      expect(await d.runs()).toHaveLength(4);
      expect(branchLog(w)).toHaveLength(5);
    },
    SLOW * 2,
  );
});

describe("two daemons on one store", () => {
  it.runIf(pushes)(
    "only the lease holder polls and writes; a lower fence cannot seal or publish after a higher one",
    async () => {
      const { w, d: first } = await enabled({ fence: 1, holder: "first", bound: true });
      const second = await daemon(w, { fence: 2, holder: "second", bound: true });
      expect(first.leased).toBe(true);
      expect(second.leased).toBe(false);
      expect(await second.intake.tick()).toEqual({ status: "standby" });

      review(w, w.reviewerId, "Round 1.");
      // The second daemon reads nothing and writes nothing.
      await expect(second.cycle()).resolves.toMatchObject({ tick: { status: "standby" }, sealed: [], dispatched: [] });
      expect(await second.lanes.get(second.key())).toBeUndefined();
      await first.cycle();
      expect(await first.runs()).toHaveLength(1);
      await syncHead(w.github, w.remote, w.repositoryId, w.prNumber);
      await first.close();

      // A daemon with a higher fence takes over and writes the lane.
      const third = await daemon(w, { fence: 3, holder: "third", bound: true });
      review(w, w.reviewerId, "Round 2.");
      await third.cycle();
      expect(await third.lanes.get(third.key())).toMatchObject({ state: "idle", fence: 3, rounds: 2 });
      await syncHead(w.github, w.remote, w.repositoryId, w.prNumber);
      await third.close();

      // A daemon that comes back with the lower fence holds the lease and still writes nothing.
      const stale = await daemon(w, { fence: 2, holder: "stale", bound: true });
      expect(stale.leased).toBe(true);
      review(w, w.reviewerId, "Round 3.");
      await stale.cycle().catch(() => undefined);
      expect(await stale.lanes.get(stale.key())).toMatchObject({ fence: 3, rounds: 2 });
      expect(await stale.runs()).toHaveLength(2);
      expect(branchLog(w)).toHaveLength(3);
      expect(commentEffects(w)).toHaveLength(2);
    },
    SLOW * 2,
  );
});
