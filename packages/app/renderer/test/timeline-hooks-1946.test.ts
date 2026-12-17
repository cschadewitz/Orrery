/**
 * Hooks on the run timeline (#1946, experimental flag `hooks`): `hook.ran` rows, a permission a hook
 * made stricter, an ask a hook caused, prompt context a gate added, and a step or run a hook gate
 * blocked or refused. Ids and fixed codes only: a hook's message, a reason a gate kept, its output
 * never reach a row, even when a log carries them.
 */
import { describe, expect, it } from "vitest";
import { RunsEventsResultSchema, type RunsEventsResult } from "@orrery/protocol";
import { saidOrHook, toEntry } from "../src/runs/timeline/timeline-entries.js";

type OrreryEvent = RunsEventsResult["events"][number];
const CANARY = "CANARY-91ab";
const names = new Map([["s-build", "build"]]);
let seq = 0;
/** Parsed by the protocol's own event schema, so a payload the wire would refuse fails here. */
const event = (type: string, payload: Record<string, unknown>): OrreryEvent =>
  RunsEventsResultSchema.parse({
    events: [{ id: `evt-${seq}`, seq: seq++, runId: "run-1", at: "2026-12-10T09:00:00.000Z", type, payload }],
    hasMore: false,
    lastSeq: 0,
    asOf: "2026-12-10T09:00:00.000Z",
  }).events[0]!;
const summary = (e: OrreryEvent): string => toEntry(e, names).summary;

const ran = {
  hookRef: "workflow/ci/guard",
  hookId: "guard",
  event: "tool.pre",
  deliveryId: "hd_01JZ0000000000000000000000",
  stepRunId: "s-build",
  handler: "command",
  attempts: 1,
};

describe("hook rows on the timeline", () => {
  it("draws hook.ran with its id, reference, outcome, event, decision and fixed code", () => {
    const row = toEntry(
      event("hook.ran", { ...ran, outcome: "blocked", decision: "deny", reasonCode: "HOOK_GATE_DENY", exitCode: 2 }),
      names,
    );
    expect(row.kind).toBe("hook.ran");
    expect(row.stepRunId).toBe("s-build");
    expect(row.summary).toBe("build, hook guard (workflow/ci/guard) blocked on tool.pre, decided deny, HOOK_GATE_DENY");
  });

  it("says a redelivery and its attempt", () => {
    expect(summary(event("hook.ran", { ...ran, outcome: "failed", attempts: 3, redelivery: true }))).toBe(
      "build, hook guard (workflow/ci/guard) failed on tool.pre, attempt 3, redelivered",
    );
  });

  it("names the hooks that made a permission decision stricter", () => {
    const e = event("agent.permission", {
      stepRunId: "s-build",
      sessionId: "sess",
      title: "Run rm -rf build",
      decision: "deny",
      rule: { basis: "rule", hooks: [{ hookRef: "daemon/guard", hookId: "guard", decision: "deny" }] },
    });
    expect(summary(e)).toBe("build asked to Run rm -rf build, deny, made stricter by hook guard (daemon/guard): deny");
  });

  it("names the hooks whose ask made a permission ask, and ignores a note it cannot read", () => {
    const base = {
      stepRunId: "s-build",
      requestId: "hi-1",
      kind: "permission",
      question: "Allow Write to src/a.ts?",
    };
    const asked = event("human.requested", {
      ...base,
      context: { hook: { hooks: [{ hookRef: "workflow/ci/guard", hookId: "guard", decision: "ask" }] } },
    });
    expect(summary(asked)).toBe(
      "build asked, Allow Write to src/a.ts?, asked because hook guard (workflow/ci/guard) said ask",
    );
    const odd = event("human.requested", { ...base, context: { hook: { hooks: [], note: CANARY } } });
    expect(summary(odd)).toBe("build asked, Allow Write to src/a.ts?");
  });

  it("names prompt context a gate added, by gate and size, never its text", () => {
    const e = event("agent.turn.started", {
      stepRunId: "s-build",
      sessionId: "sess",
      promptHash: "h",
      followUp: 0,
      promptPreview: "Build it",
      hookContext: [{ gate: "lint-context", bytes: 120 }],
    });
    expect(summary(e)).toMatch(
      /^build prompted the agent, Build it, with hook context from lint-context \(120.bytes\)$/,
    );
  });

  it("names a blocked step by code and gate, never its message or the reason a gate kept", () => {
    const e = event("step.failed", {
      stepRunId: "s-build",
      error: {
        code: "HOOK_BLOCKED",
        message: `step.pre gate guard blocked the step: ${CANARY}`,
        details: { gate: "guard", failed: false, reason: CANARY },
      },
      willRetry: false,
    });
    expect(summary(e)).toBe("build failed, HOOK_BLOCKED by guard");
    expect(summary(e)).not.toContain(CANARY);
  });

  it("says a gate's failure code when the failure counted as a block", () => {
    expect(
      saidOrHook({
        code: "HOOK_BLOCKED",
        message: CANARY,
        details: { gate: "guard", failed: true, failure: "timeout" },
      }),
    ).toBe("HOOK_BLOCKED by guard gate failed timeout");
  });

  it("shows a refusal's reason only when it is one of the fixed codes", () => {
    expect(saidOrHook({ code: "HOOK_REFUSED", message: CANARY, details: { reason: "not-declared" } })).toBe(
      "HOOK_REFUSED not-declared",
    );
    // A run.admit refusal's `reason` is what a gate kept: never shown.
    expect(saidOrHook({ code: "HOOK_REFUSED", message: CANARY, details: { gate: "admit", reason: "nope" } })).toBe(
      "HOOK_REFUSED by admit",
    );
    // A gate id that is not code-shaped is not drawn either.
    expect(saidOrHook({ code: "HOOK_BLOCKED", message: CANARY, details: { gate: `two words ${CANARY}` } })).toBe(
      "HOOK_BLOCKED",
    );
  });

  it("leaves any other error as it was", () => {
    expect(saidOrHook({ code: "AGENT_TRANSPORT", message: "agent went away" })).toBe(
      "AGENT_TRANSPORT: agent went away",
    );
  });
});
