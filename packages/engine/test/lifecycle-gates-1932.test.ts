// Lifecycle gates (#1932, incubating flag `hooks`; docs/hooks.md): a gate may only make a decision
// stricter. A weaker, invalid, thrown or late answer is refused, recorded as a gate failure and
// counts as the event's failure decision. Also `api.lifecycle`'s registration rules.
import { afterEach, describe, expect, expectTypeOf, it, vi } from "vitest";
import {
  gateEvent,
  LifecycleRegistry,
  runGates,
  type Gate,
  type GateFailure,
  type LifecycleDelivery,
  type ObserverFailure,
  type Stricter,
} from "@orrery/engine";
import type { HookGateEvent } from "@orrery/core";
import { at, RUN, STEP } from "./lifecycle-fixtures.js";

const ids = { runId: RUN, stepRunId: STEP };
const toolPre = gateEvent("tool.pre", at(0), ids, {
  tool: "Bash",
  kind: "execute",
  title: { text: "psql", length: 4 },
  paths: [],
  decision: "allow",
  basis: "rule",
});
const stepPre = gateEvent("step.pre", at(0), ids, { inputArtifactIds: [] });
const permissionRequest = gateEvent("permission.request", at(0), ids, {
  tool: "Bash",
  title: { text: "psql", length: 4 },
  paths: [],
  basis: "default",
  options: [{ id: "allow-once", label: "Allow once" }],
});

const gate = <E extends HookGateEvent>(id: string, answer: Gate<E>["gate"]): Gate<E> => ({ id, gate: answer });
const options = (failures: GateFailure[] = []) => ({
  timeoutMs: 1000,
  failed: (f: GateFailure) => void failures.push(f),
});

afterEach(() => {
  vi.useRealTimers();
});

describe("Stricter", () => {
  it("admits only decisions at least as strict as the current one", () => {
    expectTypeOf<Stricter<"tool.pre", "continue">>().toEqualTypeOf<"continue" | "ask" | "deny">();
    expectTypeOf<Stricter<"tool.pre", "ask">>().toEqualTypeOf<"ask" | "deny">();
    expectTypeOf<Stricter<"tool.pre", "deny">>().toEqualTypeOf<"deny">();
    expectTypeOf<Stricter<"step.completing", "retry">>().toEqualTypeOf<"retry" | "fail">();
    expectTypeOf<Stricter<"step.pre", "continue">>().toEqualTypeOf<"continue" | "block">();
  });
});

describe("runGates", () => {
  it("refuses a weaker decision and records it as a gate failure", async () => {
    const failures: GateFailure[] = [];
    const verdict = await runGates(
      toolPre,
      "ask",
      [gate("loosen", () => ({ decision: "continue" }))],
      options(failures),
    );
    // A failed tool.pre gate counts as deny: the weaker answer made things stricter, never looser.
    expect(verdict.decision).toBe("deny");
    expect(verdict.failures).toEqual(failures);
    expect(failures).toEqual([
      {
        gateId: "loosen",
        event: "tool.pre",
        runId: RUN,
        stepRunId: STEP,
        reason: "weaker",
        message: "answered continue, weaker than ask",
        counted: "deny",
      },
    ]);
    expect(verdict.decidedBy).toEqual({ gateId: "loosen", reason: "answered continue, weaker than ask", failed: true });
    expect(verdict.answers).toEqual([]);
  });

  it("takes stricter answers in turn and asks no gate once the decision is the strongest", async () => {
    const last = vi.fn(() => undefined);
    const verdict = await runGates(
      toolPre,
      "continue",
      [
        gate("ask", () => ({ decision: "ask" })),
        gate("same", (_event, current) => ({ decision: current })),
        gate("deny", () => ({ decision: "deny", reason: "production database" })),
        gate("late", last),
      ],
      options(),
    );
    expect(verdict.decision).toBe("deny");
    expect(verdict.decidedBy).toEqual({ gateId: "deny", reason: "production database", failed: false });
    expect(verdict.answers.map((answer) => answer.gateId)).toEqual(["ask", "same", "deny"]);
    expect(verdict.failures).toEqual([]);
    expect(last).not.toHaveBeenCalled();
  });

  it("tells each gate the decision that stands so far", async () => {
    const seen: string[] = [];
    await runGates(
      toolPre,
      "continue",
      [
        gate("a", (_event, current) => (seen.push(current), { decision: "ask" })),
        gate("b", (_event, current) => void seen.push(current)),
      ],
      options(),
    );
    expect(seen).toEqual(["continue", "ask"]);
  });

  it("keeps the current decision when a gate has no objection", async () => {
    for (const answer of [undefined, {}, { reason: "fine" }])
      expect((await runGates(toolPre, "ask", [gate("quiet", () => answer)], options())).decision).toBe("ask");
    expect((await runGates(stepPre, "continue", [], options())).decision).toBe("continue");
  });

  it("refuses an answer its event does not take: allow, a field of another event, an unknown field", async () => {
    for (const answer of [{ decision: "allow" }, { decision: "deny" }, { note: "n" }, { verdict: "ok" }]) {
      const failures: GateFailure[] = [];
      const verdict = await runGates(stepPre, "continue", [gate("bad", () => answer as never)], options(failures));
      expect(verdict.decision).toBe("block");
      expect(failures).toEqual([expect.objectContaining({ gateId: "bad", reason: "invalid", counted: "block" })]);
    }
  });

  it("counts a gate that throws as its event's failure decision", async () => {
    const failures: GateFailure[] = [];
    const boom = gate<"step.pre">("boom", () => {
      throw new Error("no database");
    });
    expect((await runGates(stepPre, "continue", [boom], options(failures))).decision).toBe("block");
    expect(failures).toEqual([expect.objectContaining({ reason: "threw", message: "no database", counted: "block" })]);
    // At permission.request a failure leaves the ask to reach the person unchanged.
    const ask = await runGates(permissionRequest, "continue", [boom as never], options());
    expect(ask.decision).toBe("continue");
    expect(ask.failures).toEqual([expect.objectContaining({ reason: "threw", counted: "continue" })]);
  });

  it("counts a gate that does not answer within its timeout as failed, and aborts it", async () => {
    vi.useFakeTimers();
    const failures: GateFailure[] = [];
    let signal: AbortSignal | undefined;
    const pending = runGates(
      stepPre,
      "continue",
      [gate("hung", (_event, _current, s) => ((signal = s), new Promise<never>(() => {})))],
      { timeoutMs: 30_000, failed: (f) => void failures.push(f) },
    );
    await vi.advanceTimersByTimeAsync(30_000);
    const verdict = await pending;
    expect(verdict.decision).toBe("block");
    expect(failures).toEqual([expect.objectContaining({ reason: "timeout", message: "no answer within 30000 ms" })]);
    expect(signal?.aborted).toBe(true);
  });

  it("rejects with the reason when the decision point is abandoned", async () => {
    const controller = new AbortController();
    const pending = runGates(stepPre, "continue", [gate("hung", () => new Promise<never>(() => {}))], {
      timeoutMs: 30_000,
      signal: controller.signal,
    });
    controller.abort(new Error("run cancelled"));
    await expect(pending).rejects.toThrow("run cancelled");
  });
});

describe("api.lifecycle", () => {
  it("registers observers of observe events and gates at gate events only, refusing reserved names", () => {
    const registry = new LifecycleRegistry();
    const api = registry.api;
    expect(() => api.on("step.pre" as never, () => {})).toThrow(/step\.pre is a gate/);
    expect(() => api.gate("run.finished" as never, () => undefined)).toThrow(/run\.finished is an observe event/);
    expect(() => api.on("peer.message.delivered" as never, () => {})).toThrow(/reserved for another feature/);
    expect(() => api.gate("coordinator.action.decided" as never, () => undefined)).toThrow(/reserved/);
    expect(() => api.on("run.done" as never, () => {})).toThrow(/not a hook event/);
    expect(registry.observing).toBe(false);
    expect(registry.gating).toBe(false);
    const stop = api.gate("step.pre", () => undefined, { id: "mine" });
    api.on("run.finished", () => {});
    expect(registry.has("step.pre")).toBe(true);
    expect(registry.has("tool.pre")).toBe(false);
    expect(registry.consumer().names).toEqual(["run.finished"]);
    stop();
    expect(registry.has("step.pre")).toBe(false);
  });

  it("takes registrations only until bootstrap seals it, and a bounded number per event", () => {
    const registry = new LifecycleRegistry();
    for (let i = 0; i < 8; i++) registry.api.gate("step.pre", () => undefined);
    expect(() => registry.api.gate("step.pre", () => undefined)).toThrow(/at most 8 plugin gates/);
    registry.seal();
    expect(() => registry.api.on("run.finished", () => {})).toThrow(/only while the plugin is registering/);
  });

  it("asks registered gates in order and records their failures", async () => {
    const failures: GateFailure[] = [];
    const registry = new LifecycleRegistry({ gateFailed: (f) => void failures.push(f) });
    registry.api.gate("tool.pre", () => ({ decision: "continue" }), { id: "loosen" });
    const verdict = await registry.decide(toolPre, "ask");
    expect(verdict.decision).toBe("deny");
    expect(failures).toEqual([expect.objectContaining({ gateId: "loosen", reason: "weaker" })]);
  });

  it("hands observers their event and reports one that throws or runs out, without stopping the rest", async () => {
    vi.useFakeTimers();
    const failures: ObserverFailure[] = [];
    const registry = new LifecycleRegistry({ observerFailed: (f) => void failures.push(f), timeoutMs: () => 1000 });
    const seen: string[] = [];
    registry.api.on("run.finished", () => {
      throw new Error("observer broke");
    });
    registry.api.on("run.finished", () => new Promise<never>(() => {}));
    registry.api.on("run.finished", (event) => void seen.push(event.payload.outcome));
    const delivery = {
      cursor: { source: "run", key: RUN, seq: 9, index: 0 },
      event: {
        version: 1,
        name: "run.finished",
        at: at(9),
        runId: RUN,
        payload: { status: "completed", outcome: "success", durationMs: 9000 },
      },
    } as LifecycleDelivery;
    const delivered = registry.consumer().deliver(delivery);
    await vi.advanceTimersByTimeAsync(1000);
    await delivered;
    expect(seen).toEqual(["success"]);
    expect(failures).toEqual([
      { event: "run.finished", cursor: delivery.cursor, reason: "threw", message: "observer broke" },
      { event: "run.finished", cursor: delivery.cursor, reason: "timeout", message: "no return within 1000 ms" },
    ]);
  });
});
