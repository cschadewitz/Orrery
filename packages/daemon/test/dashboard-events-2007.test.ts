/**
 * #2007: `GET /dashboard/api/events` on a running daemon, on each listener that carries the
 * dashboard. The loopback listener, and the tailnet ingress as `tailscale serve` reaches it: a
 * Unix socket, `Host: localhost`, the forwarded headers, and nothing buffered in between.
 *
 * A browser session hears `dashboard.invalidated` and nothing else. The stream passes the same
 * gate and guard as every other data route, ends with its session, its credential or its grants,
 * and a fifth one on a session is refused. What a stream is, on a clock the test moves, is in
 * dashboard-event-streams-2007.test.ts.
 */
import { request, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import { chmod, mkdtemp, readFile, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import WebSocket from "ws";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { OrreryEventInput } from "@orrery/core";
import {
  DASHBOARD_EVENTS_PATH,
  DASHBOARD_INVALIDATED,
  DashboardWatchLimitDetailsSchema,
  parseDashboardInvalidated,
  type DashboardInvalidatedParams,
} from "@orrery/protocol";
import { createDaemonIdentity } from "@orrery/daemon";
import { CredentialStore } from "../src/auth/index.js";
import { harness, type Harness } from "./security-harness.js";
import { DASHBOARD_SESSION_COLLECTIONS } from "../src/dashboard/methods.js";

const linux = process.platform === "linux";
const INGRESS_ORIGIN = "https://daemon.example.ts.net";
const SHELL = '<!doctype html><html lang="en"><head><title>Orrery dashboard</title></head><body></body></html>\n';
const assets = {
  get: (path: string) =>
    path === "index.html"
      ? { bytes: Buffer.from(SHELL), contentType: "text/html; charset=utf-8", hash: "y" }
      : undefined,
};

type Target = { listener: "main"; url: string } | { listener: "tailnet-ingress"; socketPath: string };

/** What a same-origin page on `target` sends with a data request. */
function pageHeaders(target: Target): Record<string, string> {
  const own =
    target.listener === "main"
      ? { origin: target.url }
      : {
          origin: INGRESS_ORIGIN,
          // What `tailscale serve` adds in front of a Unix socket backend (it sends `Host: localhost`).
          "x-forwarded-proto": "https",
          "x-forwarded-host": new URL(INGRESS_ORIGIN).host,
          "x-forwarded-for": "100.64.0.7",
        };
  return { ...own, "x-orrery-dashboard": "1", "content-type": "application/json", "sec-fetch-site": "same-origin" };
}

interface Reply {
  status: number;
  headers: IncomingHttpHeaders;
  text: string;
  json: { ok?: boolean; error?: { code: string; details?: unknown }; [key: string]: unknown } | undefined;
}
/** Every response head any test here received: none may carry a CORS header. */
const heads: IncomingHttpHeaders[] = [];

function open(
  target: Target,
  path: string,
  init: { method?: string; headers?: Record<string, string>; body?: string },
  done: (res: IncomingMessage) => void,
  fail: (error: Error) => void,
) {
  const options = { method: init.method ?? "GET", headers: init.headers ?? pageHeaders(target) };
  const req =
    target.listener === "main"
      ? request(new URL(path, target.url), options, done)
      : request({ socketPath: target.socketPath, path, ...options }, done);
  req.on("error", fail);
  req.end(init.body);
  return req;
}

function send(
  target: Target,
  path: string,
  init: { method?: string; headers?: Record<string, string>; body?: string } = {},
): Promise<Reply> {
  return new Promise((resolve, reject) => {
    open(
      target,
      path,
      init,
      (res) => {
        heads.push(res.headers);
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          let json: Reply["json"];
          try {
            json = text ? (JSON.parse(text) as Reply["json"]) : undefined;
          } catch {
            json = undefined;
          }
          resolve({ status: res.statusCode ?? 0, headers: res.headers, text, json });
        });
      },
      reject,
    );
  });
}

/** An open event stream, read as it arrives. */
class Stream {
  /** Each socket read, in order. A read may hold several frames or part of one. */
  readonly chunks: string[] = [];
  readonly ended: Promise<void>;
  private waiters: (() => void)[] = [];
  private over = false;

  constructor(
    readonly status: number,
    readonly headers: IncomingHttpHeaders,
    private readonly res: IncomingMessage,
  ) {
    res.setEncoding("utf8");
    res.on("data", (chunk: string) => {
      this.chunks.push(chunk);
      this.wake();
    });
    this.ended = new Promise((resolve) => {
      const finish = () => {
        this.over = true;
        this.wake();
        resolve();
      };
      res.on("end", finish);
      res.on("close", finish);
    });
  }

  private wake(): void {
    for (const waiter of this.waiters.splice(0)) waiter();
  }

  get text(): string {
    return this.chunks.join("");
  }

  /** The text of the frames received whole so far: a frame still arriving is left out. */
  get frames(): string {
    const text = this.text;
    const end = text.lastIndexOf("\n\n");
    return end < 0 ? "" : text.slice(0, end + 2);
  }

  /** The invalidations received whole so far, as a page decodes them across reads. */
  events(): DashboardInvalidatedParams[] {
    const out: DashboardInvalidatedParams[] = [];
    for (const block of this.frames.split("\n\n")) {
      if (!block.trim() || block.startsWith(":")) continue;
      const lines = block.split("\n");
      expect(lines).toHaveLength(2);
      expect(lines[0]).toBe(`event: ${DASHBOARD_INVALIDATED}`);
      expect(lines[1]!.startsWith("data: ")).toBe(true);
      const raw = JSON.parse(lines[1]!.slice(6)) as unknown;
      const decoded = parseDashboardInvalidated(raw);
      if (!decoded.ok) throw new Error(`an event did not decode: ${decoded.reason}`);
      // Nothing beside the contract's members was on the wire.
      expect(raw).toEqual(decoded.value);
      out.push(decoded.value);
    }
    return out;
  }

  async waitFor(predicate: (params: DashboardInvalidatedParams) => boolean): Promise<DashboardInvalidatedParams> {
    for (;;) {
      const found = this.events().find(predicate);
      if (found) return found;
      if (this.over) throw new Error("the stream ended before the event arrived");
      await new Promise<void>((resolve) => this.waiters.push(resolve));
    }
  }

  async opened(): Promise<this> {
    while (!this.frames.startsWith(": open\n\n") && !this.over) await new Promise<void>((r) => this.waiters.push(r));
    return this;
  }

  destroy(): void {
    this.res.destroy();
  }
}

const streams: Stream[] = [];

/** `GET` the events route. A stream when the daemon opened one; otherwise its whole reply. */
function events(target: Target, cookie: string | undefined, headers?: Record<string, string>): Promise<Stream | Reply> {
  return new Promise((resolve, reject) => {
    open(
      target,
      DASHBOARD_EVENTS_PATH,
      { headers: { ...pageHeaders(target), ...(cookie ? { cookie } : {}), ...headers } },
      (res) => {
        heads.push(res.headers);
        if (res.statusCode === 200) {
          const stream = new Stream(200, res.headers, res);
          streams.push(stream);
          return resolve(stream);
        }
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () => {
          const text = Buffer.concat(chunks).toString("utf8");
          let json: Reply["json"];
          try {
            json = JSON.parse(text) as Reply["json"];
          } catch {
            json = undefined;
          }
          resolve({ status: res.statusCode ?? 0, headers: res.headers, text, json });
        });
      },
      reject,
    );
  });
}

async function stream(target: Target, cookie: string): Promise<Stream> {
  const opened = await events(target, cookie);
  if (!(opened instanceof Stream)) throw new Error(`no stream: ${opened.status} ${opened.text}`);
  return opened.opened();
}

async function signIn(target: Target, credential: string): Promise<string> {
  const reply = await send(target, "/dashboard/api/session", {
    method: "POST",
    headers: pageHeaders(target),
    body: JSON.stringify({ credential }),
  });
  expect(reply.status).toBe(200);
  return (reply.headers["set-cookie"]?.[0] ?? "").split(";")[0]!;
}

const paused = (runId: string): OrreryEventInput => ({ type: "run.paused", runId, payload: { reason: "manual" } });

let h: Harness;
let dir: string;
let targets: Target[];
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "orrery-dash-2007-"));
  await chmod(dir, 0o700);
});
afterEach(async () => {
  for (const one of streams.splice(0)) one.destroy();
  await h?.close();
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});
afterAll(() => {
  for (const head of heads) expect(Object.keys(head).filter((name) => name.startsWith("access-control-"))).toEqual([]);
});

/** A daemon carrying the dashboard on loopback and, on Linux, on the tailnet ingress socket. */
async function start(options: { flag?: boolean; identity?: boolean; credentials?: CredentialStore } = {}) {
  vi.stubEnv("ORRERY_EXPERIMENTAL", options.flag === false ? "" : "daemon-dashboard");
  h = await harness(
    { revalidateMs: 20, ...(options.credentials ? { credentials: options.credentials } : {}) },
    undefined,
    {
      ...(options.identity === false ? {} : { identity: createDaemonIdentity("22222222-2222-4222-8222-222222222222") }),
      dashboard: {
        assets,
        listeners: linux ? ["main", "tailnet-ingress"] : ["main"],
        ingressOrigin: INGRESS_ORIGIN,
      },
      ...(linux ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
    },
  );
  const main: Target = { listener: "main", url: h.daemon.url };
  targets = [main, ...(linux ? [{ listener: "tailnet-ingress", socketPath: h.daemon.ingressSocket! } as const] : [])];
  return main;
}

describe("the event stream on each listener", () => {
  it("opens for a session, unbuffered, and delivers a change while the response is still open", async () => {
    await start();
    for (const target of targets) {
      const cookie = await signIn(target, h.tokens.owner);
      const opened = await stream(target, cookie);
      expect(opened.headers["content-type"]).toBe("text/event-stream; charset=utf-8");
      // Nothing on the way may hold an event back, rewrite it or keep it.
      expect(opened.headers["cache-control"]).toBe("no-store, no-transform");
      expect(opened.headers["x-accel-buffering"]).toBe("no");
      expect(opened.headers["content-length"]).toBeUndefined();
      expect(opened.headers["content-encoding"]).toBeUndefined();
      expect(opened.headers["transfer-encoding"]).toBe("chunked");
      // The dashboard's policy headers, as on every response under /dashboard/.
      expect(opened.headers["content-security-policy"]).toContain("default-src 'none'");
      expect(opened.headers["x-content-type-options"]).toBe("nosniff");
      expect(opened.headers["set-cookie"]).toBeUndefined();
      // The opening comment arrived before anything changed, and nothing else with it.
      expect(opened.text).toBe(": open\n\n");
      expect(opened.events()).toEqual([]);

      const seq = await h.append(paused(h.runs.alice));
      await opened.waitFor((params) => params.collection === "overview");
      await opened.waitFor((params) => params.collection === "attention");
      // The collections a session can reread (#2009): the overview, and the run by its id and
      // position in `runs` and `attention`.
      expect(opened.events()).toEqual(
        expect.arrayContaining([
          { collection: "overview", reason: "changed" },
          { collection: "runs", runId: h.runs.alice, seq, reason: "changed" },
          { collection: "attention", runId: h.runs.alice, seq, reason: "changed" },
        ]),
      );
      for (const params of opened.events()) expect(DASHBOARD_SESSION_COLLECTIONS).toContain(params.collection);
      // Unbuffered: the change's events reached the page while the response was still open and
      // before any later change was made. Frames are parsed across reads, so this does not depend
      // on how the socket split them.
      expect(opened.frames).toMatch(/^: open\n\n(event: dashboard\.invalidated\ndata: [^\n]+\n\n)+$/);
      const first = opened.events().length;
      const later = await h.append(paused(h.runs.alice));
      await opened.waitFor((params) => params.collection === "runs" && params.seq === later);
      expect(opened.events().length).toBeGreaterThan(first);
      opened.destroy();
      // The next listener's run change must not be held back by this one's interval.
      await new Promise((resolve) => setTimeout(resolve, 1100));
    }
  });

  it("tells a session of a run it can see, and nothing of one it cannot", async () => {
    const main = await start();
    const alice = await stream(main, await signIn(main, h.tokens.alice));
    const bob = await stream(main, await signIn(main, h.tokens.bob));
    await h.append(paused(h.runs.alice));
    await alice.waitFor((params) => params.collection === "overview");
    // Alice's run moved Alice's overview and nothing of Bob's.
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(bob.events()).toEqual([]);
    await h.append(paused(h.runs.bob));
    await bob.waitFor((params) => params.collection === "overview");
    await new Promise((resolve) => setTimeout(resolve, 1300));
    // Each names its own run and the overview, and nothing of the other's run.
    expect(alice.text).toContain(h.runs.alice);
    expect(bob.text).toContain(h.runs.bob);
    expect(alice.text).not.toContain(h.runs.bob);
    expect(bob.text).not.toContain(h.runs.alice);
    for (const one of [alice, bob]) {
      expect(one.events().some((params) => params.collection === "overview")).toBe(true);
      for (const params of one.events()) expect(DASHBOARD_SESSION_COLLECTIONS).toContain(params.collection);
    }
  });

  it("names what the rpc allowlist reads, as the same credential's socket watch does, and never `fleet`", async () => {
    const main = await start();
    const page = await stream(main, await signIn(main, h.tokens.owner));
    const ws = new WebSocket(`${main.url.replace("http", "ws")}/socket`, {
      headers: { authorization: `Bearer ${h.tokens.owner}` },
    });
    const heard: DashboardInvalidatedParams[] = [];
    const watching = new Promise<void>((resolve, reject) => {
      ws.on("error", reject);
      ws.on("message", (data: unknown) => {
        const message = JSON.parse(String(data)) as { kind: string; method?: string; params?: unknown };
        if (message.kind === "response") return resolve();
        if (message.method !== DASHBOARD_INVALIDATED) return;
        const decoded = parseDashboardInvalidated(message.params);
        if (decoded.ok) heard.push(decoded.value);
      });
      ws.on("open", () => ws.send(JSON.stringify({ kind: "request", id: 1, method: "dashboard.watch", params: {} })));
    });
    try {
      await watching;
      const seq = await h.append(paused(h.runs.alice));
      await h.append({
        type: "step.scheduled",
        runId: h.runs.bob,
        payload: { stepRunId: "s", nodeId: "n", nodeType: "agent", attempt: 1 },
      });
      await page.waitFor((params) => params.collection === "overview");
      await new Promise((resolve) => setTimeout(resolve, 1300));
      // The socket, which reaches every read: the lists, by run, and the whole collections.
      expect(heard).toContainEqual({ collection: "runs", runId: h.runs.alice, seq, reason: "changed" });
      expect(heard).toContainEqual({ collection: "attention", runId: h.runs.alice, seq, reason: "changed" });
      expect(heard.some((params) => params.collection === "agents")).toBe(true);
      // The page, which now reads runs, a run, attention and agents too (#2009): the same names.
      const events = page.events();
      expect(events).toContainEqual({ collection: "runs", runId: h.runs.alice, seq, reason: "changed" });
      expect(events).toContainEqual({ collection: "attention", runId: h.runs.alice, seq, reason: "changed" });
      expect(events.some((params) => params.collection === "agents")).toBe(true);
      expect(events.some((params) => params.collection === "overview")).toBe(true);
      for (const params of events) expect(DASHBOARD_SESSION_COLLECTIONS).toContain(params.collection);
      expect(page.text).not.toContain("fleet");
    } finally {
      ws.terminate();
    }
  });

  it("replays nothing: a stream opened after a change starts empty", async () => {
    const main = await start();
    const cookie = await signIn(main, h.tokens.owner);
    const first = await stream(main, cookie);
    await h.append(paused(h.runs.alice));
    await first.waitFor((params) => params.collection === "overview");
    const late = await stream(main, cookie);
    await new Promise((resolve) => setTimeout(resolve, 1200));
    expect(late.events()).toEqual([]);
  });
});

describe("the route's gate and guard", () => {
  it("needs a session: no cookie, an unknown cookie and a bearer credential are all refused", async () => {
    await start();
    for (const target of targets) {
      const none = (await events(target, undefined)) as Reply;
      expect([none.status, none.json?.error?.code]).toEqual([401, "AUTH_REQUIRED"]);
      const unknown = (await events(
        target,
        `${target.listener === "main" ? "orrery-dash" : "__Host-orrery-dash"}=${"A".repeat(43)}`,
      )) as Reply;
      expect([unknown.status, unknown.json?.error?.code]).toEqual([401, "AUTH_INVALID"]);
      // A credential is no session here: the route reads the cookie and nothing else.
      const bearer = (await events(target, undefined, { authorization: `Bearer ${h.tokens.owner}` })) as Reply;
      expect(bearer.status).toBe(401);
      expect(none.headers["content-type"]).toBe("application/json");
    }
  });

  it("keeps the cross-site checks: the custom header, the Origin, Sec-Fetch-Site and the ingress Host", async () => {
    await start();
    for (const target of targets) {
      const cookie = await signIn(target, h.tokens.owner);
      const without = (name: string) => {
        const headers = { ...pageHeaders(target), cookie };
        delete (headers as Record<string, string>)[name];
        return headers;
      };
      const refused = async (headers: Record<string, string>) => {
        const reply = await new Promise<Reply>((resolve, reject) =>
          open(
            target,
            DASHBOARD_EVENTS_PATH,
            { headers },
            (res) => {
              heads.push(res.headers);
              res.resume();
              res.on("end", () =>
                resolve({ status: res.statusCode ?? 0, headers: res.headers, text: "", json: undefined }),
              );
            },
            reject,
          ),
        );
        return reply.status;
      };
      // What an `EventSource` cannot send, so another site cannot open a stream with the cookie.
      expect(await refused(without("x-orrery-dashboard"))).toBe(403);
      expect(await refused({ ...pageHeaders(target), cookie, origin: "https://evil.example" })).toBe(403);
      expect(await refused({ ...pageHeaders(target), cookie, "sec-fetch-site": "cross-site" })).toBe(403);
      if (target.listener === "tailnet-ingress") {
        expect(await refused({ ...pageHeaders(target), cookie, "x-forwarded-host": "other.example.ts.net" })).toBe(403);
        expect(await refused(without("x-forwarded-proto"))).not.toBe(200);
        expect(await refused({ ...pageHeaders(target), cookie, "tailscale-funnel-request": "?1" })).not.toBe(200);
      }
      // A session made on one listener is none on the other.
      for (const other of targets.filter((candidate) => candidate !== target)) {
        const name = other.listener === "main" ? "orrery-dash" : "__Host-orrery-dash";
        const crossed = (await events(other, `${name}=${cookie.split("=")[1]}`)) as Reply;
        expect(crossed.status).toBe(401);
      }
      expect(h.audit.records.some((record) => record.event === "authn.denied")).toBe(true);
    }
  });

  it("answers only GET, and only where the read facade is mounted", async () => {
    const main = await start();
    const cookie = await signIn(main, h.tokens.owner);
    for (const method of ["POST", "PUT", "DELETE"]) {
      const reply = await send(main, DASHBOARD_EVENTS_PATH, {
        method,
        headers: { ...pageHeaders(main), cookie },
      });
      expect(reply.status, method).toBe(404);
    }
    await h.close();
    // A daemon that does not know its identity mounts no facade, so it has nothing to announce.
    const bare = await start({ identity: false });
    const session = await signIn(bare, h.tokens.owner);
    expect(((await events(bare, session)) as Reply).status).toBe(404);
  });

  it("flag off: the path is not a route", async () => {
    const main = await start({ flag: false });
    const reply = (await events(main, undefined)) as Reply;
    expect(reply.status).toBe(404);
  });

  it("leaves the raw subscribe stream unreachable from a cookie session", async () => {
    const main = await start();
    const cookie = await signIn(main, h.tokens.owner);
    for (const method of ["subscribe", "unsubscribe", "dashboard.watch"]) {
      const reply = await send(main, "/dashboard/api/rpc", {
        method: "POST",
        headers: { ...pageHeaders(main), cookie },
        body: JSON.stringify({ kind: "request", id: 1, method, params: {} }),
      });
      expect(reply.json, method).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    }
    // The socket never reads the cookie: the owner's session is nobody there.
    const refused = await new Promise<number>((resolve, reject) => {
      const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers: { cookie } });
      ws.on("unexpected-response", (_req, res) => resolve(res.statusCode ?? 0));
      ws.on("open", () => reject(new Error("a cookie opened the socket")));
      ws.on("error", () => undefined);
    });
    expect(refused).toBe(401);
    // And the events path is no upgrade either.
    const upgraded = await new Promise<string>((resolve) => {
      const ws = new WebSocket(`${main.url.replace("http", "ws")}${DASHBOARD_EVENTS_PATH}`, ["orrery.v1"], {
        headers: { cookie, origin: main.url, "x-orrery-dashboard": "1" },
      });
      ws.on("open", () => resolve("open"));
      ws.on("unexpected-response", () => resolve("refused"));
      ws.on("error", () => resolve("refused"));
    });
    expect(upgraded).toBe("refused");
  });
});

describe("how a stream ends", () => {
  it("closes within the revalidation interval when the credential is revoked, on each listener", async () => {
    const credentials = new CredentialStore();
    await start({ credentials });
    for (const target of targets) {
      const issued = await credentials.issue({ principal: "brief", preset: "viewer" });
      const cookie = await signIn(target, issued.token);
      const opened = await stream(target, cookie);
      const began = Date.now();
      await credentials.revoke(issued.credential.id);
      await opened.ended;
      // The interval is 20 ms here; nothing had to change for the stream to notice.
      expect(Date.now() - began).toBeLessThan(2000);
      expect(opened.events()).toEqual([]);
      const after = await send(target, "/dashboard/api/session", { headers: { ...pageHeaders(target), cookie } });
      expect(after.status).toBe(401);
      expect(
        h.audit.records.some((record) => record.event === "session.closed" && record.reason === "credential-revoked"),
      ).toBe(true);
    }
  });

  it("closes when the session signs out", async () => {
    const main = await start();
    const cookie = await signIn(main, h.tokens.owner);
    const opened = await stream(main, cookie);
    const other = await stream(main, await signIn(main, h.tokens.owner));
    const out = await send(main, "/dashboard/api/session", {
      method: "DELETE",
      headers: { ...pageHeaders(main), cookie },
    });
    expect(out.status).toBe(204);
    await opened.ended;
    expect(opened.events()).toEqual([]);
    // Another session of the same credential keeps its stream.
    await h.append(paused(h.runs.alice));
    await other.waitFor((params) => params.collection === "overview");
  });

  it("sends one session invalidation and closes when the grant is narrowed", async () => {
    const file = join(dir, "credentials.json");
    const credentials = new CredentialStore({ file });
    const main = await start({ credentials });
    const issued = await credentials.issue({ principal: "narrowed", preset: "viewer" });
    const cookie = await signIn(main, issued.token);
    const opened = await stream(main, cookie);
    const stored = JSON.parse(await readFile(file, "utf8")) as { credentials: { id: string; permissions: string[] }[] };
    const record = stored.credentials.find((entry) => entry.id === issued.credential.id)!;
    record.permissions = record.permissions.filter((permission) => permission !== "runs.read");
    // Replaced whole, as the store does it: a stream re-reads this file, and an empty one ends it with no event.
    await writeFile(`${file}.tmp`, JSON.stringify(stored));
    await rename(`${file}.tmp`, file);
    await opened.ended;
    expect(opened.events()).toEqual([{ collection: "session", reason: "grant-changed" }]);
    // The session lives on under the narrower grant, and a new stream is held to it.
    const again = await stream(main, cookie);
    await h.append(paused(h.runs.alice));
    const owner = await stream(main, await signIn(main, h.tokens.owner));
    await h.append({
      type: "step.scheduled",
      runId: h.runs.bob,
      payload: { stepRunId: "s", nodeId: "n", nodeType: "agent", attempt: 1 },
    });
    await owner.waitFor((params) => params.collection === "overview");
    expect(again.events()).toEqual([]);
  });
});

describe("how many streams a session may hold", () => {
  it("refuses the fifth with a retryable refusal, and takes another once one is dropped", async () => {
    await start();
    for (const target of targets) {
      const cookie = await signIn(target, h.tokens.viewer);
      const held: Stream[] = [];
      for (let index = 0; index < 4; index += 1) held.push(await stream(target, cookie));
      h.audit.records.length = 0;
      const fifth = (await events(target, cookie)) as Reply;
      expect(fifth.status).toBe(429);
      expect(fifth.json).toMatchObject({ ok: false, error: { code: "WATCH_LIMITED" } });
      expect(DashboardWatchLimitDetailsSchema.parse(fifth.json!.error!.details)).toEqual({
        retryable: true,
        limit: "session",
      });
      expect(fifth.headers["content-type"]).toBe("application/json");
      expect(h.audit.records).toEqual([
        expect.objectContaining({ event: "authz.denied", code: "WATCH_LIMITED", reason: "dashboard-streams-session" }),
      ]);
      // Another session is not affected.
      await stream(target, await signIn(target, h.tokens.viewer));
      // A dropped stream gives its place back: the page that lost it connects again.
      held[0]!.destroy();
      for (;;) {
        const next = await events(target, cookie);
        if (next instanceof Stream) break;
        await new Promise((resolve) => setTimeout(resolve, 5));
      }
      // The four that are open all hear the same change.
      await h.append(paused(h.runs.alice));
      for (const one of held.slice(1)) await one.waitFor((params) => params.collection === "overview");
      for (const one of streams.splice(0)) one.destroy();
      await new Promise((resolve) => setTimeout(resolve, 1100));
    }
  });
});
