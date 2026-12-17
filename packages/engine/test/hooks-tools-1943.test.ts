/**
 * #1943: `mcp` and `orrery` hooks through the dispatcher and the gates.
 *
 * - An `orrery` hook's call is made as the principal that trusted it, with `via: { hook, delivery }`,
 *   and acts on the triggering run only: another run, a disallowed tool and a run tool without a run
 *   are refused at call too, and nothing is called.
 * - An `mcp` call asks the trusting principal's grant afresh: an ungranted server is refused at call
 *   with nothing called, and a grant gone between that check and the call calls nothing.
 * - Trust is bound at the call: a revocation or re-trust after the intent calls nothing and records
 *   the attempt as not sent (`failed: untrusted`, final; the outbox outcome `failed`, never
 *   `uncertain`).
 * - Observe `mcp` deliveries go through the effect outbox; a restart between the call and its
 *   outcome calls once more under the same delivery id.
 * - At a gate a tool hook only tightens: success is `continue`, anything else its failure decision.
 * - No tool output, argument literal or error text reaches the journal, the outbox, `hook.ran` or a
 *   problem report (canary).
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readdir, readFile, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots } from "@orrery/agents";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  type DeclaredHook,
  type HookRanPayload,
  type OrreryEvent,
} from "@orrery/core";
import {
  EffectOutbox,
  HOOK_MCP_EFFECT_OUTBOX_DIR,
  HookMcpEffectRecordSchema,
  InMemoryEventStore,
  JsonlDurableInbox,
  openHookJournal,
  type HookTrustRecord,
} from "@orrery/store";
import {
  gateEvent,
  HookDispatcher,
  HookGates,
  HookMcpEffects,
  HookToolGate,
  HookToolNotSent,
  replayLifecycle,
  runHookOrrery,
  type HookDispatcherOptions,
  type HookDispatchProblem,
  type HookMcpCall,
  type HookMcpSettings,
  type HookOrreryCall,
  type HookOrreryAnswer,
  type HookOrrerySettings,
  type HookRan,
  type HookTrustReader,
  type LifecycleDelivery,
} from "../src/index.js";
import { created, RUN, runLog, scheduled, STEP } from "./lifecycle-fixtures.js";

// Synthetic: no real credential or output.
const CANARY = "SYNTHETIC-CANARY-HOOK1943-r8vK3pQ1mZ6tY2wE";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.135" };
const OTHER_RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0X";
const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

let base: string;
let storeDir: string;
const dirs: string[] = [];

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-tools-")));
  dirs.push(base);
  storeDir = join(base, "store");
  await mkdir(join(base, "config", "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

function hook(id: string, definition: Record<string, unknown>): DeclaredHook {
  const origin = { scope: "daemon" } as const;
  return {
    origin,
    sourceId: "daemon",
    ref: hookRef(origin, id),
    definition: HookDefinitionSchema.parse({ id, ...definition }),
  };
}

const GRANTED_AT = "2026-12-11T00:00:00.000Z";
const record = (ref: string, trustHash = sha("t"), trustedAt = GRANTED_AT): HookTrustRecord => ({
  ref,
  trustHash,
  trustedAt,
  by: "alice",
});

/** A trust store stub: grants by reference, read by `check` and synchronously by `currentSync`. */
function grants(...hooks: DeclaredHook[]) {
  const records = new Map<string, HookTrustRecord>();
  const grant = (h: DeclaredHook, trustHash = sha("t"), trustedAt = GRANTED_AT) =>
    void records.set(h.ref, record(h.ref, trustHash, trustedAt));
  for (const h of hooks) grant(h);
  const trust: HookTrustReader = {
    check: async (h) => {
      const r = records.get(h.ref);
      if (!r) return { trusted: false, ref: h.ref, reason: "untrusted" };
      if (r.trustHash !== sha("t")) return { trusted: false, ref: h.ref, reason: "definition-changed" };
      return { trusted: true, ref: h.ref, trustHash: r.trustHash };
    },
    currentSync: (ref) => records.get(ref),
  };
  return { trust, grant, revoke: (h: DeclaredHook) => void records.delete(h.ref) };
}

/** An MCP server stub: who may use it, what it answers, and every call it saw. */
function mcpServer(
  options: {
    granted?: (principalId: string, server: string) => boolean;
    answer?: (call: HookMcpCall) => Promise<{ isError: boolean; content: unknown }>;
    still?: () => boolean;
    beforeGrant?: () => void;
  } = {},
) {
  const calls: HookMcpCall[] = [];
  const grantsAsked: { principalId: string; server: string }[] = [];
  const settings: HookMcpSettings = {
    grant: async (use) => {
      options.beforeGrant?.();
      grantsAsked.push({ principalId: use.principalId, server: use.server });
      return (options.granted ?? ((p, s) => p === "alice" && s === "pager"))(use.principalId, use.server)
        ? { granted: true, still: options.still ?? (() => true) }
        : { granted: false };
    },
    call: async (call) => {
      calls.push(call);
      return (options.answer ?? (async () => ({ isError: false, content: [{ type: "text", text: CANARY }] })))(call);
    },
  };
  return { settings, calls, grantsAsked };
}

/** The daemon's executor stub: records each call, and calls `confirm` last, as the daemon does. */
function executor(answer: (call: HookOrreryCall) => HookOrreryAnswer = () => ({ ok: true, result: { text: CANARY } })) {
  const made: HookOrreryCall[] = [];
  const refused: HookOrreryCall[] = [];
  const settings: HookOrrerySettings = {
    execute: async (call) => {
      if (!call.confirm()) {
        refused.push(call);
        return { ok: false, code: "untrusted", sent: "no" };
      }
      made.push(call);
      return answer(call);
    },
  };
  return { settings, made, refused };
}

const redaction = { redactSecrets: <T>(value: T): T => value };

function log(): OrreryEvent[] {
  return runLog([
    created,
    { type: "run.started", payload: {} },
    scheduled("build"),
    { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: [] } },
  ]);
}

const mcpOutbox = () =>
  new EffectOutbox(new JsonlDurableInbox(join(storeDir, HOOK_MCP_EFFECT_OUTBOX_DIR), HookMcpEffectRecordSchema));

async function harness(
  hooks: DeclaredHook[],
  options: Partial<HookDispatcherOptions> & { events?: InMemoryEventStore; mcpSettings?: HookMcpSettings } = {},
) {
  const events = options.events ?? new InMemoryEventStore();
  if (!options.events) for (const { id: _id, seq: _seq, at: _at, ...r } of log()) await events.append(r);
  const problems: HookDispatchProblem[] = [];
  const ran: HookRan[] = [];
  const { mcpSettings, events: _events, ...rest } = options;
  const effects = new HookMcpEffects(mcpOutbox(), () => new Date().toISOString());
  const dispatcher = new HookDispatcher({
    journal: openHookJournal(storeDir),
    trust: grants(...hooks).trust,
    scope: async (event) => {
      const ids = event as { runId?: string };
      return {
        hooks,
        variables: hookCommandVariables(join(base, "config"), "posix"),
        ...(ids.runId
          ? {
              run: {
                run: { id: ids.runId, rootRunId: ids.runId, workflowId: "ai-sdlc", workflowVersion: "3" },
                secrets: redaction,
              },
            }
          : {}),
      };
    },
    writableRoots: async () => [],
    replay: (l) => replayLifecycle({ events }, l),
    daemon: DAEMON,
    workspaceRoot: join(base, "workspace"),
    bootId: "boot-1",
    slots: hookProcessSlots(4),
    problem: (p) => void problems.push(p),
    ran: (r) => void ran.push(r),
    ...(mcpSettings ? { mcp: { ...mcpSettings, effects } } : {}),
    backoffMs: () => 1,
    ...rest,
  });
  const deliveries = await replayLifecycle({ events }, { source: "run", key: RUN });
  return { dispatcher, problems, ran, deliveries, events };
}

const started = (deliveries: readonly LifecycleDelivery[]) => deliveries.find((d) => d.event.name === "run.started")!;

async function journalDeliveries() {
  const journal = openHookJournal(storeDir);
  return (await Promise.all((await journal.list()).map((id) => journal.deliveries(id)))).flat();
}

async function effects() {
  const box = mcpOutbox();
  return (await Promise.all((await box.outboxes()).map((id) => box.list(id)))).flat();
}

async function storeText(dir = storeDir): Promise<string> {
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  const parts = await Promise.all(
    entries.map((entry) =>
      entry.isDirectory() ? storeText(join(dir, entry.name)) : readFile(join(dir, entry.name), "utf8"),
    ),
  );
  return parts.join("\n");
}

describe("orrery hooks act as the trusting principal, on the triggering run only (#1943)", () => {
  it("cancels the triggering run as the principal that trusted it, with via: { hook, delivery }", async () => {
    const stop = hook("stop", { event: "run.started", orrery: { tool: "cancel_run", input: { reason: "policy" } } });
    const ex = executor();
    const h = await harness([stop], { orrery: ex.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    const [delivery] = await journalDeliveries();
    expect(delivery).toMatchObject({ state: "succeeded", attempts: 1 });
    expect(ex.made).toEqual([
      expect.objectContaining({
        principalId: "alice",
        tool: "cancel_run",
        kind: "run",
        runId: RUN,
        arguments: { reason: "policy", runId: RUN },
        target: { workspaceId: "ws_1", instanceId: "inst_1" },
        via: { hook: "daemon/stop", delivery: delivery!.deliveryId },
      }),
    ]);
    expect(h.ran).toEqual([expect.objectContaining({ handler: "orrery" })]);
    // The tool's answer is measured and dropped.
    expect(await storeText()).not.toContain(CANARY);
  });

  it("reads with the triggering run as its runId, and nothing else", async () => {
    const read = hook("read", {
      event: "run.started",
      orrery: { tool: "list_steps", input: { runId: { field: "run.id" } } },
    });
    const ex = executor();
    const h = await harness([read], { orrery: ex.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(ex.made).toEqual([expect.objectContaining({ kind: "read", arguments: { runId: RUN } })]);
  });

  it("refuses at call another run, a run tool with no run and a tool not allowed: nothing is called", async () => {
    const ex = executor();
    const call = {
      hookRef: "daemon/stop",
      event: "run.started" as const,
      deliveryId: "hd_0123456789ABCDEFGHJKMNPQRS",
      input: {},
      target: { workspaceId: "ws_1", instanceId: "inst_1" },
      principalId: "alice",
      timeoutSeconds: 5,
    };
    const options = { settings: ex.settings, confirmTrust: () => true as const };
    expect(
      await runHookOrrery({ ...call, tool: "cancel_run", runId: RUN, input: { runId: OTHER_RUN } }, options),
    ).toMatchObject({ outcome: "failed", failure: "run-not-allowed", sent: "no" });
    expect(
      await runHookOrrery({ ...call, tool: "list_steps", runId: RUN, input: { runId: OTHER_RUN } }, options),
    ).toMatchObject({
      failure: "run-not-allowed",
      sent: "no",
    });
    expect(await runHookOrrery({ ...call, tool: "cancel_run" }, options)).toMatchObject({ failure: "run-not-allowed" });
    for (const tool of ["start_workflow", "respond_to_approval", "publish_workflow_draft", "pause"])
      expect(await runHookOrrery({ ...call, tool, runId: RUN }, options)).toMatchObject({
        failure: "tool-not-allowed",
        sent: "no",
      });
    expect(ex.made).toEqual([]);
    expect(ex.refused).toEqual([]);
  });

  it("a trust revoked just before the call calls nothing: failed untrusted, not sent, never retried", async () => {
    const stop = hook("stop", { event: "run.started", orrery: { tool: "cancel_run" } });
    const g = grants(stop);
    // The grant goes while the daemon dispatches: its executor's last check refuses.
    const ex = executor();
    const revoking: HookOrrerySettings = {
      execute: async (call) => {
        g.revoke(stop);
        return ex.settings.execute(call);
      },
    };
    const h = await harness([stop], { trust: g.trust, orrery: revoking });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(ex.made).toEqual([]);
    expect(ex.refused).toHaveLength(1);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted", attempts: 1 }]);
  });

  it("a re-trust to another grant before the call calls nothing either", async () => {
    const stop = hook("stop", { event: "run.started", orrery: { tool: "cancel_run" } });
    const g = grants(stop);
    const ex = executor();
    const retrusting: HookOrrerySettings = {
      execute: async (call) => {
        g.grant(stop, sha("t"), "2026-12-12T00:00:00.000Z");
        return ex.settings.execute(call);
      },
    };
    const h = await harness([stop], { trust: g.trust, orrery: retrusting });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(ex.made).toEqual([]);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted" }]);
  });

  it("is skipped, never called, without an executor", async () => {
    const h = await harness([hook("stop", { event: "run.started", orrery: { tool: "cancel_run" } })]);
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(await journalDeliveries()).toMatchObject([{ state: "skipped", reason: "handler-unavailable" }]);
  });
});

describe("mcp hooks use a server granted to the trusting principal, through the outbox (#1943)", () => {
  const page = (input?: Record<string, unknown>) =>
    hook("page", { event: "run.started", mcp: { server: "pager", tool: "page", ...(input ? { input } : {}) } });

  it("calls the tool with the template's input, the intent durable first and one outcome after", async () => {
    const server = mcpServer();
    const h = await harness([page({ run: { field: "run.id" }, delivery: { field: "deliveryId" }, level: "high" })], {
      mcpSettings: server.settings,
    });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    const [delivery] = await journalDeliveries();
    expect(delivery).toMatchObject({ state: "succeeded", attempts: 1 });
    expect(server.grantsAsked).toEqual([{ principalId: "alice", server: "pager" }]);
    expect(server.calls).toEqual([
      expect.objectContaining({
        server: "pager",
        tool: "page",
        principalId: "alice",
        arguments: { run: RUN, delivery: delivery!.deliveryId, level: "high" },
      }),
    ]);
    const [effect] = await effects();
    expect(effect).toMatchObject({
      state: "success",
      intent: { kind: "hook.mcp", server: "pager", tool: "page", attempt: 1, deliveryId: delivery!.deliveryId },
      outcome: { outcome: "success" },
    });
    expect(h.ran).toEqual([expect.objectContaining({ handler: "mcp" })]);
  });

  it("refuses at call a server not granted to the principal: nothing is called, nothing is intended", async () => {
    const server = mcpServer({ granted: () => false });
    const h = await harness([page()], { mcpSettings: server.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(server.calls).toEqual([]);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "server-not-granted", attempts: 1 }]);
    expect(await effects()).toEqual([]);
  });

  it("a grant gone between its check and the call calls nothing", async () => {
    const server = mcpServer({ still: () => false });
    const h = await harness([page()], { mcpSettings: server.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(server.calls).toEqual([]);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "server-not-granted" }]);
    expect(await effects()).toMatchObject([
      { state: "failed", outcome: { outcome: "failed", reason: "server-not-granted" } },
    ]);
  });

  it("a trust revoked after the trust check calls nothing: not sent, failed, final", async () => {
    const p = page();
    const g = grants(p);
    const server = mcpServer({ beforeGrant: () => g.revoke(p) });
    const h = await harness([p], { trust: g.trust, mcpSettings: server.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(server.calls).toEqual([]);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted", attempts: 1 }]);
    // The intent was recorded, and the outcome says nothing was sent: never uncertain.
    expect(await effects()).toMatchObject([{ state: "failed", outcome: { outcome: "failed", reason: "untrusted" } }]);
  });

  it("a tool error is final, and its text is never kept", async () => {
    const server = mcpServer({ answer: async () => ({ isError: true, content: [{ type: "text", text: CANARY }] }) });
    const h = await harness([page()], { mcpSettings: server.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(server.calls).toHaveLength(1);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "tool-error" }]);
  });

  it("a transport that throws with text: retried by code, the text kept nowhere", async () => {
    let n = 0;
    const server = mcpServer({
      answer: async () => {
        n++;
        if (n === 1) throw new HookToolNotSent();
        if (n === 2) throw new Error(`server said ${CANARY}`);
        return { isError: false, content: CANARY };
      },
    });
    const h = await harness([page({ note: "literal-arg" })], { mcpSettings: server.settings });
    await h.dispatcher.accept(started(h.deliveries));
    await vi.waitUntil(async () => (await journalDeliveries())[0]?.state === "succeeded");
    await h.dispatcher.settled();
    expect((await effects()).map((e) => [e.intent.attempt, e.state, e.outcome?.reason ?? e.uncertain?.reason])).toEqual(
      [
        [1, "failed", "connect"],
        [2, "uncertain", "connection-lost"],
        [3, "success", undefined],
      ],
    );
    const text = `${await storeText()}${JSON.stringify(h.ran)}${JSON.stringify(h.problems)}`;
    expect(text).not.toContain(CANARY);
    // Arguments are kept by digest and size only.
    expect(text).not.toContain("literal-arg");
  });

  it("a restart between the call and its outcome calls once more, under the same delivery id", async () => {
    const p = page({ delivery: { field: "deliveryId" } });
    const hanging = mcpServer({ answer: () => new Promise(() => undefined) });
    const a = await harness([p], { mcpSettings: hanging.settings });
    void a.dispatcher.accept(started(a.deliveries));
    await vi.waitUntil(() => hanging.calls.length === 1);
    expect(await effects()).toMatchObject([{ state: "pending", intent: { attempt: 1 } }]);

    const answering = mcpServer();
    const b = await harness([p], { bootId: "boot-2", events: a.events, mcpSettings: answering.settings });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(answering.calls).toHaveLength(1);
    expect(answering.calls[0]!.deliveryId).toBe(hanging.calls[0]!.deliveryId);
    expect(answering.calls[0]!.arguments).toEqual(hanging.calls[0]!.arguments);
    expect(await journalDeliveries()).toMatchObject([{ state: "succeeded", attempts: 2, redeliveries: 1 }]);
    expect((await effects()).map((e) => [e.intent.attempt, e.state])).toEqual([
      [1, "uncertain"],
      [2, "success"],
    ]);

    const again = mcpServer();
    const c = await harness([p], { bootId: "boot-3", events: a.events, mcpSettings: again.settings });
    await c.dispatcher.recover();
    await c.dispatcher.settled();
    expect(again.calls).toEqual([]);
  });
});

describe("at a gate a tool hook only tightens (#1943)", () => {
  const admitEvent = gateEvent(
    "run.admit",
    "2026-12-11T00:00:00.000Z",
    { runId: RUN },
    { inputNames: [], origin: "local" },
  );
  const stepPre = gateEvent(
    "step.pre",
    "2026-12-11T00:00:00.000Z",
    { runId: RUN, stepRunId: STEP },
    { inputArtifactIds: [] },
  );

  function gates(hooks: DeclaredHook[], extra: { mcp?: HookMcpSettings; orrery?: HookOrrerySettings } = {}) {
    return new HookGates({
      trust: grants(...hooks).trust,
      scope: async (event) => ({
        hooks,
        variables: hookCommandVariables(join(base, "config"), "posix"),
        run: {
          run: { id: RUN, rootRunId: RUN, workflowId: "flow", workflowVersion: "1" },
          ...(event.name === "step.pre" ? { step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1 } } : {}),
          secrets: redaction,
        },
      }),
      writableRoots: async () => [],
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      slots: hookProcessSlots(4),
      graceMs: 50,
      ...extra,
    });
  }

  it("a call that succeeded is no objection, and never loosens a stricter current decision", async () => {
    const server = mcpServer();
    const g = gates([hook("g", { event: "run.admit", mcp: { server: "pager", tool: "page" } })], {
      mcp: server.settings,
    });
    expect((await g.decide(admitEvent, "continue")).decision).toBe("continue");
    expect((await g.decide(admitEvent, "block")).decision).toBe("block");
  });

  it("anything else is the failure decision: an ungranted server, no settings, a tool error", async () => {
    const def = { event: "run.admit", mcp: { server: "pager", tool: "page" } };
    expect(
      (
        await gates([hook("g", def)], { mcp: mcpServer({ granted: () => false }).settings }).decide(
          admitEvent,
          "continue",
        )
      ).decision,
    ).toBe("block");
    expect((await gates([hook("g", def)]).decide(admitEvent, "continue")).decision).toBe("block");
    const erroring = mcpServer({ answer: async () => ({ isError: true, content: CANARY }) });
    expect((await gates([hook("g", def)], { mcp: erroring.settings }).decide(admitEvent, "continue")).decision).toBe(
      "block",
    );
    expect(
      (
        await gates([hook("g", { ...def, onFailure: "continue" })], { mcp: erroring.settings }).decide(
          admitEvent,
          "continue",
        )
      ).decision,
    ).toBe("continue");
  });

  it("an orrery hook at step.pre cancels its own run, and at run.admit may not (no run yet)", async () => {
    const ex = executor();
    const g = gates([hook("g", { event: "step.pre", orrery: { tool: "cancel_run" } })], { orrery: ex.settings });
    expect((await g.decide(stepPre, "continue")).decision).toBe("continue");
    expect(ex.made).toEqual([
      expect.objectContaining({ runId: RUN, principalId: "alice", via: expect.objectContaining({ hook: "daemon/g" }) }),
    ]);
    // A read at run.admit acts on no run: its runId is never the run being admitted.
    const reading = executor();
    const r = gates([hook("r", { event: "run.admit", orrery: { tool: "list_runs" } })], { orrery: reading.settings });
    expect((await r.decide(admitEvent, "continue")).decision).toBe("continue");
    expect(reading.made[0]!.runId).toBeUndefined();
  });

  it("tool.pre: success is continue, a failure is the fixed deny, and hook.ran keeps codes only", async () => {
    const ran: HookRanPayload[] = [];
    const toolGate = (hooks: DeclaredHook[], mcp: HookMcpSettings) =>
      new HookToolGate({
        hooks,
        variables: hookCommandVariables(join(base, "config"), "posix"),
        context: () => ({
          run: { id: RUN, rootRunId: RUN, workflowId: "ai-sdlc", workflowVersion: "3" },
          step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "local" },
          secrets: redaction,
        }),
        trust: grants(...hooks).trust,
        writableRoots: async () => [],
        daemon: DAEMON,
        workspaceRoot: join(base, "workspace"),
        slots: hookProcessSlots(4),
        mcp,
        ran: async (_runId, payload) => void ran.push(payload),
      });
    const call = {
      toolCallId: "tc_1",
      tool: "Bash",
      kind: "execute",
      title: "psql",
      paths: [],
      basis: "default",
      decision: "allow",
    } as const;
    const t = hook("t", { event: "tool.pre", mcp: { server: "pager", tool: "page" } });
    expect((await toolGate([t], mcpServer().settings).toolPre(call, new AbortController().signal)).decision).toBe(
      "continue",
    );
    expect(
      (
        await toolGate([t], mcpServer({ answer: async () => ({ isError: true, content: CANARY }) }).settings).toolPre(
          call,
          new AbortController().signal,
        )
      ).decision,
    ).toBe("deny");
    expect(ran).toEqual([
      expect.objectContaining({ handler: "mcp", outcome: "ok", decision: "continue" }),
      expect.objectContaining({ handler: "mcp", outcome: "failed", decision: "deny", reasonCode: "tool-error" }),
    ]);
    expect(JSON.stringify(ran)).not.toContain(CANARY);
  });
});
