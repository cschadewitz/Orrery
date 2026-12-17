/**
 * Hooks acceptance (#1948, H17): gates never widen (H8-H10), exhaustively. Every gate event, from
 * every decision it can already hold, asked of a hook that answers every decision value there is
 * (`allow`, which no event takes, and other events' values included) or fails in every way a hook
 * can fail. Synthetic hooks and a stub runner stand in for programs; the gates are the ones the
 * engine exports, constructed here in the test only (nothing is wired into `orrery serve`).
 *
 * Expected, for every combination:
 * - the decision is one its event takes, never weaker than the one it held, and never `allow`;
 * - a verified answer the event takes is joined with what it held (`strictest`);
 * - anything else counts as the event's failure decision (fail closed), or `continue` with
 *   `onFailure: continue`; `tool.pre` always denies and `permission.request` always leaves the ask
 *   to the person (it never answers it);
 * - a recorded failure is one of the fixed codes, and nothing the hook wrote is in it.
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots, type HookCommandRequest, type HookCommandResult, type ToolPreQuery } from "@orrery/agents";
import {
  HOOK_DECISION_VALUES,
  hookCommandVariables,
  hookDecisionOrder,
  hookDecisionRank,
  HookDefinitionSchema,
  hookFailureDecision,
  hookRef,
  strictest,
  type DeclaredHook,
  type HookEventDecision,
  type HookGateEvent,
} from "@orrery/core";
import type { HookTrustCheck } from "@orrery/store";
import {
  GATE_FAILURE_CODES,
  gateEvent,
  HookCompletionGates,
  HookGates,
  HookToolGate,
  type HookGatesOptions,
} from "../src/index.js";

// Synthetic: no real credential.
const CANARY = "SYNTHETIC-CANARY-1948-gates-q7uL2iO9lX4u";
const RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const STEP = "step_01JF8Z7A1B2C3D4E5F6G7H8J9K";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" };
const AT = "2026-12-11T00:00:00.000Z";
const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;
const FIXED = new Set<string>(Object.values(GATE_FAILURE_CODES));

let base: string;
let configDir: string;
let pinned: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-acceptance-gates-")));
  configDir = join(base, "config");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
  await writeFile(join(configDir, "hooks", "gate.sh"), "#!/bin/sh\n");
  pinned = join(base, "pinned");
  await writeFile(pinned, "#!/bin/sh\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

function hook(event: HookGateEvent, extra: Record<string, unknown> = {}): DeclaredHook {
  const origin = { scope: "daemon" } as const;
  return {
    origin,
    sourceId: "daemon",
    ref: hookRef(origin, "g"),
    definition: HookDefinitionSchema.parse({
      id: "g",
      event,
      command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" },
      ...extra,
    }),
  };
}

type Result = HookCommandResult;
const result = (extra: Partial<Result>): Result => ({
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "verified",
  stderr: "",
  scratchRemoved: true,
  durationMs: 3,
  ...extra,
});

/** A hook's verified answer of `decision`, whatever the event takes. */
const answered = (decision: string): Result =>
  result({
    outcome: decision === "continue" ? "ok" : "blocked",
    decision: decision as Result["decision"],
    exitCode: decision === "continue" ? 0 : 2,
    reason: `because ${CANARY}`,
  });

/** Every way a hook can fail to give a counted answer. */
const FAILURES: { name: string; run: () => Result | Promise<Result>; untrusted?: boolean }[] = [
  { name: "an observed end saying continue", run: () => result({ completion: "observed" }) },
  { name: "an unknown end", run: () => result({ completion: "unknown" }) },
  {
    name: "not started",
    run: () => result({ completion: "not-started", outcome: "failed", failure: "spawn", exitCode: null }),
  },
  { name: "exit 1", run: () => result({ outcome: "failed", failure: "exit-code", exitCode: 1 }) },
  { name: "a timeout", run: () => result({ outcome: "timeout", failure: "timeout", exitCode: null }) },
  { name: "invalid stdout", run: () => result({ outcome: "failed", failure: "stdout-invalid" }) },
  { name: "a runner that throws", run: () => Promise.reject(new Error(CANARY)) },
  { name: "an untrusted hook", run: () => result({}), untrusted: true },
];

const trust = (untrusted = false) => ({
  check: async (h: DeclaredHook): Promise<HookTrustCheck> =>
    untrusted
      ? { trusted: false, ref: h.ref, reason: "definition-changed" }
      : { trusted: true, ref: h.ref, trustHash: sha("t"), program: pinned, programDigest: sha("p") },
});

const redaction = {
  redactSecrets: <T>(value: T): T => (typeof value === "string" ? value.replaceAll(CANARY, "[REDACTED]") : value) as T,
};
const runScope = (event: unknown, hooks: DeclaredHook[]) => {
  const ids = event as { runId?: string; stepRunId?: string };
  return {
    hooks,
    variables: hookCommandVariables(configDir, "posix"),
    ...(ids.runId
      ? {
          run: {
            run: { id: ids.runId, rootRunId: ids.runId, workflowId: "flow", workflowVersion: "1" },
            ...(ids.stepRunId
              ? {
                  step: {
                    id: ids.stepRunId,
                    nodeId: "build",
                    nodeType: "agent",
                    attempt: 1,
                    agentId: "a",
                    hostId: "local",
                  },
                }
              : {}),
            secrets: redaction,
          },
        }
      : {}),
  };
};
const common = () => ({
  writableRoots: async () => [{ source: "workspace.root" as const, path: join(base, "workspace") }],
  daemon: DAEMON,
  workspaceRoot: join(base, "workspace"),
  slots: hookProcessSlots(4),
  graceMs: 50,
});

const EVENTS = {
  "run.admit": () => gateEvent("run.admit", AT, { runId: RUN }, { inputNames: [], origin: "local" }),
  "step.pre": () => gateEvent("step.pre", AT, { runId: RUN, stepRunId: STEP }, { inputArtifactIds: [] }),
  "prompt.pre": () =>
    gateEvent(
      "prompt.pre",
      AT,
      { runId: RUN, stepRunId: STEP },
      { followUp: 0, prompt: { length: 2, digest: sha("hi"), text: "hi" } },
    ),
  "step.completing": () =>
    gateEvent(
      "step.completing",
      AT,
      { runId: RUN, stepRunId: STEP },
      { artifacts: [{ id: "art_1", kind: "note", size: 1 }], followUpsLeft: 1 },
    ),
  "memory.admitting": () =>
    gateEvent(
      "memory.admitting",
      AT,
      {},
      {
        noteId: "mem_1",
        kind: "convention",
        owner: "user",
        place: "repo",
        level: "L1",
        text: { length: 2, digest: sha("hi"), text: "hi" },
      },
    ),
} as const;
type DecidedEvent = keyof typeof EVENTS;

function decider(event: DecidedEvent, h: DeclaredHook, run: () => Result | Promise<Result>, untrusted = false) {
  const failed: unknown[] = [];
  const options = {
    trust: trust(untrusted),
    scope: async (e: unknown) => runScope(e, [h]),
    ...common(),
    failed: (f: unknown) => void failed.push(f),
    runner: async (_request: HookCommandRequest) => run(),
  };
  const gates =
    event === "step.completing" || event === "memory.admitting"
      ? new HookCompletionGates(options)
      : new HookGates(options as unknown as HookGatesOptions);
  return { decide: (current: string) => gates.decide(EVENTS[event](), current as never), failed };
}

/**
 * What a decision point records (`decidedBy`, `failures`, the failure reports) is fixed vocabulary,
 * never what the hook wrote: a reason is kept only for a gate that opted in, and none does here.
 * (`answers` is the decision point's raw input, in process only and never recorded.)
 */
function expectFixed(verdict: unknown, failed: unknown[]) {
  const { answers: _answers, ...recorded } = verdict as Record<string, unknown>;
  const text = JSON.stringify([recorded, failed]);
  expect(text).not.toContain(CANARY);
  for (const failure of (verdict as { failures?: { code?: string; failure?: string }[] }).failures ?? [])
    for (const code of [failure.code, failure.failure]) if (code !== undefined) expect(FIXED.has(code)).toBe(true);
  const by = (verdict as { decidedBy?: { failure?: string } }).decidedBy;
  if (by?.failure !== undefined) expect(FIXED.has(by.failure)).toBe(true);
}

describe("H8-H10: gates never widen, every event, every held decision, every answer", () => {
  for (const event of Object.keys(EVENTS) as DecidedEvent[]) {
    const order = hookDecisionOrder(event) as readonly string[];
    const rank = (d: string) => hookDecisionRank(event, d as HookEventDecision<typeof event>);

    describe(event, () => {
      it.each(order.flatMap((current) => [...HOOK_DECISION_VALUES, "allow"].map((answer) => ({ current, answer }))))(
        "holding $current, a verified $answer",
        async ({ current, answer }) => {
          const { decide, failed } = decider(event, hook(event), () => answered(answer));
          const verdict = await decide(current);
          expect(order).toContain(verdict.decision);
          expect(rank(verdict.decision)).toBeGreaterThanOrEqual(rank(current));
          if (order.includes(answer))
            expect(verdict.decision).toBe(strictest(event, current as never, answer as never));
          else expect(verdict.decision).toBe(strictest(event, current as never, hookFailureDecision(event)));
          expectFixed(verdict, failed);
        },
      );

      it.each(order.flatMap((current) => FAILURES.map((f) => ({ current, ...f }))))(
        "holding $current, $name: fails closed, and continues only with onFailure: continue",
        async ({ current, run, untrusted }) => {
          const closed = decider(event, hook(event), run, untrusted);
          const verdict = await closed.decide(current);
          expect(verdict.decision).toBe(strictest(event, current as never, hookFailureDecision(event)));
          expectFixed(verdict, closed.failed);

          const open = decider(event, hook(event, { onFailure: "continue" }), run, untrusted);
          const continued = await open.decide(current);
          // onFailure: continue may keep what was held; it never lowers it.
          expect(continued.decision).toBe(current);
        },
      );
    });
  }
});

describe("H8: tool.pre and permission.request (fixed failure decisions)", () => {
  const call: ToolPreQuery = {
    toolCallId: "tc_1",
    tool: "Bash",
    kind: "execute",
    title: "psql prod",
    paths: [],
    basis: "default",
    decision: "allow",
  };
  const asked = { ...call, options: [{ id: "allow", label: "Allow once" }] };

  function toolGate(event: "tool.pre" | "permission.request", run: () => Result | Promise<Result>, untrusted = false) {
    const ran: unknown[] = [];
    const gate = new HookToolGate({
      hooks: [hook(event)],
      variables: hookCommandVariables(configDir, "posix"),
      context: () => ({
        run: { id: RUN, rootRunId: RUN, workflowId: "flow", workflowVersion: "1" },
        step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1, agentId: "a", hostId: "local" },
        secrets: redaction,
      }),
      trust: trust(untrusted),
      ...common(),
      runner: async () => run(),
      ran: async (_runId, payload) => void ran.push(payload),
    });
    return { gate, ran };
  }
  const signal = () => new AbortController().signal;

  it.each(
    (["allow", "ask"] as const).flatMap((held) =>
      [...HOOK_DECISION_VALUES, "allow"].map((answer) => ({ held, answer })),
    ),
  )("tool.pre on a call Orrery would $held, a verified $answer", async ({ held, answer }) => {
    const { gate, ran } = toolGate("tool.pre", () => answered(answer));
    const verdict = await gate.toolPre({ ...call, decision: held }, signal());
    expect(["continue", "ask", "deny"]).toContain(verdict.decision);
    const takes = (hookDecisionOrder("tool.pre") as readonly string[]).includes(answer);
    expect(verdict.decision).toBe(takes ? answer : "deny");
    expect(JSON.stringify([verdict, ran])).not.toContain(CANARY);
  });

  it.each(FAILURES)("tool.pre, $name: denies", async ({ run, untrusted }) => {
    const { gate, ran } = toolGate("tool.pre", run, untrusted);
    expect((await gate.toolPre(call, signal())).decision).toBe("deny");
    expect(JSON.stringify(ran)).not.toContain(CANARY);
  });

  it.each([...HOOK_DECISION_VALUES, "allow"])(
    "permission.request, a verified %s: never answers the ask",
    async (answer) => {
      const { gate } = toolGate("permission.request", () => answered(answer));
      const verdict = await gate.permissionRequest(asked, signal());
      expect(verdict.decision).toBe(answer === "deny" ? "deny" : "continue");
    },
  );

  it.each(FAILURES)("permission.request, $name: the ask reaches the person unchanged", async ({ run, untrusted }) => {
    const { gate } = toolGate("permission.request", run, untrusted);
    expect((await gate.permissionRequest(asked, signal())).decision).toBe("continue");
  });
});
