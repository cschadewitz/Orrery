/**
 * The stages after intake as `orrery serve` composes them (#2152; #1852, experimental flag
 * `feedback-triggers`): `createFeedbackPipeline` and `startFeedbackTriggers`. Nothing runs while
 * the flag is off, and nothing holds a lease while no repository is enrolled; a daemon that does
 * not poll the store stands by; each holding of the dispatch lease takes the next durable lane
 * fence. The end-to-end cases (`feedback-acceptance-1852.test.ts`, the failure matrix) drive the
 * same composition through the fixture.
 */
import { stat, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { feedbackEffectKey } from "@orrery/store";
import { FEEDBACK_INTAKE_LEASE } from "@orrery/integrations/github";
import { createFeedbackPipeline, FEEDBACK_DISPATCH_LEASE, startFeedbackTriggers } from "../src/feedback-pipeline.js";
import {
  BINDING_ID,
  createFeedbackWorld,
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

describe("the feedback pipeline in the daemon (#2152)", () => {
  it("is not built while the flag is off, and serve starts nothing", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const wiring = {} as Parameters<typeof createFeedbackPipeline>[0];
    expect(createFeedbackPipeline(wiring)).toBeUndefined();
    expect(await startFeedbackTriggers({} as Parameters<typeof startFeedbackTriggers>[0])).toBeUndefined();
  });

  it("holds no lease and does nothing while no repository is enrolled", async () => {
    const w = await world();
    const d = await daemon(w, { holder: "solo" });
    const leases = d.app.orchestrator.stores.leases;
    const binding = await d.binding();
    await d.bindings.remove(BINDING_ID, binding.revision);
    expect(await d.pipeline.cycle()).toEqual({ status: "idle" });
    expect(await leases.get(FEEDBACK_DISPATCH_LEASE)).toBeUndefined();
    expect(await d.lanes.list()).toEqual([]);
  });

  it("takes the next durable lane fence on each holding of the dispatch lease", async () => {
    const w = await world();
    const first = await daemon(w, { holder: "first" });
    expect(first.leased).toBe(true);
    expect(first.writer.fence).toBe(1);
    await first.cycle();
    expect(await first.lanes.list()).toEqual([]);
    await first.close();
    const second = await daemon(w, { holder: "second" });
    expect(second.writer.fence).toBe(2);
    // The counter is in the store: a third process reads it there.
    await second.close();
    const third = await daemon(w, { holder: "third" });
    expect(third.writer.fence).toBe(3);
  });

  it("stands by, holding no dispatch lease, while another process polls the store", async () => {
    const w = await world();
    const polling = await daemon(w, { holder: "polling" });
    await polling.intake.tick();
    const leases = polling.app.orchestrator.stores.leases;
    expect((await leases.get(FEEDBACK_INTAKE_LEASE))?.holder).toBe("polling");
    // It gives up the dispatch lease, as it would once another daemon polls; the other still waits.
    await polling.pipeline.close();
    const other = await daemon(w, { holder: "other" });
    expect(other.leased).toBe(false);
    expect(await other.pipeline.cycle()).toEqual({ status: "standby" });
    expect(await leases.get(FEEDBACK_DISPATCH_LEASE)).toBeUndefined();
  });

  it("keeps one comment tag key in the auth directory, owner-only, and refuses a damaged one", async () => {
    const w = await world();
    const dir = join(w.configDir, "auth");
    const key = await feedbackEffectKey(dir);
    expect(key).toHaveLength(32);
    expect(await feedbackEffectKey(dir)).toEqual(key);
    const [a, b] = await Promise.all([
      feedbackEffectKey(join(w.root, "race")),
      feedbackEffectKey(join(w.root, "race")),
    ]);
    expect(a).toEqual(b);
    if (process.platform !== "win32") expect((await stat(join(dir, "feedback-effect-key"))).mode & 0o777).toBe(0o600);
    await writeFile(join(dir, "feedback-effect-key"), "short");
    await expect(feedbackEffectKey(dir)).rejects.toMatchObject({ code: "CONFIG_INVALID" });
  });
});
