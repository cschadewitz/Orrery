// `api.lifecycle` in a test daemon (#1932, incubating flag `hooks`; docs/hooks.md): through the
// production bootstrap, a plugin observes `run.finished` and gates `step.pre`. With the flag off a
// plugin sees no `api.lifecycle`, no gate is asked, no bus is started and runs log exactly what
// they logged before.
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { parseOrreryConfig, silentLogger, type LifecycleEvent, type OrreryEvent } from "@orrery/core";
import { bootstrap } from "../src/bootstrap.js";

interface Probe {
  hasLifecycle?: boolean;
  block: boolean;
  finished: LifecycleEvent[];
  asked: LifecycleEvent[];
}
const probe = (): Probe => {
  const value: Probe = { block: false, finished: [], asked: [] };
  (globalThis as { __lifecycleProbe1932?: Probe }).__lifecycleProbe1932 = value;
  return value;
};

const PLUGIN = `export default {
  name: "lifecycle-probe",
  register(api) {
    const probe = globalThis.__lifecycleProbe1932;
    probe.hasLifecycle = "lifecycle" in api;
    if (!api.lifecycle) return;
    api.lifecycle.on("run.finished", (event) => void probe.finished.push(event));
    api.lifecycle.gate(
      "step.pre",
      (event) => {
        probe.asked.push(event);
        return probe.block ? { decision: "block", reason: "frozen for the release" } : undefined;
      },
      { id: "release-freeze" },
    );
  },
};
`;

const TINY = `id: tiny
name: Tiny
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;

const dirs: string[] = [];
afterEach(async () => {
  vi.unstubAllEnvs();
  delete (globalThis as { __lifecycleProbe1932?: Probe }).__lifecycleProbe1932;
  await Promise.all(dirs.splice(0).map((dir) => rm(dir, { recursive: true, force: true })));
});

async function daemon() {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lifecycle-1932-"));
  dirs.push(dir);
  await writeFile(join(dir, "flow.yaml"), TINY);
  await writeFile(join(dir, "plugin.mjs"), PLUGIN);
  const config = parseOrreryConfig({ workflows: ["flow.yaml"], templates: [], plugins: ["./plugin.mjs"] });
  return bootstrap({ config, configDir: dir, logger: silentLogger });
}

const shape = (events: OrreryEvent[]) =>
  events.map((event) =>
    event.type === "step.failed"
      ? { type: event.type, code: event.payload.error.code, willRetry: event.payload.willRetry }
      : event.type,
  );

describe("with the hooks flag on", () => {
  it("lets a plugin observe run.finished", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "hooks");
    const seen = probe();
    const app = await daemon();
    expect(seen.hasLifecycle).toBe(true);
    const runId = await app.orchestrator.startRun({ workflowId: "tiny" });
    expect((await app.orchestrator.run(runId)).run.status).toBe("completed");
    await app.lifecycle!.settled();
    expect(seen.finished).toEqual([
      expect.objectContaining({
        version: 1,
        name: "run.finished",
        runId,
        payload: expect.objectContaining({ status: "completed", outcome: "success" }),
      }),
    ]);
    // The gate was asked before each step started, and let both run.
    expect(seen.asked.map((event) => event.name)).toEqual(["step.pre", "step.pre"]);
    expect(seen.asked[0]).toMatchObject({ runId, payload: { inputArtifactIds: [] } });
  });

  it("lets a plugin gate step.pre: a block fails the step before it starts, not retried, naming the gate", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "hooks");
    const seen = probe();
    seen.block = true;
    const app = await daemon();
    const runId = await app.orchestrator.startRun({ workflowId: "tiny" });
    const state = await app.orchestrator.run(runId);
    expect(state.run.status).toBe("failed");
    const log = await app.orchestrator.stores.events.read(runId);
    expect(shape(log)).toEqual([
      "run.created",
      "run.started",
      "step.scheduled",
      { type: "step.failed", code: "HOOK_BLOCKED", willRetry: false },
      "run.failed",
    ]);
    const failed = log.find((event) => event.type === "step.failed");
    expect(failed?.payload).toMatchObject({
      effect: "none",
      error: {
        message: "step.pre gate release-freeze blocked the step: frozen for the release",
        details: { gate: "release-freeze", failed: false, reason: "frozen for the release" },
      },
    });
    await app.lifecycle!.settled();
    expect(seen.finished).toEqual([
      expect.objectContaining({
        payload: expect.objectContaining({ status: "failed", outcome: "failure", errorCode: "HOOK_BLOCKED" }),
      }),
    ]);
  });
});

describe("with the hooks flag off", () => {
  it("gives a plugin no api.lifecycle, asks no gate, starts no bus and changes no run", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const seen = probe();
    seen.block = true;
    const app = await daemon();
    expect(seen.hasLifecycle).toBe(false);
    expect(app.lifecycle).toBeUndefined();
    expect(app.orchestrator.lifecycleGates).toBeUndefined();
    const runId = await app.orchestrator.startRun({ workflowId: "tiny" });
    expect((await app.orchestrator.run(runId)).run.status).toBe("completed");
    expect(shape(await app.orchestrator.stores.events.read(runId))).toEqual([
      "run.created",
      "run.started",
      "step.scheduled",
      "step.started",
      "step.completed",
      "step.scheduled",
      "step.started",
      "step.completed",
      "run.completed",
    ]);
    expect(seen.asked).toEqual([]);
    expect(seen.finished).toEqual([]);
  });
});
