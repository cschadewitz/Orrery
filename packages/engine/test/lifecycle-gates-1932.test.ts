// Lifecycle gates (#1932, experimental flag `hooks`; docs/hooks.md): a gate may only make a decision
// stricter. A weaker, invalid, thrown or late answer is refused, recorded as a gate failure and
// counts as the event's failure decision. A failure is recorded by a fixed code and message, never
// by what the gate threw or wrote, and a gate's reason is kept only when it opted in. Also
// `api.lifecycle`'s registration rules.
import { afterEach, describe, expect, expectTypeOf, it, vi } from "vitest";
import {
  GATE_FAILURE_CODES,
  gateEvent,
  LifecycleRegistry,
  retainedGateReason,
  runGates,
  type Gate,
  type GateFailure,
  type LifecycleDelivery,
  type ObserverFailure,
  type Stricter,
} from "@orrery/engine";
import { HOOK_LIMITS, type HookGateEvent } from "@orrery/core";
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

const gate = <E extends HookGateEvent>(id: string, answer: Gate<E>["gate"], retainReason = false): Gate<E> => ({
  id,
  gate: answer,
  retainReason,
});

// A harmless synthetic canary standing in for a secret a gate might throw or write. Its tail has
// i/l/o/u, which no ULID or hex id holds, so finding any six characters of it is a disclosure.
const CANARY = "SYNTHETIC-CANARY-GATE-q4uL8iO2lX7uK3oW";
const leaks = (value: unknown): boolean => {
  const text = JSON.stringify(value).toLowerCase();
  const tail = CANARY.slice(CANARY.lastIndexOf("-") + 1).toLowerCase();
  return Array.from({ length: tail.length - 5 }, (_, i) => tail.slice(i, i + 6)).some((w) => text.includes(w));
};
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
        code: "HOOK_GATE_WEAKER",
        message: "answered continue, weaker than ask",
        counted: "deny",
      },
    ]);
    expect(verdict.decidedBy).toEqual({ gateId: "loosen", failed: true, failure: "HOOK_GATE_WEAKER" });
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
        gate("deny", () => ({ decision: "deny", reason: "production database" }), true),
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
      expect(failures).toEqual([
        expect.objectContaining({
          gateId: "bad",
          reason: "invalid",
          code: "HOOK_GATE_INVALID",
          message: "not a step.pre decision",
          counted: "block",
        }),
      ]);
    }
  });

  it("counts a gate that throws as its event's failure decision", async () => {
    const failures: GateFailure[] = [];
    const boom = gate<"step.pre">("boom", () => {
      throw new Error("no database");
    });
    expect((await runGates(stepPre, "continue", [boom], options(failures))).decision).toBe("block");
    expect(failures).toEqual([
      expect.objectContaining({
        reason: "threw",
        code: "HOOK_GATE_THREW",
        message: "the gate threw",
        counted: "block",
      }),
    ]);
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
    expect(failures).toEqual([
      expect.objectContaining({ reason: "timeout", code: "HOOK_GATE_TIMEOUT", message: "no answer within 30000 ms" }),
    ]);
    expect(signal?.aborted).toBe(true);
  });

  it("never records what a gate threw or wrote in a failure: a fixed code and message only", async () => {
    const thrown: unknown[] = [new Error(`token ${CANARY}`), CANARY, { message: CANARY }];
    for (const value of thrown) {
      const failures: GateFailure[] = [];
      const verdict = await runGates(
        stepPre,
        "continue",
        [
          gate<"step.pre">("boom", () => {
            throw value;
          }),
        ],
        options(failures),
      );
      expect(verdict.decidedBy).toEqual({ gateId: "boom", failed: true, failure: GATE_FAILURE_CODES.threw });
      expect(failures).toEqual([expect.objectContaining({ code: "HOOK_GATE_THREW", message: "the gate threw" })]);
      expect(leaks({ verdict, failures })).toBe(false);
    }
    // An invalid answer: the schema's issues would quote the gate's own key, so they are not kept.
    const failures: GateFailure[] = [];
    const invalid = await runGates(
      stepPre,
      "continue",
      [gate("bad", () => ({ decision: "block", [CANARY]: true }) as never, true)],
      options(failures),
    );
    expect(invalid.decidedBy).toEqual({ gateId: "bad", failed: true, failure: "HOOK_GATE_INVALID" });
    expect(leaks({ invalid, failures })).toBe(false);
  });

  it("keeps a gate's reason only when it opted in, cut to the contract's bound", async () => {
    const blocking = (retain: boolean) =>
      gate<"step.pre">("freeze", () => ({ decision: "block", reason: `frozen: ${CANARY}` }), retain);
    const dropped = await runGates(stepPre, "continue", [blocking(false)], options());
    expect(dropped.decidedBy).toEqual({ gateId: "freeze", failed: false });
    expect(leaks(dropped.decidedBy)).toBe(false);
    const kept = await runGates(stepPre, "continue", [blocking(true)], options());
    expect(kept.decidedBy).toEqual({ gateId: "freeze", failed: false, reason: `frozen: ${CANARY}` });
    // The schema refuses a reason over the bound, so an over-long one fails the gate: no reason is kept.
    const long = await runGates(
      stepPre,
      "continue",
      [gate("long", () => ({ decision: "block", reason: "r".repeat(HOOK_LIMITS.reasonChars + 1) }), true)],
      options(),
    );
    expect(long.decidedBy).toEqual({ gateId: "long", failed: true, failure: "HOOK_GATE_INVALID" });
  });

  it("records a retained reason redacted first, then bounded, so a cut never leaves part of a secret", () => {
    const redact = (text: string) => text.replaceAll(CANARY, "[REDACTED]");
    expect(retainedGateReason(`frozen: ${CANARY}`, redact)).toBe("frozen: [REDACTED]");
    // The canary straddles the bound: cutting first would keep its head, unredacted.
    const straddling = `${"r".repeat(HOOK_LIMITS.reasonChars - 10)}${CANARY}`;
    const recorded = retainedGateReason(straddling, redact);
    expect(recorded).toHaveLength(HOOK_LIMITS.reasonChars);
    expect(recorded).toBe(`${"r".repeat(HOOK_LIMITS.reasonChars - 10)}[REDACTED]`);
    expect(leaks(recorded)).toBe(false);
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
    for (const name of ["tool.pre", "permission.request"])
      expect(() => api.gate(name as never, () => undefined)).toThrow(
        `a plugin's gate is not asked at ${name}: configure a hook there`,
      );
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
    expect(() => registry.api.gate("prompt.pre", () => undefined, { id: "g".repeat(HOOK_LIMITS.idChars + 1) })).toThrow(
      /at most 64 characters/,
    );
    registry.seal();
    expect(() => registry.api.on("run.finished", () => {})).toThrow(/only while the plugin is registering/);
  });

  it("asks registered gates in order and records their failures", async () => {
    const failures: GateFailure[] = [];
    const registry = new LifecycleRegistry({ gateFailed: (f) => void failures.push(f) });
    registry.api.gate("step.completing", () => ({ decision: "continue" }), { id: "loosen" });
    const completing = gateEvent("step.completing", at(0), ids, { artifacts: [], followUpsLeft: 1 });
    const verdict = await registry.decide(completing, "retry");
    expect(verdict.decision).toBe("fail");
    expect(failures).toEqual([expect.objectContaining({ gateId: "loosen", reason: "weaker" })]);
  });

  it("keeps a plugin gate's reason only when it registered with retainReason", async () => {
    const registry = new LifecycleRegistry();
    registry.api.gate("step.pre", () => ({ decision: "block", reason: "quiet" }), { id: "quiet" });
    expect((await registry.decide(stepPre, "continue")).decidedBy).toEqual({ gateId: "quiet", failed: false });
    const keeping = new LifecycleRegistry();
    keeping.api.gate("step.pre", () => ({ decision: "block", reason: "kept" }), { id: "kept", retainReason: true });
    expect((await keeping.decide(stepPre, "continue")).decidedBy).toEqual({
      gateId: "kept",
      failed: false,
      reason: "kept",
    });
  });

  it("hands observers their event and reports one that throws or runs out, without stopping the rest", async () => {
    vi.useFakeTimers();
    const failures: ObserverFailure[] = [];
    const registry = new LifecycleRegistry({ observerFailed: (f) => void failures.push(f), timeoutMs: () => 1000 });
    const seen: string[] = [];
    registry.api.on("run.finished", () => {
      throw new Error(`observer broke: ${CANARY}`);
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
      { event: "run.finished", cursor: delivery.cursor, reason: "threw", message: "the observer threw" },
      { event: "run.finished", cursor: delivery.cursor, reason: "timeout", message: "no return within 1000 ms" },
    ]);
    expect(leaks(failures)).toBe(false);
  });
});
