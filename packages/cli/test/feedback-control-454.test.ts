/**
 * Pause, cancel and inspect as `orrery serve` answers them (#454, #1852): `triggers.setEnabled` over
 * the stores and runs of the production pipeline, and `intake.list` and `intake.get` over its
 * journal and protected payloads.
 */
import { readdir, stat } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { intakeModel, triggersControl, type MethodContext } from "@orrery/daemon";
import type { FeedbackBinding } from "@orrery/core";
import { Orchestrator } from "@orrery/engine";
import type { TriggersSettleEffectParams } from "@orrery/protocol";
import { InMemoryFeedbackBindingStore } from "@orrery/store";
import { feedbackControl } from "../src/feedback-control.js";
import { feedbackReads } from "../src/feedback-reads.js";
import {
  BINDING_ID,
  createFeedbackWorld,
  openFeedbackDaemon,
  WORKSPACE_ID,
  type FeedbackDaemonOptions,
} from "./feedback-pipeline-fixture.js";

const cleanup: (() => Promise<unknown>)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
  vi.unstubAllEnvs();
});

const SLOW = 120_000;
const CALL = {} as MethodContext;

async function open(options: FeedbackDaemonOptions = {}) {
  const world = await createFeedbackWorld();
  cleanup.push(() => world.close());
  const daemon = await openFeedbackDaemon(world, { fence: 1, ...options });
  cleanup.push(() => daemon.close());
  // The first cycle baselines and enables the binding.
  await daemon.cycle();
  return { world, daemon };
}

/** A daemon with one admitted run whose agent is in its turn (the run reads `waiting` on it) and stays there. */
async function openRunning() {
  let waiting!: () => void;
  const atAgent = new Promise<void>((resolve) => (waiting = resolve));
  const { world, daemon } = await open({ agent: "wait", at: (point) => point === "agent-waiting" && waiting() });
  world.github.submitReview(world.repositoryId, world.prNumber, {
    userId: world.reviewerId,
    state: "CHANGES_REQUESTED",
    body: "Handle the empty list.",
  });
  await daemon.intake.tick();
  await daemon.pipeline.cycle();
  daemon.advance(120_000);
  await daemon.pipeline.cycle();
  await atAgent;
  const [run] = await daemon.runs();
  // Closing waits for what runs, so end it first, whatever the test got to.
  cleanup.push(() => daemon.app.orchestrator.cancel(run!.id));
  return { world, daemon, runId: run!.id };
}

describe("settling an open effect", () => {
  it(
    "stops a comment nobody can confirm, for the reason shown, and the pull request takes feedback again",
    async () => {
      let lost = 0;
      const { world, daemon } = await open({ loseComment: () => ++lost === 1 });
      const review = (body: string) =>
        world.github.submitReview(world.repositoryId, world.prNumber, {
          userId: world.reviewerId,
          state: "CHANGES_REQUESTED",
          body,
        });
      review("Handle the empty list.");
      await daemon.cycle();
      const lane = await daemon.lanes.get(daemon.key());
      expect(lane).toMatchObject({ state: "publishing", reason: "effect-uncertain" });
      const unsettled = (await daemon.outbox.list(daemon.outboxId, { open: true })).map((view) => view.intent);
      expect(unsettled.map((intent) => intent.kind)).toEqual(["comment"]);
      const { effectId } = unsettled[0]!;
      const control = triggersControl(daemon.control);
      const settle = (request: TriggersSettleEffectParams) => control.settleEffect!(request, () => undefined);

      // Another reason, or another effect, is not what the person was shown: nothing is written.
      for (const request of [
        { effectId, reason: "verify-provisional" },
        { effectId: "comment-unknown", reason: "effect-uncertain" },
      ])
        await expect(settle({ bindingId: BINDING_ID, ...request })).rejects.toMatchObject({ code: "REVISION_STALE" });
      expect((await daemon.outbox.get(daemon.outboxId, effectId))?.state).toBe("uncertain");

      // Behind a cycle in progress, a caller who lost the right to it by then stops nothing.
      let cycled = false;
      const cycle = daemon.pipeline.cycle().then(() => (cycled = true));
      const shown = { bindingId: BINDING_ID, effectId, reason: "effect-uncertain" };
      const revoked = () => {
        throw new Error(cycled ? "revoked while it waited" : "asked too early");
      };
      await expect(control.settleEffect!(shown, revoked)).rejects.toThrow("revoked while it waited");
      await cycle;
      expect((await daemon.outbox.get(daemon.outboxId, effectId))?.state).toBe("uncertain");

      daemon.changes.length = 0;
      expect(await settle({ bindingId: BINDING_ID, effectId, reason: "effect-uncertain" })).toEqual({
        bindingId: BINDING_ID,
        effectId,
        settledBy: "person",
        kind: "comment",
        outcome: "failed",
        reason: "settled-by-person",
      });
      expect(daemon.changes).toEqual([
        expect.objectContaining({ bindingId: BINDING_ID, kind: "lane", prNumber: world.prNumber }),
      ]);
      const after = await daemon.lanes.get(daemon.key());
      expect(after?.activeBatchId).toBeUndefined();
      // The comment was never sent again.
      expect(lost).toBe(1);
      await expect(settle({ bindingId: BINDING_ID, effectId, reason: "effect-uncertain" })).rejects.toMatchObject({
        code: "REVISION_STALE",
      });
    },
    SLOW,
  );

  it(
    "is refused while another process runs the triggers, or none does here",
    async () => {
      const { daemon, world } = await open();
      const control = triggersControl(daemon.control);
      const settle = (request: TriggersSettleEffectParams) => control.settleEffect!(request, () => undefined);
      const request = { bindingId: BINDING_ID, effectId: "push-1", reason: "effect-uncertain" };
      const second = await openFeedbackDaemon(world, { fence: 2, holder: "other" });
      cleanup.push(() => second.close());
      await expect(triggersControl(second.control).settleEffect!(request, () => undefined)).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
      });
      await expect(settle(request)).rejects.toMatchObject({ code: "REVISION_STALE" });
      const { attachSettle: _never, ...unattached } = feedbackControl({
        workspaceId: WORKSPACE_ID,
        bindings: daemon.bindings,
        credentials: daemon.auth.credentials,
        orchestrator: daemon.app.orchestrator,
        reads: daemon.reads,
      });
      await expect(triggersControl(unattached).settleEffect!(request, () => undefined)).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
      });
    },
    SLOW,
  );
});

describe("pause, resume and cancel", () => {
  it(
    "pauses and leaves the run alone, then cancels it from the paused trigger, and the lane is held",
    async () => {
      const { daemon, runId } = await openRunning();
      const control = triggersControl(daemon.control);
      const { revision } = await daemon.binding();

      const paused = await control.setEnabled({ bindingId: BINDING_ID, revision, enabled: false });
      expect(paused).toMatchObject({ state: "disabled", revision: revision + 1, cancelled: [], notCancelled: [] });
      expect((await daemon.app.orchestrator.getSummary(runId)).status).toBe("waiting");
      expect(daemon.changes).toContainEqual(expect.objectContaining({ bindingId: BINDING_ID, kind: "binding" }));

      const cancelled = await control.setEnabled({
        bindingId: BINDING_ID,
        revision: paused.revision,
        enabled: false,
        cancel: true,
      });
      expect(cancelled).toMatchObject({
        state: "disabled",
        revision: paused.revision,
        cancelled: [runId],
        notCancelled: [],
      });
      await daemon.settleRuns();
      expect((await daemon.app.orchestrator.getSummary(runId)).status).toBe("cancelled");
      const events = await daemon.app.orchestrator.stores.events.read(runId);
      expect(events.find((event) => event.type === "run.cancelled")?.payload).toMatchObject({
        actor: { principalId: (await daemon.binding()).principal!.id },
      });

      // The sweeps run for a paused binding too: nothing is published, and the lane says why.
      await daemon.pipeline.cycle();
      await daemon.pipeline.cycle();
      expect(await daemon.lanes.get(daemon.key())).toMatchObject({ state: "held", reason: "run-interrupted" });
      // Nothing is left to cancel, and saying so is not an error.
      expect(
        await control.setEnabled({ bindingId: BINDING_ID, revision: paused.revision, enabled: false, cancel: true }),
      ).toMatchObject({ cancelled: [], notCancelled: [] });

      const resumed = await control.setEnabled({ bindingId: BINDING_ID, revision: paused.revision, enabled: true });
      expect(resumed.state).toBe("enabled");
    },
    SLOW,
  );

  it(
    "pauses and cancels in one call, and refuses a revision the binding has moved past",
    async () => {
      const { daemon, runId } = await openRunning();
      const control = triggersControl(daemon.control);
      const { revision } = await daemon.binding();
      await expect(
        control.setEnabled({ bindingId: BINDING_ID, revision: revision - 1, enabled: false, cancel: true }),
      ).rejects.toMatchObject({ code: "REVISION_STALE" });
      expect((await daemon.app.orchestrator.getSummary(runId)).status).toBe("waiting");
      expect(await control.setEnabled({ bindingId: BINDING_ID, revision, enabled: false, cancel: true })).toMatchObject(
        { state: "disabled", cancelled: [runId], notCancelled: [] },
      );
      await daemon.settleRuns();
      expect((await daemon.app.orchestrator.getSummary(runId)).status).toBe("cancelled");
    },
    SLOW,
  );

  it(
    "keeps the pause and names the run it could not cancel once the trigger's credential is revoked",
    async () => {
      const { daemon, runId } = await openRunning();
      const { revision, principal } = await daemon.binding();
      await daemon.auth.credentials.revoke(principal!.credentialId);
      expect(
        await triggersControl(daemon.control).setEnabled({
          bindingId: BINDING_ID,
          revision,
          enabled: false,
          cancel: true,
        }),
      ).toMatchObject({
        state: "disabled",
        cancelled: [],
        notCancelled: [{ runId, reason: "principal-revoked" }],
      });
      expect((await daemon.app.orchestrator.getSummary(runId)).status).toBe("waiting");
    },
    SLOW,
  );

  it.each(["revoked", "replaced"] as const)(
    "stops a cancel already under way when the trigger's credential is %s",
    async (how) => {
      const { daemon, runId } = await openRunning();
      const binding = await daemon.binding();
      const { orchestrator } = daemon.app;
      // The grant is good when the request begins and goes while the run's state is being read.
      let checked = 0;
      let gone = false;
      const summary = orchestrator.getSummary.bind(orchestrator);
      const reading = vi.spyOn(orchestrator, "getSummary").mockImplementation(async (id) => {
        if (!gone) {
          gone = true;
          expect(checked).toBe(1);
          if (how === "revoked") await daemon.auth.credentials.revoke(binding.principal!.credentialId);
        }
        return summary(id);
      });
      const control = feedbackControl({
        workspaceId: WORKSPACE_ID,
        bindings: {
          get: async () =>
            gone && how === "replaced"
              ? { ...binding, principal: { ...binding.principal!, credentialId: "cred_other" } }
              : binding,
          update: () => Promise.reject(new Error("not used")),
        },
        credentials: {
          current: (id) => {
            checked++;
            return daemon.auth.credentials.current(id);
          },
        },
        orchestrator,
        reads: daemon.reads,
      });
      expect(await control.cancelRuns!(binding, [runId])).toEqual({
        cancelled: [],
        notCancelled: [{ runId, reason: "principal-revoked" }],
      });
      expect(gone).toBe(true);
      reading.mockRestore();
      expect((await orchestrator.getSummary(runId)).status).toBe("waiting");
      expect((await orchestrator.events(runId)).some((event) => event.type === "run.cancelled")).toBe(false);
    },
    SLOW,
  );

  it(
    "answers cancelled only for a run its own record says the trigger cancelled",
    async () => {
      const { daemon, runId } = await openRunning();
      const binding = await daemon.binding();
      const { orchestrator } = daemon.app;
      const control = feedbackControl({
        workspaceId: WORKSPACE_ID,
        bindings: daemon.bindings,
        credentials: daemon.auth.credentials,
        orchestrator,
        reads: daemon.reads,
        confirmMs: 0,
      });
      const cancelling = vi.spyOn(orchestrator, "cancel");
      // Asked, and still going: requested, not cancelled.
      cancelling.mockImplementationOnce(async () => undefined);
      expect(await control.cancelRuns!(binding, [runId])).toEqual({
        cancelled: [],
        notCancelled: [{ runId, reason: "cancel-requested" }],
      });
      // It ended without the trigger's cancel between the read and the call, which then does nothing.
      const cancel = Orchestrator.prototype.cancel.bind(orchestrator);
      cancelling.mockImplementationOnce(async (id) => {
        await cancel(id, "someone else");
        await daemon.settleRuns();
      });
      expect(await control.cancelRuns!(binding, [runId])).toEqual({
        cancelled: [],
        notCancelled: [{ runId, reason: "run-ended" }],
      });
    },
    SLOW,
  );

  it(
    "never cancels a run the trigger's principal did not start",
    async () => {
      const { daemon } = await open();
      const runId = await daemon.app.orchestrator.startRun({ workflowId: "address-feedback" });
      const outcome = await daemon.control.cancelRuns!(await daemon.binding(), [runId]);
      expect(outcome).toEqual({ cancelled: [], notCancelled: [{ runId, reason: "run-not-owned" }] });
      expect((await daemon.app.orchestrator.getSummary(runId)).status).not.toBe("cancelled");
    },
    SLOW,
  );

  it(
    "does not find a binding of another workspace, and changes nothing in it",
    async () => {
      const { daemon } = await open();
      const elsewhere = feedbackControl({
        workspaceId: "ws_other",
        bindings: daemon.bindings,
        credentials: daemon.auth.credentials,
        orchestrator: daemon.app.orchestrator,
        reads: daemon.reads,
      });
      const before = await daemon.binding();
      const params = { bindingId: BINDING_ID, revision: before.revision, enabled: false };
      await expect(triggersControl(elsewhere).setEnabled(params)).rejects.toMatchObject({ code: "TRIGGER_NOT_FOUND" });
      await expect(
        elsewhere.bindings.update(BINDING_ID, before.revision, (binding) => ({ ...binding, state: "disabled" })),
      ).rejects.toMatchObject({ code: "TRIGGER_NOT_FOUND" });
      expect(await daemon.binding()).toEqual(before);
    },
    SLOW,
  );
});

describe("inspect", () => {
  it(
    "pages what the trigger has seen, answers a review's text, and writes nothing",
    async () => {
      const { world, daemon } = await open({ agent: "nothing" });
      world.github.submitReview(world.repositoryId, world.prNumber, {
        userId: world.reviewerId,
        state: "CHANGES_REQUESTED",
        body: "Handle the empty list.",
        comments: [{ path: "src.txt", line: 1, body: "This line." }],
      });
      await daemon.intake.tick();

      const files = async () => {
        const out: Record<string, string> = {};
        for (const entry of await readdir(world.configDir, { recursive: true, withFileTypes: true }))
          if (entry.isFile()) {
            const path = join(entry.parentPath, entry.name);
            const { size, mtimeMs } = await stat(path);
            out[path] = `${size}:${mtimeMs}`;
          }
        return out;
      };
      const before = await files();
      const intake = intakeModel({ source: daemon.reads.intake, mayReadPayload: () => true });
      const first = await intake.list({ bindingId: BINDING_ID, limit: 1 });
      expect(first.events).toHaveLength(1);
      const rest = await intake.list({ bindingId: BINDING_ID, after: first.next! });
      const events = [...first.events, ...rest.events];
      expect(rest.next).toBeUndefined();
      expect(events.map((event) => [event.kind, event.state, event.hasPayload]).sort()).toEqual([
        ["review", "accepted", true],
        ["review_comment", "accepted", true],
      ]);
      const text = async (kind: string) =>
        (
          await intake.get(
            { bindingId: BINDING_ID, eventId: events.find((e) => e.kind === kind)!.eventId, payload: true },
            CALL,
          )
        ).payload;
      expect(await text("review")).toEqual({ state: "present", body: "Handle the empty list." });
      expect(await text("review_comment")).toEqual({ state: "present", body: "This line.", path: "src.txt", line: 1 });
      expect(await files()).toEqual(before);
    },
    SLOW,
  );

  it("answers a snapshot only of a binding that did not change while its journal was read", async () => {
    const world = await createFeedbackWorld();
    cleanup.push(() => world.close());
    const daemon = await openFeedbackDaemon(world, { fence: 1 });
    cleanup.push(() => daemon.close());
    const stored = await daemon.binding();
    const bindings = new InMemoryFeedbackBindingStore();
    await bindings.create(stored);
    let writes = 0;
    let journalReads = 0;
    const touch = async (change: (binding: FeedbackBinding) => FeedbackBinding) => {
      const now = (await bindings.get(BINDING_ID))!;
      await bindings.update(BINDING_ID, now.revision, change);
    };
    const reads = feedbackReads({
      storeDir: join(world.configDir, "store"),
      workspaceId: WORKSPACE_ID,
      bindings,
      payloads: { get: async () => undefined },
      journal: {
        events: async () => {
          journalReads++;
          if (writes-- > 0) await touch((binding) => ({ ...binding }));
          return [];
        },
      },
    });
    const generation = (await reads.intake.binding(BINDING_ID))!.generation;
    // Written once during the read: read again, and the later generation is the answer.
    writes = 1;
    const snapshot = await reads.intake.current(BINDING_ID, "iev_none");
    expect(journalReads).toBe(2);
    expect(snapshot).toEqual({ binding: await reads.intake.binding(BINDING_ID), event: undefined });
    expect(snapshot.binding!.generation).not.toBe(generation);
    // Written on every read: refused, never answered from two states.
    writes = 100;
    await expect(reads.intake.current(BINDING_ID, "iev_none")).rejects.toMatchObject({ code: "REVISION_STALE" });
    // Removed and enrolled again under the same id, at a revision seen before: another generation.
    const enrolled = await reads.intake.binding(BINDING_ID);
    await bindings.remove(BINDING_ID, (await bindings.get(BINDING_ID))!.revision);
    expect(await reads.intake.current(BINDING_ID, "iev_none")).toEqual({ binding: undefined, event: undefined });
    await bindings.create({ ...stored, principal: { ...stored.principal!, credentialId: "cred_other" } });
    const again = await reads.intake.binding(BINDING_ID);
    expect(new Set([again!.generation, enrolled!.generation, generation]).size).toBe(3);
  });
});
