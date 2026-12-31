/**
 * #1939: the owner's `tool.pre` and `permission.request` hooks as one session's gate. Every hook is
 * a synthetic definition run by a stub runner and a stub trust store, so each fail-closed path is
 * driven exactly: an untrusted hook, a runner that throws, a timeout, an unverified end, a hook that
 * cannot start, an `http` hook with no handler, and a `hook.ran` that cannot be recorded. `tool.pre`
 * counts each as `deny`; `permission.request` leaves the ask as it was. `hook.ran` is recorded
 * before the answer is returned, and holds nothing the hook wrote.
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots, type HookCommandRequest, type HookCommandResult, type ToolPreQuery } from "@orrery/agents";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  type DeclaredHook,
  type HookOrigin,
  type HookRanPayload,
} from "@orrery/core";
import type { HookTrustCheck } from "@orrery/store";
import { HookToolGate, type HookToolGateOptions } from "../src/index.js";

const RUN = "run_01";
const STEP = "step_01";
const CANARY = "canary-1939-not-for-hooks";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" };

let base: string;
let configDir: string;
let pinned: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-tool-gate-")));
  configDir = join(base, "config");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
  await writeFile(join(configDir, "hooks", "gate.sh"), "#!/bin/sh\ncat > /dev/null\n");
  pinned = join(base, "pinned-gate");
  await writeFile(pinned, "#!/bin/sh\ncat > /dev/null\n");
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

function hook(id: string, definition: Record<string, unknown>, origin: HookOrigin = { scope: "daemon" }): DeclaredHook {
  const parsed = HookDefinitionSchema.parse({ id, command: { program: "${ORRERY_HOOKS_DIR}/gate.sh" }, ...definition });
  return { origin, sourceId: "daemon", ref: hookRef(origin, id), definition: parsed };
}

type Result = HookCommandResult;
const verified = (extra: Partial<Result> = {}): Result => ({
  outcome: "ok",
  decision: "continue",
  exitCode: 0,
  signal: null,
  completion: "verified",
  stderr: "",
  scratchRemoved: true,
  durationMs: 4,
  ...extra,
});
const deny = verified({ outcome: "blocked", decision: "deny", reason: `no ${CANARY}` });
const ask = verified({ outcome: "blocked", decision: "ask" });

const trusted = async (h: DeclaredHook): Promise<HookTrustCheck> => ({
  trusted: true,
  ref: h.ref,
  trustHash: sha("t"),
  program: pinned,
  programDigest: sha("p"),
});

const redaction = {
  redactSecrets: <T>(value: T): T => (typeof value === "string" ? value.replaceAll(CANARY, "[REDACTED]") : value) as T,
};

function gate(
  hooks: DeclaredHook[],
  run: (request: HookCommandRequest, n: number) => Result | Promise<Result>,
  options: Partial<HookToolGateOptions> = {},
) {
  const calls: HookCommandRequest[] = [];
  const log: string[] = [];
  const ran: HookRanPayload[] = [];
  const g = new HookToolGate({
    hooks,
    variables: hookCommandVariables(configDir, "posix"),
    context: () => ({
      run: { id: RUN, rootRunId: RUN, workflowId: "ai-sdlc", workflowVersion: "3" },
      step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "local" },
      secrets: redaction,
    }),
    trust: { check: trusted },
    writableRoots: async () => [{ source: "workspace.root", path: join(base, "workspace") }],
    daemon: DAEMON,
    workspaceRoot: join(base, "workspace"),
    slots: hookProcessSlots(4),
    runner: async (request: HookCommandRequest) => {
      calls.push(request);
      log.push(`run:${request.hookId}`);
      return run(request, calls.length);
    },
    ran: async (runId, payload) => {
      expect(runId).toBe(RUN);
      log.push(`ran:${payload.hookId}:${payload.outcome}`);
      ran.push(payload);
    },
    ...options,
  });
  return { g, calls, log, ran };
}

const call = (extra: Partial<ToolPreQuery> = {}): ToolPreQuery => ({
  toolCallId: "tc_1",
  tool: "Bash",
  kind: "execute",
  title: `psql prod ${CANARY}`,
  paths: [],
  basis: "default",
  decision: "allow",
  ...extra,
});
const signal = () => new AbortController().signal;

describe("with the flag off (#1939)", () => {
  it("refuses to construct the gate", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    expect(() => gate([hook("g", { event: "tool.pre" })], () => verified())).toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED" }),
    );
  });
});

describe("tool.pre (#1939)", () => {
  it("counts a Windows answer, and records its end as job-scoped, never verified (#2073)", async () => {
    const windows = { completion: "observed", containment: "job-object" } as const;
    const counted = gate([hook("no-prod", { event: "tool.pre" })], () => ({ ...ask, ...windows, assurance: "job" }));
    expect(await counted.g.toolPre(call(), signal())).toMatchObject({ decision: "ask" });
    expect(counted.ran[0]).toMatchObject({ decision: "ask", completion: "observed", assurance: "job" });
    // The same end without the job's assurance is not read: the gate fails closed.
    const refused = gate([hook("no-prod", { event: "tool.pre" })], () => ({ ...ask, ...windows }));
    expect(await refused.g.toolPre(call(), signal())).toMatchObject({ decision: "deny" });
    expect(refused.ran[0]).toMatchObject({ outcome: "failed", reasonCode: "completion-unverified" });
    expect(refused.ran[0]).not.toHaveProperty("assurance");
  });

  it("a hook's deny is the answer, named by reference and id, recorded before it is returned", async () => {
    const { g, log, ran, calls } = gate([hook("no-prod", { event: "tool.pre" })], () => deny);
    const answer = await g.toolPre(call(), signal());
    expect(answer).toEqual({
      decision: "deny",
      hooks: [{ hookRef: "daemon/no-prod", hookId: "no-prod", decision: "deny" }],
    });
    expect(log).toEqual(["run:no-prod", "ran:no-prod:blocked"]);
    expect(ran[0]).toMatchObject({ event: "tool.pre", decision: "deny", completion: "verified", stepRunId: STEP });
    // Nothing a hook wrote, nor the canary the run's redaction knows, is recorded or sent.
    expect(JSON.stringify(ran)).not.toContain(CANARY);
    expect(JSON.stringify(ran)).not.toContain("no ");
    expect(new TextDecoder().decode(calls[0]!.envelope)).not.toContain(CANARY);
  });

  it("a hook's ask turns an allow into an ask, and the ask's note names the hook once", async () => {
    const { g } = gate([hook("review", { event: "tool.pre" })], () => ask);
    expect((await g.toolPre(call(), signal())).decision).toBe("ask");
    expect(g.askNote("tc_1")).toEqual({ hooks: [{ hookRef: "daemon/review", hookId: "review", decision: "ask" }] });
    expect(g.askNote("tc_1")).toBeUndefined();
  });

  it("stops at the first deny: no later hook runs", async () => {
    const { g, calls } = gate([hook("a", { event: "tool.pre" }), hook("b", { event: "tool.pre" })], () => deny);
    expect((await g.toolPre(call(), signal())).decision).toBe("deny");
    expect(calls.map((c) => c.hookId)).toEqual(["a"]);
  });

  it("runs only the hooks whose matcher takes the call", async () => {
    const { g, calls } = gate([hook("psql", { event: "tool.pre", match: { tool: "Read" } })], () => deny);
    expect(await g.toolPre(call(), signal())).toEqual({ decision: "continue" });
    expect(calls).toHaveLength(0);
  });

  const failures: [
    string,
    Partial<HookToolGateOptions>,
    (r: HookCommandRequest) => Result | Promise<Result>,
    string,
  ][] = [
    [
      "an untrusted hook",
      { trust: { check: async (h) => ({ trusted: false, ref: h.ref, reason: "untrusted" }) } },
      () => verified(),
      "untrusted",
    ],
    [
      "a trust check that fails",
      { trust: { check: async () => Promise.reject(new Error(CANARY)) } },
      () => verified(),
      "trust-check-failed",
    ],
    ["a runner that throws", {}, () => Promise.reject(new Error(CANARY)), "handler-error"],
    [
      "a hook that timed out",
      {},
      () => verified({ outcome: "timeout", decision: "deny", failure: "timeout" }),
      "timeout",
    ],
    [
      "invalid output",
      {},
      () => verified({ outcome: "failed", decision: "deny", failure: "stdout-invalid" }),
      "stdout-invalid",
    ],
    ["an end only observed (cgroup)", {}, () => verified({ completion: "observed" }), "completion-unverified"],
    ["an end not seen", {}, () => verified({ completion: "unknown" }), "completion-unverified"],
    [
      "a refusal to run (no containment)",
      {},
      () => verified({ outcome: "failed", completion: "not-started", failure: "refused", exitCode: null }),
      "refused",
    ],
  ];
  for (const [what, options, run, code] of failures)
    it(`${what} denies, and is recorded by a fixed code`, async () => {
      const { g, ran } = gate([hook("guard", { event: "tool.pre" })], run, options);
      const answer = await g.toolPre(call({ decision: "ask" }), signal());
      expect(answer.decision).toBe("deny");
      expect(answer.hooks).toEqual([{ hookRef: "daemon/guard", hookId: "guard", decision: "deny" }]);
      expect(ran).toHaveLength(1);
      expect(ran[0]).toMatchObject({ decision: "deny", reasonCode: code });
      expect(JSON.stringify(ran)).not.toContain(CANARY);
    });

  it("an unverified hook's own allow-shaped continue still denies: a bare observed end does not count", async () => {
    const { g } = gate([hook("guard", { event: "tool.pre" })], () =>
      verified({ completion: "observed", decision: "continue" }),
    );
    expect((await g.toolPre(call(), signal())).decision).toBe("deny");
  });

  it("an http hook has no handler yet: it denies rather than letting the call through", async () => {
    const http = hook("remote", { command: undefined, event: "tool.pre", http: { url: "https://hooks.example/gate" } });
    const { g, calls } = gate([http], () => verified());
    expect((await g.toolPre(call(), signal())).decision).toBe("deny");
    expect(calls).toHaveLength(0);
  });

  it("a hook.ran that cannot be recorded counts as the hook's failure", async () => {
    const { g } = gate([hook("guard", { event: "tool.pre" })], () => verified(), {
      ran: async () => Promise.reject(new Error("disk full")),
    });
    expect((await g.toolPre(call(), signal())).decision).toBe("deny");
  });

  it("a hook that hangs past its timeout denies within the timeout plus the grace", async () => {
    vi.useFakeTimers();
    try {
      const { g } = gate([hook("slow", { event: "tool.pre", timeout: 1 })], () => new Promise<Result>(() => undefined));
      const answered = g.toolPre(call(), signal());
      await vi.advanceTimersByTimeAsync(1_000 + 3_000);
      await expect(answered).resolves.toMatchObject({ decision: "deny" });
    } finally {
      vi.useRealTimers();
    }
  });

  it("names a hook with coverage: required, and is inactive with no gate hook declared", () => {
    expect(
      gate([hook("must", { event: "tool.pre", coverage: "required" })], () => verified()).g.requiredCoverage,
    ).toEqual([{ hookRef: "daemon/must", hookId: "must" }]);
    expect(gate([hook("obs", { event: "run.started" })], () => verified()).g.active).toBe(false);
  });
});

describe("permission.request (#1939)", () => {
  const asked = { ...call(), options: [{ id: "allow", label: "Allow once" }] };

  it("a deny refuses the ask, naming the hook", async () => {
    const { g } = gate([hook("no-ask", { event: "permission.request" })], () =>
      verified({ outcome: "blocked", decision: "deny" }),
    );
    expect(await g.permissionRequest(asked, signal())).toEqual({
      decision: "deny",
      hooks: [{ hookRef: "daemon/no-ask", hookId: "no-ask", decision: "deny" }],
    });
  });

  it("every failure leaves the ask unchanged; nothing answers it", async () => {
    for (const run of [
      () => Promise.reject(new Error("boom")),
      () => verified({ completion: "observed", outcome: "blocked", decision: "deny" }),
      () => verified({ outcome: "timeout", decision: "continue", failure: "timeout" }),
    ]) {
      const { g, ran } = gate([hook("note", { event: "permission.request" })], run);
      expect(await g.permissionRequest(asked, signal())).toEqual({ decision: "continue" });
      expect(ran[0]?.decision).toBe("continue");
      // A failed hook's note never reaches the card.
      expect(g.askNote("tc_1")).toBeUndefined();
    }
  });

  it("a continue's note goes to the ask's card once, redacted and bounded; it is not recorded (#2251)", async () => {
    const long = "x".repeat(600);
    const { g, ran } = gate(
      [hook("explain", { event: "permission.request" }), hook("long", { event: "permission.request" })],
      (request) =>
        verified(request.hookId === "explain" ? { note: `  Prod access needs a ticket ${CANARY}  ` } : { note: long }),
    );
    expect(await g.permissionRequest(asked, signal())).toEqual({ decision: "continue" });
    expect(g.askNote("tc_1")).toEqual({
      notes: [
        { hookRef: "daemon/explain", hookId: "explain", note: "Prod access needs a ticket [REDACTED]" },
        { hookRef: "daemon/long", hookId: "long", note: "x".repeat(500) },
      ],
    });
    expect(g.askNote("tc_1")).toBeUndefined();
    expect(JSON.stringify(ran)).not.toContain("Prod access");
  });

  it("bounds a note as the protocol counts it, after redaction lengthens it, never splitting a character (#2251)", async () => {
    // 491 UTF-16 units as the hook wrote it; this run's redaction makes each "#" ten units long.
    const written = `${"#".repeat(10)} ${"\u{1F600}".repeat(240)}`;
    expect(written.length).toBe(491);
    const expanding = {
      redactSecrets: <T>(value: T): T => (typeof value === "string" ? value.replaceAll("#", "[REDACTED]") : value) as T,
    };
    const { g } = gate([hook("wide", { event: "permission.request" })], () => verified({ note: written }), {
      context: () => ({
        run: { id: RUN, rootRunId: RUN, workflowId: "ai-sdlc", workflowVersion: "3" },
        step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "local" },
        secrets: expanding,
      }),
    });
    await g.permissionRequest(asked, signal());
    const note = g.askNote("tc_1")?.notes?.[0]?.note ?? "";
    // 101 units of redacted text, then 199 whole pairs: one more would be 501.
    expect(note).toBe(`${"[REDACTED]".repeat(10)} ${"\u{1F600}".repeat(199)}`);
    expect(note.length).toBe(499);
  });

  it("a deny carries no note, and a blank note is none", async () => {
    const denied = gate([hook("no", { event: "permission.request" })], () =>
      verified({ outcome: "blocked", decision: "deny", note: "never shown" }),
    );
    await denied.g.permissionRequest(asked, signal());
    expect(denied.g.askNote("tc_1")).toBeUndefined();
    const blank = gate([hook("blank", { event: "permission.request" })], () => verified({ note: "   " }));
    await blank.g.permissionRequest(asked, signal());
    expect(blank.g.askNote("tc_1")).toBeUndefined();
  });

  it("keeps a tool.pre ask's hooks beside a permission.request note for the same call", async () => {
    const { g } = gate(
      [hook("review", { event: "tool.pre" }), hook("explain", { event: "permission.request" })],
      (request) => (request.hookId === "review" ? ask : verified({ note: "Ask the on-call" })),
    );
    expect((await g.toolPre(call(), signal())).decision).toBe("ask");
    await g.permissionRequest(asked, signal());
    expect(g.askNote("tc_1")).toEqual({
      hooks: [{ hookRef: "daemon/review", hookId: "review", decision: "ask" }],
      notes: [{ hookRef: "daemon/explain", hookId: "explain", note: "Ask the on-call" }],
    });
  });
});
