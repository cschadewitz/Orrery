// `api.lifecycle` in a test daemon (#1932, experimental flag `hooks`; docs/hooks.md): through the
// production bootstrap, a plugin observes `run.finished` and gates `step.pre`. With the flag off a
// plugin sees no `api.lifecycle`, no gate is asked, no bus is started and runs log exactly what
// they logged before. A harmless synthetic canary sent through a gate that throws and through a
// gate's reason never reaches the run's public log, its private execution record, the step's
// error or the daemon's log unredacted.
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  parseOrreryConfig,
  sha256,
  silentLogger,
  type LifecycleEvent,
  type Logger,
  type OrreryEvent,
} from "@orrery/core";
import type { HookContainmentRefusal } from "@orrery/agents";
import { gateEvent } from "@orrery/engine";
import { executionEvents, HookTrustStore, InMemoryHookJournal } from "@orrery/store";
import { bootstrap } from "../src/bootstrap.js";
import { serveHookDispatch } from "../src/hook-dispatch-serve.js";

interface Probe {
  hasLifecycle?: boolean;
  block: boolean;
  /** What the gate does when it blocks: answer with a reason, or throw. */
  mode: "reason" | "throw";
  /** Another gate to register, which answers `hold`. */
  also?: string;
  /** Register the gate with `retainReason`. */
  retain: boolean;
  reason: string;
  finished: LifecycleEvent[];
  asked: LifecycleEvent[];
}
const probe = (): Probe => {
  const value: Probe = {
    block: false,
    mode: "reason",
    retain: false,
    reason: "frozen for the release",
    finished: [],
    asked: [],
  };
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
        if (!probe.block) return undefined;
        if (probe.mode === "throw") throw new Error("could not reach the freeze list: " + probe.reason);
        return { decision: "block", reason: probe.reason };
      },
      { id: "release-freeze", retainReason: probe.retain },
    );
    if (probe.also) api.lifecycle.gate(probe.also, () => ({ decision: "hold" }), { id: "notes" });
  },
};
`;

// Synthetic: no real credential. Its tail has i/l/o/u, which no ULID or hex id holds, so any six
// characters of it found anywhere are a disclosure.
const CANARY = "SYNTHETIC-CANARY-HOOKGATE-k3uR8iL5oQ2uX7iN";
const leaks = (value: unknown): boolean => {
  const text = JSON.stringify(value).toLowerCase();
  const tail = CANARY.slice(CANARY.lastIndexOf("-") + 1).toLowerCase();
  return Array.from({ length: tail.length - 5 }, (_, i) => tail.slice(i, i + 6)).some((w) => text.includes(w));
};

const SECRETIVE = `id: secretive
name: Secretive
inputSchema:
  fields:
    token: { type: string, sensitive: true }
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;

/** A logger that keeps every line, children included. */
function recordingLogger(): { logger: Logger; lines: unknown[] } {
  const lines: unknown[] = [];
  const make = (bound: Record<string, unknown>): Logger => {
    const log = (level: string, msg: string, fields?: Record<string, unknown>) =>
      void lines.push({ level, msg, ...bound, ...fields });
    return {
      log: (level, msg, fields) => log(level, msg, fields),
      debug: (msg, fields) => log("debug", msg, fields),
      info: (msg, fields) => log("info", msg, fields),
      warn: (msg, fields) => log("warn", msg, fields),
      error: (msg, fields) => log("error", msg, fields),
      child: (fields) => make({ ...bound, ...fields }),
    };
  };
  return { logger: make({}), lines };
}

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

async function daemon(logger: Logger = silentLogger) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-lifecycle-1932-"));
  dirs.push(dir);
  await writeFile(join(dir, "flow.yaml"), TINY);
  await writeFile(join(dir, "secretive.yaml"), SECRETIVE);
  await writeFile(join(dir, "plugin.mjs"), PLUGIN);
  const config = parseOrreryConfig({
    workflows: ["flow.yaml", "secretive.yaml"],
    templates: [],
    plugins: ["./plugin.mjs"],
  });
  return bootstrap({ config, configDir: dir, logger });
}

/** Run `secretive` with the canary as its sensitive input; return everything a run leaves behind. */
async function canaryRun(seen: Probe) {
  const { logger, lines } = recordingLogger();
  const app = await daemon(logger);
  const runId = await app.orchestrator.startRun({ workflowId: "secretive", vars: { token: CANARY } });
  const state = await app.orchestrator.run(runId);
  await app.lifecycle!.settled();
  const log = await app.orchestrator.stores.events.read(runId);
  // The private record kept for authoritative replay: what each event held before the public log scrubbed it.
  const authoritative = await executionEvents(log, app.orchestrator.stores.execution);
  // It holds the canary once, by design: the launch input itself, as `run.created` recorded it.
  // That is what makes it a secret of this run; everything else in the record is checked for it.
  const [created, ...rest] = authoritative;
  expect(created?.type === "run.created" && leaks(created.payload.vars)).toBe(true);
  const evidence = [{ ...created, payload: { ...(created?.payload as object), vars: "(the launch input)" } }, ...rest];
  const failed = rest.find((event) => event.type === "step.failed");
  const error = failed?.type === "step.failed" ? failed.payload.error : undefined;
  return { state, log, evidence, error, lines, asked: seen.asked };
}

const shape = (events: OrreryEvent[]) =>
  events.map((event) =>
    event.type === "step.failed"
      ? { type: event.type, code: event.payload.error.code, willRetry: event.payload.willRetry }
      : event.type,
  );

describe("with the hooks flag on", () => {
  it("lets a plugin observe run.finished", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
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

  it.each(["tool.pre", "permission.request"])(
    "refuses a plugin that gates %s, where only hooks are asked, rather than never asking it",
    async (name) => {
      vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
      probe().also = name;
      await expect(daemon()).rejects.toThrow(
        `a plugin's gate is not asked at ${name}: configure a hook there (docs/hooks.md)`,
      );
    },
  );

  it("asks a plugin's memory.admitting gate where orrery serve asks its hooks", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    probe().also = "memory.admitting";
    const app = await daemon();
    const dispatch = serveHookDispatch({
      app,
      storeDir: join(app.configDir, ".orrery"),
      trust: new HookTrustStore(join(app.configDir, ".orrery")),
      journal: new InMemoryHookJournal(),
      daemon: { instanceId: "dmn_1", workspaceId: "w", orreryVersion: "0.0.0", protocol: "2.0" },
      owner: { id: "local-owner", principals: () => [] },
      // No hook runs here.
      containment: { refusal: {} as HookContainmentRefusal },
    })!;
    try {
      const gates = dispatch.admissionGates;
      expect(gates.has("memory.admitting")).toBe(true);
      const note = { kind: "convention", owner: "user", place: "repo", level: "L1" } as const;
      const text = { length: 4, digest: sha256("text") };
      const event = gateEvent("memory.admitting", new Date(0).toISOString(), {}, { noteId: "mem_1", ...note, text });
      const verdict = await gates.decide(event, "continue");
      expect(verdict).toMatchObject({ decision: "hold", decidedBy: { gateId: "notes", failed: false } });
    } finally {
      await dispatch.close();
    }
  });

  it("lets a plugin gate step.pre: a block fails the step before it starts, not retried, naming the gate", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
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
        message: "step.pre gate release-freeze blocked the step",
        details: { gate: "release-freeze", failed: false },
      },
    });
    // The gate did not opt in to keep its reason, so none is recorded.
    expect(JSON.stringify(log)).not.toContain("frozen for the release");
    await app.lifecycle!.settled();
    expect(seen.finished).toEqual([
      expect.objectContaining({
        payload: expect.objectContaining({ status: "failed", outcome: "failure", errorCode: "HOOK_BLOCKED" }),
      }),
    ]);
  });
});

describe("a synthetic canary through a step.pre gate, with the hooks flag on", () => {
  it("is never recorded when the gate throws it: a fixed failure code and message only", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const seen = probe();
    Object.assign(seen, { block: true, mode: "throw", retain: true, reason: CANARY });
    const { state, log, evidence, error, lines } = await canaryRun(seen);
    expect(state.run.status).toBe("failed");
    expect(error).toEqual({
      code: "HOOK_BLOCKED",
      message: "step.pre gate release-freeze failed (HOOK_GATE_THREW), which counts as a block",
      details: { gate: "release-freeze", failed: true, failure: "HOOK_GATE_THREW" },
    });
    // The daemon logged the failure by its code and fixed message.
    expect(lines).toContainEqual(
      expect.objectContaining({
        msg: "lifecycle gate failed",
        gateId: "release-freeze",
        code: "HOOK_GATE_THREW",
        message: "the gate threw",
      }),
    );
    expect(leaks({ log, evidence, lines, run: state.run })).toBe(false);
  });

  it("drops a gate's reason that holds it unless the gate opted in", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const seen = probe();
    Object.assign(seen, { block: true, mode: "reason", retain: false, reason: `frozen: ${CANARY}` });
    const { log, evidence, error, lines } = await canaryRun(seen);
    expect(error).toEqual({
      code: "HOOK_BLOCKED",
      message: "step.pre gate release-freeze blocked the step",
      details: { gate: "release-freeze", failed: false },
    });
    expect(leaks({ log, evidence, lines })).toBe(false);
  });

  it("keeps an opted-in reason redacted by the run's redaction, in the public log and the private record alike", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const seen = probe();
    Object.assign(seen, { block: true, mode: "reason", retain: true, reason: `frozen: ${CANARY}` });
    const { log, evidence, error, lines } = await canaryRun(seen);
    expect(error).toEqual({
      code: "HOOK_BLOCKED",
      message: "step.pre gate release-freeze blocked the step",
      details: { gate: "release-freeze", failed: false, reason: "frozen: [REDACTED]" },
    });
    const publicFailed = log.find((event) => event.type === "step.failed");
    expect(publicFailed?.type === "step.failed" && publicFailed.payload.error.details).toEqual({
      gate: "release-freeze",
      failed: false,
      reason: "frozen: [REDACTED]",
    });
    expect(leaks({ log, evidence, lines })).toBe(false);
  });
});

describe("with the hooks flag off", () => {
  it("gives a plugin no api.lifecycle, asks no gate, starts no bus and changes no run", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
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
