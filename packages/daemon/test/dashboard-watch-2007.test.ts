/**
 * #2007 on a running daemon: `dashboard.watch` on `/socket` and the `dashboard.invalidated`
 * frames a bearer connection receives. The flag decides whether either exists; a frame reaches
 * only a caller whose own reads show the run; revoking the credential closes the connection and
 * changing its grants ends the watch. The hub's own rules and timing are in
 * dashboard-invalidations-2007.test.ts, on a clock the test moves.
 */
import { mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import WebSocket from "ws";
import type { OrreryEventInput } from "@orrery/core";
import {
  DASHBOARD_INVALIDATED,
  DASHBOARD_WATCH_LIMITED,
  DASHBOARD_WATCH_METHOD,
  DashboardWatchLimitDetailsSchema,
  DashboardWatchResultSchema,
  parseDashboardInvalidated,
  PROTOCOL_VERSION,
  type DashboardInvalidatedParams,
} from "@orrery/protocol";
import { createDaemonIdentity } from "@orrery/daemon";
import { CredentialStore } from "../src/auth/index.js";
import { DASHBOARD_METHODS as BROWSER_METHODS } from "../src/dashboard/methods.js";
import { DASHBOARD_WATCH_LIMITS } from "../src/dashboard/invalidations.js";
import { harness, type Harness } from "./security-harness.js";

interface Frame {
  kind: string;
  id?: number;
  ok?: boolean;
  result?: unknown;
  error?: { code: string; message: string; details?: unknown };
  method?: string;
  params?: Record<string, unknown>;
}

class Client {
  readonly frames: Frame[] = [];
  readonly closed: Promise<number>;
  private nextId = 1;
  private waiters: (() => void)[] = [];

  constructor(readonly ws: WebSocket) {
    ws.on("message", (data: Buffer) => {
      this.frames.push(JSON.parse(data.toString("utf8")) as Frame);
      for (const wake of this.waiters.splice(0)) wake();
    });
    this.closed = new Promise((resolve) => ws.on("close", (code) => resolve(code)));
  }

  static open(url: string, token: string): Promise<Client> {
    const ws = new WebSocket(url, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    return new Promise((resolve, reject) => {
      ws.on("open", () => resolve(new Client(ws)));
      ws.on("unexpected-response", (_req, res) => reject(new Error(`refused: ${res.statusCode}`)));
      ws.on("error", reject);
    });
  }

  async call(method: string, params: unknown = {}): Promise<Frame> {
    const id = this.nextId++;
    this.ws.send(JSON.stringify({ kind: "request", id, method, params }));
    for (;;) {
      const found = this.frames.find((frame) => frame.kind === "response" && frame.id === id);
      if (found) return found;
      await new Promise<void>((resolve) => this.waiters.push(resolve));
    }
  }

  /** Every invalidation received so far, as the contract's decoder reads it. */
  invalidations(): DashboardInvalidatedParams[] {
    return this.frames
      .filter((frame) => frame.kind === "notification" && frame.method === DASHBOARD_INVALIDATED)
      .map((frame) => {
        const decoded = parseDashboardInvalidated(frame.params);
        if (!decoded.ok) throw new Error(`an invalidation did not decode: ${decoded.reason}`);
        // Nothing beside the contract's members was on the wire.
        expect(frame.params).toEqual(decoded.value);
        return decoded.value;
      });
  }

  async waitFor(predicate: (params: DashboardInvalidatedParams) => boolean): Promise<DashboardInvalidatedParams> {
    for (;;) {
      const found = this.invalidations().find(predicate);
      if (found) return found;
      await new Promise<void>((resolve) => this.waiters.push(resolve));
    }
  }
}

const IDENTITY = "11111111-1111-4111-8111-111111111111";
const flag = (on: boolean) => vi.stubEnv("ORRERY_EXPERIMENTAL", on ? "daemon-dashboard" : "");

let h: Harness;
const clients: Client[] = [];
const dirs: string[] = [];
afterEach(async () => {
  for (const client of clients.splice(0)) client.ws.close();
  await h?.close();
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

/** A token daemon that knows its identity, so the facade is mounted when the flag is on. */
const start = async (extra: Parameters<typeof harness>[0] = {}) =>
  (h = await harness(extra, undefined, { identity: createDaemonIdentity(IDENTITY) }));

async function connect(token: string): Promise<Client> {
  const client = await Client.open(h.daemon.socketUrl!, token);
  clients.push(client);
  return client;
}

async function watching(token: string): Promise<Client> {
  const client = await connect(token);
  expect((await client.call(DASHBOARD_WATCH_METHOD)).ok).toBe(true);
  return client;
}

const methodsOf = async (token: string) =>
  ((await h.rpc(token, "hello", { client: "test", protocol: PROTOCOL_VERSION })).body.result as { methods: string[] })
    .methods;

const paused = (runId: string): OrreryEventInput => ({ type: "run.paused", runId, payload: { reason: "manual" } });
const scheduled = (runId: string, stepRunId: string): OrreryEventInput => ({
  type: "step.scheduled",
  runId,
  payload: { stepRunId, nodeId: "n", nodeType: "agent", attempt: 1 },
});

describe("the flag decides whether the watch and its notification exist", () => {
  it("flag off: the method is not listed or answered, and no connection is ever sent the notification", async () => {
    flag(false);
    await start();
    expect(await methodsOf(h.tokens.owner)).not.toContain(DASHBOARD_WATCH_METHOD);
    expect((await h.rpc(h.tokens.owner, DASHBOARD_WATCH_METHOD)).body).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_METHOD" },
    });
    const owner = await connect(h.tokens.owner);
    expect(await owner.call(DASHBOARD_WATCH_METHOD)).toMatchObject({ ok: false, error: { code: "PROTOCOL_METHOD" } });
    // A subscription to everything, naming the notification too, hears the run and never this.
    expect((await owner.call("subscribe", { methods: [] })).ok).toBe(true);
    expect((await owner.call("subscribe", { methods: [DASHBOARD_INVALIDATED] })).ok).toBe(true);
    await h.append(paused(h.runs.alice));
    await h.append(scheduled(h.runs.alice, "after"));
    for (;;) {
      if (owner.frames.some((frame) => JSON.stringify(frame).includes('"after"'))) break;
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
    expect(owner.frames.filter((frame) => frame.method === DASHBOARD_INVALIDATED)).toEqual([]);
  });

  it("flag on, but no facade (a daemon without an identity): not listed, not answered", async () => {
    flag(true);
    h = await harness();
    expect(await methodsOf(h.tokens.owner)).not.toContain(DASHBOARD_WATCH_METHOD);
    const owner = await connect(h.tokens.owner);
    expect(await owner.call(DASHBOARD_WATCH_METHOD)).toMatchObject({ ok: false, error: { code: "PROTOCOL_METHOD" } });
  });

  it("flag on: listed for every caller, answered on the socket, and refused over /rpc with the reason", async () => {
    flag(true);
    await start();
    for (const token of [h.tokens.owner, h.tokens.viewer, h.tokens.alice, h.tokens.narrow])
      expect(await methodsOf(token)).toContain(DASHBOARD_WATCH_METHOD);
    // HTTP has nowhere to push to.
    expect((await h.rpc(h.tokens.owner, DASHBOARD_WATCH_METHOD)).body).toMatchObject({
      ok: false,
      error: { code: "NOT_SUPPORTED" },
    });
    const owner = await connect(h.tokens.owner);
    const answer = await owner.call(DASHBOARD_WATCH_METHOD);
    expect(answer.ok).toBe(true);
    expect(DashboardWatchResultSchema.parse(answer.result)).toEqual({
      collections: ["overview", "runs", "attention", "agents", "session"],
      intervalMs: 1000,
    });
    expect(await owner.call(DASHBOARD_WATCH_METHOD, { runId: h.runs.alice })).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_MESSAGE" },
    });
  });

  it("keeps the watch off the browser's allowlist: a session cannot watch through the rpc route", () => {
    const methods: readonly string[] = BROWSER_METHODS;
    for (const method of [DASHBOARD_WATCH_METHOD, "subscribe", "unsubscribe"]) expect(methods).not.toContain(method);
  });
});

describe("who is told", () => {
  it("sends a run's status change once to each caller that can see the run, and to no other", async () => {
    flag(true);
    await start();
    const alice = await watching(h.tokens.alice);
    const bob = await watching(h.tokens.bob);
    const owner = await watching(h.tokens.owner);
    const viewer = await watching(h.tokens.viewer);
    const narrow = await watching(h.tokens.narrow);

    const seq = await h.append(paused(h.runs.alice));
    const expected = [
      { collection: "runs", runId: h.runs.alice, seq, reason: "changed" },
      { collection: "attention", runId: h.runs.alice, seq, reason: "changed" },
      { collection: "overview", reason: "changed" },
    ];
    for (const client of [alice, owner, viewer]) {
      await client.waitFor((params) => params.collection === "overview");
      expect(client.invalidations()).toEqual(expected);
    }

    // bob's own run moves next. By the time he hears of it, anything of alice's would have
    // arrived first: he was sent nothing of it, not her run and not an overview it moved.
    const bobs = await h.append(paused(h.runs.bob));
    await bob.waitFor((params) => params.collection === "overview");
    expect(bob.invalidations()).toEqual([
      { collection: "runs", runId: h.runs.bob, seq: bobs, reason: "changed" },
      { collection: "attention", runId: h.runs.bob, seq: bobs, reason: "changed" },
      { collection: "overview", reason: "changed" },
    ]);
    // A caller scoped to runs it started was told of neither.
    expect(narrow.invalidations()).toEqual([]);
    expect(JSON.stringify(alice.frames)).not.toContain(h.runs.bob);
  });

  it("starts one watch a connection: asking twice sends each change once", async () => {
    flag(true);
    await start();
    const owner = await watching(h.tokens.owner);
    expect((await owner.call(DASHBOARD_WATCH_METHOD)).ok).toBe(true);
    await h.append(paused(h.runs.alice));
    await owner.waitFor((params) => params.collection === "overview");
    expect(owner.invalidations().filter((params) => params.collection === "runs")).toHaveLength(1);
  });

  it("announces a gate being answered, and carries nothing of the gate or the answer", async () => {
    flag(true);
    await start();
    const owner = await watching(h.tokens.owner);
    const bob = await watching(h.tokens.bob);
    const answered = await h.rpc(h.tokens.alice, "inputs.answer", { requestId: h.gates.alice, optionId: "ship" });
    expect(answered.body.ok).toBe(true);
    // The answer is announced at once; the steps and the run's end that follow it inside the
    // same second arrive together when the interval ends.
    await owner.waitFor((params) => params.collection === "attention" && params.runId === h.runs.alice);
    const run = await owner.waitFor((params) => params.collection === "runs" && params.runId === h.runs.alice);
    const last = (await h.stores.events.read(h.runs.alice)).at(-1)!.seq;
    expect(run).toEqual({ collection: "runs", runId: h.runs.alice, seq: last, reason: "changed" });
    const sent = JSON.stringify(owner.frames.filter((frame) => frame.method === DASHBOARD_INVALIDATED));
    for (const word of ["Ship it?", "ship", "hold", "completed", "success", h.gates.alice])
      expect(sent).not.toContain(word);
    expect(bob.invalidations()).toEqual([]);
  });
});

describe("the credential behind a watch", () => {
  it("closes the connection within the revalidation interval once the credential is revoked", async () => {
    flag(true);
    await start({ revalidateMs: 20 });
    const alice = await watching(h.tokens.alice);
    const began = Date.now();
    await h.credentials.revoke(h.ids.alice);
    // No event is needed: the idle connection is re-checked on the interval.
    expect(await alice.closed).toBe(4401);
    expect(Date.now() - began).toBeLessThan(2000);
    await h.append(paused(h.runs.alice));
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(alice.invalidations()).toEqual([]);
    expect(h.audit.records.find((record) => record.event === "connection.closed")).toMatchObject({
      actor: { principal: "alice" },
      reason: "revoked",
    });
  });

  it("sends nothing of a change that lands after the revocation, before the interval notices", async () => {
    flag(true);
    await start({ revalidateMs: 60_000 });
    const alice = await watching(h.tokens.alice);
    await h.credentials.revoke(h.ids.alice);
    await h.append(paused(h.runs.alice));
    // The frame's own check of the credential closes the connection.
    expect(await alice.closed).toBe(4401);
    expect(alice.invalidations()).toEqual([]);
  });

  it("ends the watch with one session invalidation when the grant is narrowed, and a new watch runs under the new grant", async () => {
    flag(true);
    const dir = await mkdtemp(join(tmpdir(), "orrery-watch-"));
    dirs.push(dir);
    const file = join(dir, "credentials.json");
    const credentials = new CredentialStore({ file });
    await start({ credentials });
    const issued = await credentials.issue({ principal: "narrowed", preset: "viewer" });
    const client = await watching(issued.token);
    await h.append(paused(h.runs.alice));
    await client.waitFor((params) => params.collection === "overview");
    const before = client.invalidations().length;

    const stored = JSON.parse(await readFile(file, "utf8")) as { credentials: { id: string; permissions: string[] }[] };
    const record = stored.credentials.find((entry) => entry.id === issued.credential.id)!;
    record.permissions = record.permissions.filter((permission) => permission !== "runs.read");
    await writeFile(`${file}.tmp`, JSON.stringify(stored));
    await rename(`${file}.tmp`, file);

    await h.append(paused(h.runs.bob));
    const ended = await client.waitFor((params) => params.collection === "session");
    expect(ended).toEqual({ collection: "session", reason: "grant-changed" });
    expect(client.invalidations()).toHaveLength(before + 1);
    expect(JSON.stringify(client.invalidations())).not.toContain(h.runs.bob);

    // The connection is still good; the caller watches again, now without `runs.read`.
    expect((await client.call(DASHBOARD_WATCH_METHOD)).ok).toBe(true);
    await h.append(scheduled(h.runs.bob, "later"));
    const owner = await watching(h.tokens.owner);
    await h.append(scheduled(h.runs.alice, "sentinel"));
    await owner.waitFor((params) => params.collection === "runs" && params.runId === h.runs.alice);
    expect(client.invalidations()).toHaveLength(before + 1);
  });
});

describe("an idle watch", () => {
  it("ends on the revalidation interval when its grant changes, with no run changing", async () => {
    flag(true);
    const dir = await mkdtemp(join(tmpdir(), "orrery-watch-"));
    dirs.push(dir);
    const file = join(dir, "credentials.json");
    const credentials = new CredentialStore({ file });
    await start({ credentials, revalidateMs: 20 });
    const issued = await credentials.issue({ principal: "narrowed", preset: "viewer" });
    const client = await watching(issued.token);
    const stored = JSON.parse(await readFile(file, "utf8")) as { credentials: { id: string; permissions: string[] }[] };
    const record = stored.credentials.find((entry) => entry.id === issued.credential.id)!;
    record.permissions = record.permissions.filter((permission) => permission !== "agents.read");
    // Replaced whole, as the daemon writes it: an in-place rewrite can be read half-written on the
    // 20 ms revalidation tick, which refuses the credential and closes the socket instead.
    await writeFile(`${file}.tmp`, JSON.stringify(stored));
    await rename(`${file}.tmp`, file);
    expect(await client.waitFor((params) => params.collection === "session")).toEqual({
      collection: "session",
      reason: "grant-changed",
    });
    expect(client.invalidations()).toHaveLength(1);
  });
});

describe("how many may watch", () => {
  it("refuses one credential's watch past its limit with a retryable refusal, and frees a place on close", async () => {
    flag(true);
    await start();
    const held: Client[] = [];
    for (let index = 0; index < DASHBOARD_WATCH_LIMITS.maxPerCredential; index += 1)
      held.push(await watching(h.tokens.viewer));
    const extra = await connect(h.tokens.viewer);
    const refused = await extra.call(DASHBOARD_WATCH_METHOD);
    expect(refused).toMatchObject({ ok: false, error: { code: DASHBOARD_WATCH_LIMITED } });
    expect(DashboardWatchLimitDetailsSchema.parse(refused.error!.details)).toEqual({
      retryable: true,
      limit: "credential",
    });
    // Another credential is not affected.
    await watching(h.tokens.owner);
    held[0]!.ws.close();
    await held[0]!.closed;
    for (;;) {
      if ((await extra.call(DASHBOARD_WATCH_METHOD)).ok) break;
      await new Promise((resolve) => setTimeout(resolve, 5));
    }
  });
});
