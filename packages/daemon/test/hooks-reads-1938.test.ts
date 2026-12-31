/**
 * #1938 (protocol 2.130-2.131): `hooks.list`, `hooks.get` and `hooks.changed` through the real
 * transport and guard, the `hook.ran` event withheld from older readers with their cursors kept,
 * and nothing with the flag off. Synthetic credentials, ids and programs only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { parseOrreryConfig, type OrreryConfig, type OrreryEventInput } from "@orrery/core";
import {
  HOOK_READ_METHODS,
  HOOKS_CHANGED,
  HooksGetResultSchema,
  HooksListResultSchema,
  PROTOCOL_VERSION,
  RunsEventsResultSchema,
} from "@orrery/protocol";
import { InMemoryHookJournal, hookJournalId, type HookTrustCheck } from "@orrery/store";
import { hooksModel, methodsFor, ReadModel, startDaemon, type HooksModel } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message: string } };

const workspace = { hostId: "local", cwd: "/work/hooks", repo: "hooks", branch: "main" };
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const CANARY = "secret-arg-canary";
function config(list?: object[]): OrreryConfig {
  return parseOrreryConfig({
    version: 3,
    workspace: { provider: "local", root: "/work/hooks" },
    hooks: {
      http: { allowedUrls: ["https://hooks.example.test/*"] },
      list: list ?? [
        {
          id: "notify",
          event: ["run.finished", "step.finished"],
          match: { workflow: "build-*" },
          command: { program: "/opt/hooks/notify.sh", args: [CANARY] },
          env: { TOKEN: "literal-env-canary" },
        },
        { id: "webhook", event: "run.started", http: { url: "https://hooks.example.test/in" }, enabled: false },
      ],
    },
  });
}

const RUN = "run-hooks";
const DELIVERY = "hd_01JFZ0000000000000000000AB";
const DAEMON_DELIVERY = "hd_01JFZ0000000000000000000AC";

async function setup(options: { hooks?: boolean; list?: object[] } = {}) {
  const { orchestrator: orc, stores } = emptyFixture();
  const append = (e: OrreryEventInput) => stores.events.append(e);
  await append({
    type: "run.created",
    runId: RUN,
    payload: { workflowId: "build-app", workflowVersion: "1", workspace, vars: {} },
  });
  await append({ type: "run.started", runId: RUN, payload: {} });
  await append({
    type: "hook.ran",
    runId: RUN,
    payload: {
      hookRef: "daemon/notify",
      hookId: "notify",
      event: "run.started",
      deliveryId: DELIVERY,
      handler: "command",
      outcome: "failed",
      reasonCode: "completion-unverified",
      attempts: 1,
    },
  });
  await append({ type: "run.completed", runId: RUN, payload: { outcome: "success" } });

  const journal = new InMemoryHookJournal();
  const journalId = hookJournalId("run", RUN);
  await journal.open(journalId, {
    deliveryId: DELIVERY,
    hook: { ref: "daemon/notify", id: "notify" },
    event: "run.started",
    cursor: { source: "run", key: RUN, seq: 1, index: 0 },
    runId: RUN,
  });
  await journal.start(journalId, DELIVERY, 1);
  await journal.settle(journalId, DELIVERY, 1, { state: "failed", reason: "completion-unverified" });
  // The daemon's own journal: no run, so a config reader may see its outcome.
  await journal.open(hookJournalId("daemon", "daemon"), {
    deliveryId: DAEMON_DELIVERY,
    hook: { ref: "daemon/webhook", id: "webhook" },
    event: "daemon.started",
    cursor: { source: "daemon", key: "daemon", seq: 1, index: 0 },
    lifecycle: { version: 1, name: "daemon.started", at: "2026-12-11T00:00:00.000Z", payload: {} },
  });

  const trust = {
    check: async (hook: { ref: string }): Promise<HookTrustCheck> =>
      hook.ref === "daemon/notify"
        ? { trusted: true, ref: hook.ref, trustHash: "sha256:x" }
        : { trusted: false, ref: hook.ref, reason: "untrusted" },
  };
  let model: HooksModel | undefined;

  const ownership = new OwnershipStore();
  ownership.record(RUN, "laptop");
  const credentials = new CredentialStore();
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["runs.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
    // Reads configuration, and no run: hook definitions yes, run activity no.
    configOnly: (
      await credentials.issue({
        principal: "config-reader",
        permissions: ["config.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
    configAll: (
      await credentials.issue({
        principal: "all-reader",
        permissions: ["config.read", "runs.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads: new ReadModel({ orchestrator: orc }),
    source: orc,
    ...(options.hooks === false
      ? {}
      : {
          hooksSource: {
            generation: () => ({ config: config(options.list), workflows: [] }),
            configDir: "/work/config",
            trust,
            journal,
            onModel: (m: HooksModel) => (model = m),
          },
        }),
    auth: {
      mode: "token",
      credentials,
      ownership,
      resolver: orchestratorResolver(orc),
      audit: new MemoryAuditSink(),
    },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const listen = async (token: string, params: Record<string, unknown> = {}) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const frames: { method: string; params: Record<string, unknown> }[] = [];
    let subscribed: (() => void) | undefined;
    socket.on("message", (bytes: Buffer) => {
      const frame = JSON.parse(bytes.toString("utf8")) as {
        kind: string;
        id?: number;
        method?: string;
        params?: Record<string, unknown>;
      };
      if (frame.kind === "response" && frame.id === 1) subscribed?.();
      if (frame.kind === "notification") frames.push({ method: frame.method!, params: frame.params! });
    });
    await new Promise<void>((resolve) => {
      subscribed = resolve;
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params }));
    });
    return frames;
  };
  return { call, listen, tokens, model: () => model };
}

const until = (ready: () => boolean) => vi.waitFor(() => expect(ready()).toBe(true), { timeout: 5000 });

describe("hooks.list and hooks.get (#1938, 2.130)", () => {
  it("show every field of a matcher so that a client can read the whole list", async () => {
    const { call, tokens } = await setup({
      list: [
        {
          id: "follow-ups",
          event: "prompt.pre",
          match: { followUp: true, node: ["write", "re*"] },
          command: { program: "/opt/hooks/notify.sh" },
        },
        { id: "firsts", event: "prompt.pre", match: { followUp: false }, command: { program: "/opt/hooks/notify.sh" } },
      ],
    });
    const { hooks } = HooksListResultSchema.parse((await call(tokens.owner, "hooks.list")).result);
    expect(hooks.map(({ match }) => match)).toEqual([
      { followUp: "true", node: ["write", "re*"] },
      { followUp: "false" },
    ]);
  });

  it("are listed in hello and answer views with trust and the last outcome, never a command", async () => {
    const { call, tokens } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...HOOK_READ_METHODS]));
    expect(hello.result!.protocol).toEqual({ major: 2, minor: PROTOCOL_VERSION.minor });

    const listed = await call(tokens.owner, "hooks.list");
    expect(listed.ok, JSON.stringify(listed.error)).toBe(true);
    const { hooks } = HooksListResultSchema.parse(listed.result);
    expect(hooks).toEqual([
      {
        hookRef: "daemon/notify",
        hookId: "notify",
        scope: "daemon",
        source: "daemon",
        events: ["run.finished", "step.finished"],
        match: { workflow: "build-*" },
        handler: "command",
        enabled: true,
        counted: true,
        trust: { state: "trusted" },
        lastOutcome: {
          deliveryId: DELIVERY,
          event: "run.started",
          state: "failed",
          reasonCode: "completion-unverified",
          attempts: 1,
          runId: RUN,
          at: expect.any(String),
        },
      },
      {
        hookRef: "daemon/webhook",
        hookId: "webhook",
        scope: "daemon",
        source: "daemon",
        events: ["run.started"],
        handler: "http",
        enabled: false,
        counted: true,
        trust: { state: "untrusted", reason: "untrusted" },
        lastOutcome: {
          deliveryId: DAEMON_DELIVERY,
          event: "daemon.started",
          state: "pending",
          attempts: 0,
          at: expect.any(String),
        },
      },
    ]);
    const text = JSON.stringify(listed.result);
    for (const leak of [CANARY, "literal-env-canary", "/opt/hooks", "hooks.example.test"])
      expect(text).not.toContain(leak);

    const filtered = HooksListResultSchema.parse(
      (await call(tokens.owner, "hooks.list", { event: "run.started" })).result,
    );
    expect(filtered.hooks.map((hook) => hook.hookRef)).toEqual(["daemon/webhook"]);
    const none = HooksListResultSchema.parse((await call(tokens.owner, "hooks.list", { scope: "workflow" })).result);
    expect(none.hooks).toEqual([]);

    const got = HooksGetResultSchema.parse(
      (await call(tokens.owner, "hooks.get", { hookRef: "daemon/notify" })).result,
    );
    expect(got.hook?.hookId).toBe("notify");
    const missing = HooksGetResultSchema.parse(
      (await call(tokens.owner, "hooks.get", { hookRef: "workflow/build-app/notify" })).result,
    );
    expect(missing.hook).toBeNull();
  });

  it("give a last outcome from a run only to a caller that may read that run", async () => {
    const { call, tokens } = await setup();
    const outcomes = async (token: string) => {
      const listed = await call(token, "hooks.list");
      expect(listed.ok, JSON.stringify(listed.error)).toBe(true);
      const { hooks } = HooksListResultSchema.parse(listed.result);
      const got = HooksGetResultSchema.parse((await call(token, "hooks.get", { hookRef: "daemon/notify" })).result);
      return {
        list: Object.fromEntries(hooks.map((hook) => [hook.hookRef, hook.lastOutcome?.deliveryId ?? null])),
        get: got.hook?.lastOutcome?.deliveryId ?? null,
        definitions: hooks.map((hook) => hook.hookRef),
        text: JSON.stringify([listed.result, got]),
      };
    };
    // config.read needs a whole-workspace scope, so the restricted reader is one without runs.read.
    for (const token of [tokens.configOnly]) {
      const seen = await outcomes(token);
      // Definitions stay visible; the run's delivery, its run id and its activity do not.
      expect(seen.definitions).toEqual(["daemon/notify", "daemon/webhook"]);
      expect(seen.list).toEqual({ "daemon/notify": null, "daemon/webhook": DAEMON_DELIVERY });
      expect(seen.get).toBeNull();
      expect(seen.text).not.toContain(RUN);
      expect(seen.text).not.toContain(DELIVERY);
    }
    for (const token of [tokens.configAll, tokens.owner]) {
      const seen = await outcomes(token);
      expect(seen.list).toEqual({ "daemon/notify": DELIVERY, "daemon/webhook": DAEMON_DELIVERY });
      expect(seen.get).toBe(DELIVERY);
    }
  });

  it("are answered by a --read-only daemon, which has no control model", () => {
    const hooks = hooksModel({
      generation: () => ({ config: config(), workflows: [] }),
      configDir: "/work/config",
      trust: { check: async (hook) => ({ trusted: false, ref: hook.ref, reason: "untrusted" }) },
    });
    const names = Object.keys(methodsFor({ orreryVersion: "test", capabilities: ["runs.read"], hooks }));
    expect(names).toEqual(expect.arrayContaining([...HOOK_READ_METHODS]));
    expect(names).not.toContain("runs.cancel");
  });

  it("need config.read: runs.read alone is AUTH_FORBIDDEN", async () => {
    const { call, tokens } = await setup();
    for (const method of HOOK_READ_METHODS) {
      const answer = await call(tokens.reader, method, method === "hooks.get" ? { hookRef: "daemon/notify" } : {});
      expect(answer).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    }
  });

  it("push hooks.changed to a store-wide subscriber holding config.read only", async () => {
    const { listen, tokens, model } = await setup();
    const owner = await listen(tokens.owner);
    const reader = await listen(tokens.reader);
    const run = await listen(tokens.owner, { runId: RUN });
    model()!.changed("2026-12-11T00:00:00.000Z");
    await until(() => owner.some((frame) => frame.method === HOOKS_CHANGED));
    expect(owner.find((frame) => frame.method === HOOKS_CHANGED)!.params).toEqual({
      subscriptionId: expect.any(String),
      at: "2026-12-11T00:00:00.000Z",
    });
    // Gated per recipient: a runs.read-only subscriber and a run-scoped stream hear nothing of it.
    expect(reader.some((frame) => frame.method === HOOKS_CHANGED)).toBe(false);
    expect(run.some((frame) => frame.method === HOOKS_CHANGED)).toBe(false);
  });

  it("are not in hello and answer as unknown methods with the flag off, or without a source", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const off = await setup();
    const hello = await off.call(off.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    for (const method of HOOK_READ_METHODS) expect(hello.result!.methods).not.toContain(method);
    const answer = await off.call(off.tokens.owner, "hooks.list");
    expect(answer).toMatchObject({ ok: false, error: { code: "PROTOCOL_METHOD" } });
    expect(off.model()).toBeUndefined();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const none = await setup({ hooks: false });
    expect(await none.call(none.tokens.owner, "hooks.get", { hookRef: "daemon/notify" })).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_METHOD" },
    });
  });
});

describe("hook.ran (#1938, 2.131)", () => {
  it("is withheld from a 2.77 reader, whose cursors are unaffected", async () => {
    const { call, tokens } = await setup();
    const page = async (protocol?: { major: number; minor: number }) =>
      RunsEventsResultSchema.parse(
        (await call(tokens.owner, "runs.events", { runId: RUN, ...(protocol ? { protocol } : {}) })).result,
      );
    const current = await page(PROTOCOL_VERSION);
    const old = await page({ major: 2, minor: 77 });
    const before = await page({ major: 2, minor: 130 });
    expect(current.events.map((e) => e.type)).toEqual(["run.created", "run.started", "hook.ran", "run.completed"]);
    expect(old.events.map((e) => e.type)).toEqual(["run.created", "run.started", "run.completed"]);
    expect(before.events.map((e) => e.type)).toEqual(old.events.map((e) => e.type));
    for (const p of [old, before]) {
      expect(p.events.map((e) => e.seq)).toEqual([0, 1, 3]);
      expect([p.nextCursor, p.lastSeq]).toEqual([current.nextCursor, current.lastSeq]);
    }
    // Paging on from the cursor past the withheld event loses nothing.
    const after = RunsEventsResultSchema.parse(
      (await call(tokens.owner, "runs.events", { runId: RUN, after: 1, protocol: { major: 2, minor: 77 } })).result,
    );
    expect(after.events.map((e) => e.seq)).toEqual([3]);
  });

  it("is not replayed to a 2.77 subscriber; the next event keeps its seq", async () => {
    const { listen, tokens } = await setup();
    const frames = await listen(tokens.owner, {
      runId: RUN,
      since: 0,
      methods: ["event.appended"],
      protocol: { major: 2, minor: 77 },
    });
    await until(() => frames.length >= 2);
    const seqs = frames.map((frame) => (frame.params.event as { seq: number; type: string }).seq);
    expect(seqs).toEqual([1, 3]);
    expect(frames.map((frame) => (frame.params.event as { type: string }).type)).not.toContain("hook.ran");
  });
});
