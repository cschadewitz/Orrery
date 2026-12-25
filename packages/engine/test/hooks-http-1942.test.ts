/**
 * #1942: `http` hooks through the dispatcher and the gates, against a local sink. Observe deliveries
 * go through the effect outbox: the intent before the request, one outcome after, and a restart
 * during a delivery gives at most one redelivery under the same `Orrery-Delivery` id. A header
 * secret is put to the use check (audited as `secret.use`) and found in no journal, outbox, event
 * or report. A gate's answer only ever tightens. Every send is bound to the trust its check saw at the
 * outbound boundary: a revocation or re-trust between the check and the send sends nothing.
 */
import { createHash } from "node:crypto";
import { mkdir, mkdtemp, readFile, readdir, realpath, rm } from "node:fs/promises";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots, runHookHttp, type HookSecrets, type HookSecretUse } from "@orrery/agents";
import {
  hookCommandVariables,
  HookDefinitionSchema,
  hookRef,
  type DeclaredHook,
  type HookRanPayload,
  type OrreryEvent,
  type SecretsConfig,
} from "@orrery/core";
import {
  EffectOutbox,
  HOOK_EFFECT_OUTBOX_DIR,
  HookHttpEffectRecordSchema,
  InMemoryEventStore,
  JsonlDurableInbox,
  openHookJournal,
  openHookTrustStore,
  type HookJournal,
  type HookTrustCheck,
  type HookTrustRecord,
} from "@orrery/store";
import {
  gateEvent,
  HookDispatcher,
  HookGates,
  HookHttpEffects,
  HookToolGate,
  replayLifecycle,
  type HookDispatcherOptions,
  type HookDispatchProblem,
  type HookGateFailure,
  type HookHttpRunner,
  type HookRan,
  type HookTrustReader,
  type LifecycleDelivery,
} from "../src/index.js";
import { created, RUN, runLog, scheduled, STEP } from "./lifecycle-fixtures.js";

// Synthetic: no real credential.
const CANARY = "SYNTHETIC-CANARY-HOOK1942-q7uL2iO9lX4uK8oW";
const SIGNING = "SYNTHETIC-SIGNING-HOOK1942-zz9u8i7o";
const DAEMON = { instanceId: "inst_1", workspaceId: "ws_1", orreryVersion: "0.10.0", protocol: "2.131" };
const sha = (text: string) => `sha256:${createHash("sha256").update(text).digest("hex")}`;

let base: string;
let storeDir: string;
const dirs: string[] = [];
const servers: Server[] = [];

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-http-")));
  dirs.push(base);
  storeDir = join(base, "store");
  await mkdir(join(base, "config", "hooks"), { recursive: true });
  await mkdir(join(base, "workspace"), { recursive: true });
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const server of servers.splice(0)) {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
});

interface Received {
  readonly headers: IncomingMessage["headers"];
  readonly body: Buffer;
}
type Answer = (res: ServerResponse, n: number) => void;

async function sink(answer: Answer) {
  const received: Received[] = [];
  const server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => chunks.push(chunk));
    req.on("end", () => {
      received.push({ headers: req.headers, body: Buffer.concat(chunks) });
      answer(res, received.length);
    });
  });
  servers.push(server);
  const connections = { count: 0 };
  server.on("connection", () => void connections.count++);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as AddressInfo;
  return { received, connections, url: `http://127.0.0.1:${port}/hook` };
}
const status =
  (code: number, body?: unknown): Answer =>
  (res) =>
    res.writeHead(code).end(body === undefined ? "" : JSON.stringify(body));
const ALLOWED = ["http://127.0.0.1:*/*"];

function hook(id: string, definition: Record<string, unknown>): DeclaredHook {
  const origin = { scope: "daemon" } as const;
  return {
    origin,
    sourceId: "daemon",
    ref: hookRef(origin, id),
    definition: HookDefinitionSchema.parse({ id, ...definition }),
  };
}

const trusted = async (h: DeclaredHook): Promise<HookTrustCheck> => ({
  trusted: true,
  ref: h.ref,
  trustHash: sha("t"),
});
const GRANTED_AT = "2026-12-11T00:00:00.000Z";
const record = (ref: string, trustHash = sha("t"), trustedAt = GRANTED_AT): HookTrustRecord => ({
  ref,
  trustHash,
  trustedAt,
  by: "owner",
});
/** Every hook trusted, by one unchanging grant. */
const trustAll: HookTrustReader = { check: trusted, currentSync: (ref) => record(ref) };

/**
 * A trust store stub at the authorization seam: grants by reference, read by `check` and, at the
 * send, synchronously by `currentSync`. The held definitions' trust hash is `sha("t")`.
 */
interface Grants {
  readonly trust: HookTrustReader;
  grant(h: DeclaredHook, trustHash?: string, trustedAt?: string): void;
  revoke(h: DeclaredHook): void;
}

function grants(...hooks: DeclaredHook[]): Grants {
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

/** `runHookHttp`, with `change` made right after the caller's `beforeSend` has recorded the intent. */
const changingAfterIntent =
  (change: () => void | Promise<void>): HookHttpRunner =>
  (request, options) =>
    runHookHttp(request, {
      ...options,
      beforeSend: async () => {
        await options.beforeSend?.();
        await change();
      },
    });

const catalog: SecretsConfig = {
  tok: { host: "local", provider: "env", name: "HOOK_TOKEN" },
  sign: { host: "local", provider: "env", name: "HOOK_SIGNING" },
};

/** The use check a daemon gives the runner: each use decided and recorded as a `secret.use` audit entry, by ids. */
function audited() {
  const audit: { event: "secret.use"; target: Record<string, string>; outcome: "succeeded" }[] = [];
  const secrets: HookSecrets = {
    catalog,
    hostId: "local",
    authorize: async (uses: readonly HookSecretUse[]) => {
      audit.push({
        event: "secret.use",
        target: {
          secrets: [...new Set(uses.map((u) => u.secret))].sort().join(","),
          hookId: uses[0]!.hookId,
          deliveryId: uses[0]!.deliveryId,
        },
        outcome: "succeeded",
      });
    },
    read: async (id) => (id === "tok" ? CANARY : SIGNING),
  };
  return { audit, secrets };
}

const redaction = {
  redactSecrets: <T>(value: T): T => value,
};

function log(): OrreryEvent[] {
  return runLog([
    created,
    { type: "run.started", payload: {} },
    scheduled("build"),
    { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: [] } },
  ]);
}

function outbox() {
  return new EffectOutbox(new JsonlDurableInbox(join(storeDir, HOOK_EFFECT_OUTBOX_DIR), HookHttpEffectRecordSchema));
}

async function harness(
  hooks: DeclaredHook[],
  options: Partial<HookDispatcherOptions> & {
    events?: InMemoryEventStore;
    allowedUrls?: readonly string[];
    httpRunner?: HookHttpRunner;
    withOutbox?: boolean;
  } = {},
) {
  const events = options.events ?? new InMemoryEventStore();
  if (!options.events) for (const { id: _id, seq: _seq, at: _at, ...record } of log()) await events.append(record);
  const problems: HookDispatchProblem[] = [];
  const ran: HookRan[] = [];
  const effects = new HookHttpEffects(outbox(), () => new Date().toISOString());
  const { httpRunner, allowedUrls, withOutbox, events: _events, ...rest } = options;
  const dispatcher = new HookDispatcher({
    journal: openHookJournal(storeDir),
    trust: trustAll,
    scope: async (event) => {
      const ids = event as { runId?: string };
      return {
        hooks,
        variables: hookCommandVariables(join(base, "config"), "posix"),
        allowedUrls: allowedUrls ?? ALLOWED,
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
    ...(withOutbox === false ? {} : { http: { effects, ...(httpRunner ? { runner: httpRunner } : {}) } }),
    ...rest,
  });
  const deliveries = await replayLifecycle({ events }, { source: "run", key: RUN });
  return { dispatcher, problems, ran, deliveries, events };
}

const started = (deliveries: readonly LifecycleDelivery[]) => deliveries.find((d) => d.event.name === "run.started")!;

async function journalDeliveries(journal: HookJournal = openHookJournal(storeDir)) {
  const ids = await journal.list();
  return (await Promise.all(ids.map((id) => journal.deliveries(id)))).flat();
}

async function effects() {
  const box = outbox();
  return (await Promise.all((await box.outboxes()).map((id) => box.list(id)))).flat();
}

/** Every byte under the store directory. */
async function storeText(dir = storeDir): Promise<string> {
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  const parts = await Promise.all(
    entries.map((entry) =>
      entry.isDirectory() ? storeText(join(dir, entry.name)) : readFile(join(dir, entry.name), "utf8"),
    ),
  );
  return parts.join("\n");
}

const envelopeOf = (r: Received) => JSON.parse(r.body.toString("utf8")) as { deliveryId: string; redelivery: boolean };

/** How long a delivery may take to be recorded: a slow Windows runner needs more than `waitUntil`'s one second. */
const SETTLES = { timeout: 10_000 };

describe("observe deliveries through the effect outbox (#1942)", () => {
  it("records the intent before the request and one outcome after, then succeeds", async () => {
    const s = await sink(status(204));
    const h = await harness([hook("notify", { event: "run.started", http: { url: s.url } })]);
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(s.received).toHaveLength(1);
    const [delivery] = await journalDeliveries();
    expect(delivery).toMatchObject({ state: "succeeded", attempts: 1, outcome: { httpStatus: 204 } });
    expect(s.received[0]!.headers["orrery-delivery"]).toBe(delivery!.deliveryId);
    const [effect] = await effects();
    expect(effect).toMatchObject({
      state: "success",
      intent: {
        deliveryId: delivery!.deliveryId,
        attempt: 1,
        kind: "hook.http",
        bodyBytes: s.received[0]!.body.length,
      },
      outcome: { outcome: "success", httpStatus: 204 },
    });
    expect(effect!.intent.bodyDigest).toBe(sha(s.received[0]!.body.toString("utf8")));
    expect(h.ran).toEqual([expect.objectContaining({ handler: "http" })]);
  });

  it("refuses at send a URL the allow-list no longer takes: no intent, no request", async () => {
    const s = await sink(status(204));
    const h = await harness([hook("notify", { event: "run.started", http: { url: s.url } })], { allowedUrls: [] });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(s.received).toEqual([]);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "url-not-allowed", attempts: 1 }]);
    expect(await effects()).toEqual([]);
  });

  it("sends nothing without an outbox", async () => {
    const s = await sink(status(204));
    const h = await harness([hook("notify", { event: "run.started", http: { url: s.url } })], { withOutbox: false });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(s.received).toEqual([]);
    expect(await journalDeliveries()).toMatchObject([{ state: "skipped", reason: "handler-unavailable" }]);
  });

  it("retries a failed answer under the same id, as a redelivery", async () => {
    const s = await sink((res, n) => status(n === 1 ? 503 : 200)(res, n));
    const h = await harness([hook("notify", { event: "run.started", http: { url: s.url } })], { backoffMs: () => 1 });
    await h.dispatcher.accept(started(h.deliveries));
    await vi.waitUntil(async () => (await journalDeliveries())[0]?.state === "succeeded", SETTLES);
    await h.dispatcher.settled();
    expect(s.received.map((r) => [r.headers["orrery-delivery"], envelopeOf(r).redelivery])).toEqual([
      [s.received[0]!.headers["orrery-delivery"], false],
      [s.received[0]!.headers["orrery-delivery"], true],
    ]);
    expect((await effects()).map((e) => [e.intent.attempt, e.state, e.outcome?.reason])).toEqual([
      [1, "failed", "http-status"],
      [2, "success", undefined],
    ]);
  });

  it("a restart during a delivery gives at most one redelivery, under the same Orrery-Delivery", async () => {
    // The first daemon sends and dies before any answer: its runner never returns.
    const s = await sink((res, n) => {
      if (n > 1) status(200)(res, n);
    });
    const notify = hook("notify", { event: "run.started", http: { url: s.url } });
    const crashing: HookHttpRunner = (request, options) => {
      void runHookHttp(request, options);
      return new Promise(() => undefined);
    };
    const a = await harness([notify], { httpRunner: crashing });
    void a.dispatcher.accept(started(a.deliveries));
    await vi.waitUntil(() => s.received.length === 1, SETTLES);
    expect(await journalDeliveries()).toMatchObject([{ state: "running", attempts: 1 }]);
    expect(await effects()).toMatchObject([{ state: "pending", intent: { attempt: 1 } }]);

    // A new daemon over the same store: the unknown attempt is recorded uncertain and sent once more.
    const b = await harness([notify], { bootId: "boot-2", events: a.events });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(s.received).toHaveLength(2);
    expect(s.received[1]!.headers["orrery-delivery"]).toBe(s.received[0]!.headers["orrery-delivery"]);
    expect(envelopeOf(s.received[0]!).redelivery).toBe(false);
    expect(envelopeOf(s.received[1]!).redelivery).toBe(true);
    expect(await journalDeliveries()).toMatchObject([
      { state: "succeeded", attempts: 2, redeliveries: 1, deliveryId: envelopeOf(s.received[0]!).deliveryId },
    ]);
    expect((await effects()).map((e) => [e.intent.attempt, e.state, e.uncertain?.reason])).toEqual([
      [1, "uncertain", "interrupted"],
      [2, "success", undefined],
    ]);

    // Another restart sends nothing more.
    const c = await harness([notify], { bootId: "boot-3", events: a.events });
    await c.dispatcher.recover();
    await c.dispatcher.settled();
    expect(s.received).toHaveLength(2);
  });

  it("a restart after the outcome was recorded but before the journal heard of it sends nothing again", async () => {
    const s = await sink(status(200));
    const notify = hook("notify", { event: "run.started", http: { url: s.url } });
    const journal = openHookJournal(storeDir);
    // The daemon dies right after the outbox has the outcome: the journal's settle never lands.
    const dying: HookJournal = {
      ...journal,
      open: (...args) => journal.open(...args),
      start: (...args) => journal.start(...args),
      retry: (...args) => journal.retry(...args),
      reopen: (...args) => journal.reopen(...args),
      read: (id) => journal.read(id),
      deliveries: (id) => journal.deliveries(id),
      list: () => journal.list(),
      settle: () => new Promise(() => undefined),
    };
    const a = await harness([notify], { journal: dying });
    void a.dispatcher.accept(started(a.deliveries));
    await vi.waitUntil(async () => (await effects())[0]?.state === "success", SETTLES);
    expect(await journalDeliveries()).toMatchObject([{ state: "running" }]);

    const b = await harness([notify], { bootId: "boot-2", events: a.events });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(s.received).toHaveLength(1);
    expect(await journalDeliveries()).toMatchObject([{ state: "succeeded", attempts: 1, redeliveries: 0 }]);
    expect(b.ran).toEqual([expect.objectContaining({ handler: "http" })]);
  });

  it("a header secret is audited as secret.use and never reaches a journal, outbox, event or report", async () => {
    const s = await sink(status(500, { reason: CANARY }));
    const { audit, secrets } = audited();
    const h = await harness(
      [
        hook("notify", {
          event: "run.started",
          http: { url: s.url, headers: { "X-Token": { secret: "tok" } }, signingKey: { secret: "sign" } },
        }),
      ],
      { secrets, backoffMs: () => 1 },
    );
    await h.dispatcher.accept(started(h.deliveries));
    await vi.waitUntil(async () => (await journalDeliveries())[0]?.state === "failed", { timeout: 5_000 });
    await h.dispatcher.settled();
    // Sent, every attempt.
    expect(s.received).toHaveLength(5);
    expect(s.received.every((r) => r.headers["x-token"] === CANARY)).toBe(true);
    // Each send's use was decided and audited, by ids.
    const deliveryId = envelopeOf(s.received[0]!).deliveryId;
    expect(audit).toHaveLength(5);
    expect(audit[0]).toEqual({
      event: "secret.use",
      target: { secrets: "sign,tok", hookId: "notify", deliveryId },
      outcome: "succeeded",
    });
    // Nowhere else.
    const everything = [await storeText(), JSON.stringify(h.ran), JSON.stringify(h.problems), JSON.stringify(audit)];
    for (const text of everything) {
      expect(text).not.toContain(CANARY);
      expect(text).not.toContain(SIGNING);
      expect(text).not.toContain("127.0.0.1");
    }
  });
});

describe("gates take an http hook's answer only to tighten (#1942)", () => {
  const RUN_ID = RUN;
  const admit = gateEvent(
    "run.admit",
    "2026-12-11T00:00:00.000Z",
    { runId: RUN_ID },
    { inputNames: [], origin: "local" },
  );

  function gates(
    hooks: DeclaredHook[],
    allowedUrls: readonly string[] | undefined = ALLOWED,
    extra: { trust?: HookTrustReader; secrets?: HookSecrets; failed?: (f: HookGateFailure) => void } = {},
  ) {
    return new HookGates({
      trust: extra.trust ?? trustAll,
      ...(extra.secrets ? { secrets: extra.secrets } : {}),
      ...(extra.failed ? { failed: extra.failed } : {}),
      scope: async () => ({
        hooks,
        variables: hookCommandVariables(join(base, "config"), "posix"),
        allowedUrls,
        run: {
          run: { id: RUN_ID, rootRunId: RUN_ID, workflowId: "flow", workflowVersion: "1" },
          secrets: redaction,
        },
      }),
      writableRoots: async () => [],
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      slots: hookProcessSlots(4),
      graceMs: 50,
    });
  }

  it.each([
    ["a block", status(200, { decision: "block" }), {}, "block"],
    ["no objection", status(204), {}, "continue"],
    ["an allow, which no schema has: the failure decision", status(200, { decision: "allow" }), {}, "block"],
    ["a 500: the failure decision", status(500), {}, "block"],
    [
      "a redirect: the failure decision",
      (res: ServerResponse) => res.writeHead(307, { location: "/x" }).end(),
      {},
      "block",
    ],
    ["a 500 with onFailure: continue", status(500), { onFailure: "continue" }, "continue"],
  ] as const)("run.admit: %s", async (_name, answer, extra, expected) => {
    const s = await sink(answer);
    const g = gates([hook("g", { event: "run.admit", http: { url: s.url }, ...extra })]);
    expect((await g.decide(admit, "continue")).decision).toBe(expected);
    expect(s.received).toHaveLength(1);
  });

  it("run.admit: a URL the allow-list does not take is a failure, and nothing is sent", async () => {
    const s = await sink(status(204));
    const allowNone = gates([hook("g", { event: "run.admit", http: { url: s.url } })], []);
    expect((await allowNone.decide(admit, "continue")).decision).toBe("block");
    expect(s.received).toEqual([]);
  });

  function toolGate(hooks: DeclaredHook[], extra: { trust?: HookTrustReader; secrets?: HookSecrets } = {}) {
    const ran: HookRanPayload[] = [];
    const gate = new HookToolGate({
      hooks,
      variables: hookCommandVariables(join(base, "config"), "posix"),
      allowedUrls: ALLOWED,
      context: () => ({
        run: { id: RUN_ID, rootRunId: RUN_ID, workflowId: "ai-sdlc", workflowVersion: "3" },
        step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "local" },
        secrets: redaction,
      }),
      trust: extra.trust ?? trustAll,
      ...(extra.secrets ? { secrets: extra.secrets } : {}),
      writableRoots: async () => [],
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      slots: hookProcessSlots(4),
      ran: async (_runId, payload) => void ran.push(payload),
    });
    return { gate, ran };
  }
  const call = {
    toolCallId: "tc_1",
    tool: "Bash",
    kind: "execute",
    title: "psql",
    paths: [],
    basis: "default",
  } as const;

  it.each([
    ["a deny", status(200, { decision: "deny" }), "allow", "deny", "blocked"],
    ["an ask over an allow", status(200, { decision: "ask" }), "allow", "ask", "blocked"],
    ["no objection", status(204), "ask", "continue", "ok"],
    ["an allow: fixed deny", status(200, { decision: "allow" }), "ask", "deny", "failed"],
    ["text: fixed deny", status(200, "ok"), "allow", "deny", "failed"],
  ] as const)("tool.pre: %s", async (_name, answer, orrery, expected, outcome) => {
    const s = await sink(answer);
    const { gate, ran } = toolGate([hook("t", { event: "tool.pre", http: { url: s.url } })]);
    const result = await gate.toolPre({ ...call, decision: orrery }, new AbortController().signal);
    expect(result.decision).toBe(expected);
    expect(ran).toEqual([expect.objectContaining({ handler: "http", outcome })]);
  });

  it("permission.request: an http hook can deny the ask, never answer it", async () => {
    const s = await sink(status(200, { decision: "continue", note: "fine by me" }));
    const { gate } = toolGate([hook("p", { event: "permission.request", http: { url: s.url } })]);
    const answer = await gate.permissionRequest(
      { ...call, options: [{ id: "allow_once", label: "Allow once" }] },
      new AbortController().signal,
    );
    expect(answer).toEqual({ decision: "continue" });
  });
});

describe("trust is bound to the send at the outbound boundary (#1942)", () => {
  const RUN_ID = RUN;
  const variables = () => hookCommandVariables(join(base, "config"), "posix");
  const runContext = {
    run: { id: RUN_ID, rootRunId: RUN_ID, workflowId: "flow", workflowVersion: "1" },
    secrets: redaction,
  };

  /** A use check that makes `change` after deciding the use: after the trust check, before the send. */
  function changingInAuthorize(change: () => void): HookSecrets {
    return {
      catalog,
      hostId: "local",
      authorize: async () => change(),
      read: async (id) => (id === "tok" ? CANARY : SIGNING),
    };
  }
  const withSecret = (id: string, event: string, url: string) =>
    hook(id, { event, http: { url, headers: { "X-Token": { secret: "tok" } } } });

  it("a revocation after the intent sends nothing: failed untrusted, final, and never redelivered", async () => {
    const s = await sink(status(204));
    const notify = hook("notify", { event: "run.started", http: { url: s.url } });
    const g = grants(notify);
    const a = await harness([notify], { trust: g.trust, httpRunner: changingAfterIntent(() => g.revoke(notify)) });
    await a.dispatcher.accept(started(a.deliveries));
    await a.dispatcher.settled();
    expect(s.received).toEqual([]);
    expect(s.connections.count).toBe(0);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted", attempts: 1 }]);
    // The intent was recorded; its one outcome says nothing was sent. Never `uncertain`.
    expect(await effects()).toMatchObject([
      { state: "failed", intent: { attempt: 1 }, outcome: { outcome: "failed", reason: "untrusted" } },
    ]);
    expect(a.ran).toEqual([expect.objectContaining({ handler: "http" })]);

    // A restart, with the hook trusted again, sends nothing for it.
    g.grant(notify);
    const b = await harness([notify], { bootId: "boot-2", events: a.events, trust: g.trust });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(s.connections.count).toBe(0);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted", attempts: 1 }]);
  });

  it("recovery takes the unsent outcome as final when the daemon died before the journal heard of it", async () => {
    const s = await sink(status(204));
    const notify = hook("notify", { event: "run.started", http: { url: s.url } });
    const g = grants(notify);
    const journal = openHookJournal(storeDir);
    const dying: HookJournal = {
      ...journal,
      open: (...args) => journal.open(...args),
      start: (...args) => journal.start(...args),
      retry: (...args) => journal.retry(...args),
      reopen: (...args) => journal.reopen(...args),
      read: (id) => journal.read(id),
      deliveries: (id) => journal.deliveries(id),
      list: () => journal.list(),
      settle: () => new Promise(() => undefined),
    };
    const a = await harness([notify], {
      journal: dying,
      trust: g.trust,
      httpRunner: changingAfterIntent(() => g.revoke(notify)),
    });
    void a.dispatcher.accept(started(a.deliveries));
    await vi.waitUntil(async () => (await effects())[0]?.state === "failed", SETTLES);
    expect(await journalDeliveries()).toMatchObject([{ state: "running", attempts: 1 }]);

    g.grant(notify);
    const b = await harness([notify], { bootId: "boot-2", events: a.events, trust: g.trust });
    await b.dispatcher.recover();
    await b.dispatcher.settled();
    expect(s.received).toEqual([]);
    expect(s.connections.count).toBe(0);
    expect(await journalDeliveries()).toMatchObject([
      { state: "failed", reason: "untrusted", attempts: 1, redeliveries: 0 },
    ]);
    expect(await effects()).toHaveLength(1);
  });

  it("a re-trust to a different digest after the intent sends nothing", async () => {
    const s = await sink(status(204));
    const notify = hook("notify", { event: "run.started", http: { url: s.url } });
    const g = grants(notify);
    const h = await harness([notify], {
      trust: g.trust,
      httpRunner: changingAfterIntent(() => g.grant(notify, sha("another definition"), "2026-12-11T00:00:01.000Z")),
    });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(s.connections.count).toBe(0);
    expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted", attempts: 1 }]);
    expect(await effects()).toMatchObject([{ state: "failed", outcome: { reason: "untrusted" } }]);
  });

  // The real store does not open on Windows without its native boundary; the stubbed cases above
  // cover the same send-time binding there.
  it.skipIf(process.platform === "win32")(
    "the trust store itself: a re-trust of another definition under the same reference sends nothing",
    async () => {
      const s = await sink(status(204));
      const store = openHookTrustStore(storeDir);
      const subject = (h: DeclaredHook) => ({ hook: h, variables: variables(), roots: [] });
      const trustIt = async (h: DeclaredHook) =>
        store.trust({ ...subject(h), reviewed: await store.inspect(subject(h)), by: "owner" });
      const notify = hook("notify", { event: "run.started", http: { url: s.url } });
      const edited = hook("notify", { event: "run.started", http: { url: `${s.url}/edited` } });
      await trustIt(notify);
      const h = await harness([notify], {
        trust: store,
        httpRunner: changingAfterIntent(async () => void (await trustIt(edited))),
      });
      await h.dispatcher.accept(started(h.deliveries));
      await h.dispatcher.settled();
      expect(s.connections.count).toBe(0);
      expect(await journalDeliveries()).toMatchObject([{ state: "failed", reason: "untrusted", attempts: 1 }]);
      // And with the definition it holds trusted throughout, the same store lets it through.
      await trustIt(notify);
      const again = hook("again", { event: "run.started", http: { url: s.url } });
      await trustIt(again);
      const ok = await harness([again], { trust: store, journal: openHookJournal(join(base, "store-2")) });
      await ok.dispatcher.accept(started(ok.deliveries));
      await ok.dispatcher.settled();
      expect(s.received).toHaveLength(1);
    },
  );

  it("a request that already left before a revocation is unaffected", async () => {
    const notify = hook("notify", { event: "run.started", http: { url: "http://placeholder" } });
    const g = grants(notify);
    const s = await sink((res, n) => {
      g.revoke(notify);
      status(204)(res, n);
    });
    const live = hook("notify", { event: "run.started", http: { url: s.url } });
    const h = await harness([live], { trust: g.trust });
    await h.dispatcher.accept(started(h.deliveries));
    await h.dispatcher.settled();
    expect(s.received).toHaveLength(1);
    expect(await journalDeliveries()).toMatchObject([{ state: "succeeded", attempts: 1 }]);
    expect(await effects()).toMatchObject([{ state: "success" }]);
  });

  const admit = gateEvent(
    "run.admit",
    "2026-12-11T00:00:00.000Z",
    { runId: RUN_ID },
    { inputNames: [], origin: "local" },
  );

  it.each([
    ["revoked", (g: Grants, h: DeclaredHook) => g.revoke(h)],
    ["re-trusted to another digest", (g: Grants, h: DeclaredHook) => g.grant(h, sha("other"))],
  ] as const)("run.admit: %s after the trust check, nothing is sent and the gate fails closed", async (_n, change) => {
    const s = await sink(status(204));
    const gated = withSecret("g", "run.admit", s.url);
    const g = grants(gated);
    const failures: HookGateFailure[] = [];
    const gate = new HookGates({
      trust: g.trust,
      secrets: changingInAuthorize(() => change(g, gated)),
      failed: (f) => void failures.push(f),
      scope: async () => ({ hooks: [gated], variables: variables(), allowedUrls: ALLOWED, run: runContext }),
      writableRoots: async () => [],
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      slots: hookProcessSlots(4),
      graceMs: 50,
    });
    expect((await gate.decide(admit, "continue")).decision).toBe("block");
    expect(s.received).toEqual([]);
    expect(s.connections.count).toBe(0);
    expect(failures).toMatchObject([{ hookId: "g", reason: "untrusted", counted: "block" }]);
  });

  function tools(gated: DeclaredHook, trust: HookTrustReader, secrets: HookSecrets) {
    const ran: HookRanPayload[] = [];
    const gate = new HookToolGate({
      hooks: [gated],
      variables: variables(),
      allowedUrls: ALLOWED,
      context: () => ({
        run: { id: RUN_ID, rootRunId: RUN_ID, workflowId: "ai-sdlc", workflowVersion: "3" },
        step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1, agentId: "claude", hostId: "local" },
        secrets: redaction,
      }),
      trust,
      secrets,
      writableRoots: async () => [],
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      slots: hookProcessSlots(4),
      ran: async (_runId, payload) => void ran.push(payload),
    });
    return { gate, ran };
  }
  const call = {
    toolCallId: "tc_1",
    tool: "Bash",
    kind: "execute",
    title: "psql",
    paths: [],
    basis: "default",
  } as const;

  it("tool.pre: revoked after the trust check, nothing is sent and the call is denied, unsent", async () => {
    const s = await sink(status(204));
    const gated = withSecret("t", "tool.pre", s.url);
    const g = grants(gated);
    const { gate, ran } = tools(
      gated,
      g.trust,
      changingInAuthorize(() => g.revoke(gated)),
    );
    const result = await gate.toolPre({ ...call, decision: "allow" }, new AbortController().signal);
    expect(result.decision).toBe("deny");
    expect(s.connections.count).toBe(0);
    expect(ran).toEqual([
      expect.objectContaining({ handler: "http", outcome: "failed", reasonCode: "untrusted", attempts: 0 }),
    ]);
  });

  it("permission.request: re-trusted to another digest after the trust check, nothing is sent; the ask stays the human's", async () => {
    const s = await sink(status(204));
    const gated = withSecret("p", "permission.request", s.url);
    const g = grants(gated);
    const { gate, ran } = tools(
      gated,
      g.trust,
      changingInAuthorize(() => g.grant(gated, sha("other"))),
    );
    const answer = await gate.permissionRequest(
      { ...call, options: [{ id: "allow_once", label: "Allow once" }] },
      new AbortController().signal,
    );
    // Its failure decision: no answer from the hook, so the ask goes to the human as it was.
    expect(answer).toEqual({ decision: "continue" });
    expect(s.connections.count).toBe(0);
    expect(ran).toEqual([
      expect.objectContaining({ handler: "http", outcome: "failed", reasonCode: "untrusted", attempts: 0 }),
    ]);
  });

  it("without a synchronous trust read no http hook is posted", async () => {
    const s = await sink(status(204));
    const gated = hook("g", { event: "run.admit", http: { url: s.url } });
    const gate = gates([gated], ALLOWED, { trust: { check: trusted } });
    expect((await gate.decide(admit, "continue")).decision).toBe("block");
    expect(s.connections.count).toBe(0);
  });

  function gates(hooks: DeclaredHook[], allowedUrls: readonly string[], extra: { trust: HookTrustReader }): HookGates {
    return new HookGates({
      trust: extra.trust,
      scope: async () => ({ hooks, variables: variables(), allowedUrls, run: runContext }),
      writableRoots: async () => [],
      daemon: DAEMON,
      workspaceRoot: join(base, "workspace"),
      slots: hookProcessSlots(4),
      graceMs: 50,
    });
  }
});
