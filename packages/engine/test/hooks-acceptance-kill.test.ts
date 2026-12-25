/**
 * Hooks acceptance (#1948, H17): at-least-once delivery under a real kill (H6), and HTTP signing
 * (H11) checked by the receiver on every request, the redelivery included.
 *
 * A daemon's dispatcher runs in a process of its own (`fixtures/hooks-acceptance/dispatcher-child.mjs`,
 * loading the built packages), over a file hook journal and effect outbox. The test kills that
 * process with SIGKILL in the middle of a delivery, then starts another over the same store to
 * recover. Expected: the delivery is made again under the same id, as a redelivery, once; it ends in
 * exactly one final state; a further restart sends nothing.
 *
 * - **HTTP, killed with the request in flight** (intent recorded, no outcome): the outcome is
 *   recorded `uncertain` (`interrupted`) and the request is sent once more under the same
 *   `Orrery-Delivery`. Every request's `Orrery-Signature` is the HMAC-SHA256 of its exact body under
 *   the signing secret, verified here independently; a changed body does not verify.
 * - **HTTP, killed while a retry waits out its backoff**: the pending delivery is sent once more.
 * - **Command, killed while the hook runs** (any host with a containment): the hook's processes end with
 *   the daemon, and the recovering daemon runs it again with `redelivery: true`. Only
 *   an end that counts (a pid namespace's or a Job Object's) lets it succeed; a cgroup leaf's `observed` end is `failed:
 *   completion-unverified`. Where command hooks are refused, the hook never starts and the
 *   delivery fails closed.
 */
import { spawn, type ChildProcess } from "node:child_process";
import { createHmac, timingSafeEqual } from "node:crypto";
import { copyFile, mkdir, mkdtemp, readFile, readdir, realpath, rm } from "node:fs/promises";
import { existsSync, readFileSync, readdirSync, readlinkSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookCompletionAccepted, hookContainment, hookProgramDigest } from "@orrery/agents";
import { hookCommandVariables, HookDefinitionSchema, hookRef, hookSourceId, type DeclaredHook } from "@orrery/core";
import {
  EffectOutbox,
  HOOK_EFFECT_OUTBOX_DIR,
  HookHttpEffectRecordSchema,
  JsonlDurableInbox,
  openHookJournal,
  openHookTrustStore,
} from "@orrery/store";

const CHILD = fileURLToPath(new URL("./fixtures/hooks-acceptance/dispatcher-child.mjs", import.meta.url));
const HANG_ONCE = fileURLToPath(new URL("./fixtures/hooks-acceptance/hang-once.mjs", import.meta.url));
// Synthetic: no real credential.
const SIGNING = "SYNTHETIC-SIGNING-1948-kill-q7uL2iO9lX4u";
const LINUX = process.platform === "linux";
const HOST = hookContainment();

let base: string;
let storeDir: string;
let configDir: string;
let workspace: string;
const dirs: string[] = [];
const servers: Server[] = [];
const children: ChildProcess[] = [];

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-kill-")));
  dirs.push(base);
  storeDir = join(base, "store");
  configDir = join(base, "config");
  workspace = join(base, "workspace");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(workspace, { recursive: true });
});
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const child of children.splice(0))
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  for (const server of servers.splice(0)) {
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true, maxRetries: 5 });
});

interface Received {
  readonly headers: IncomingMessage["headers"];
  readonly body: Buffer;
}

/** A receiver on 127.0.0.1; `answer` may leave a request unanswered. */
async function receiver(answer: (res: ServerResponse, n: number) => void) {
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
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { received, url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/hook` };
}

/** What a receiver does with the signing secret: HMAC-SHA256 of the exact body, compared in constant time. */
function verifies(r: Received, key = SIGNING): boolean {
  const header = r.headers["orrery-signature"];
  if (typeof header !== "string" || !header.startsWith("sha256=")) return false;
  const want = Buffer.from(createHmac("sha256", key).update(r.body).digest("hex"));
  const got = Buffer.from(header.slice("sha256=".length));
  return got.length === want.length && timingSafeEqual(got, want);
}

const envelopeOf = (r: Received) => JSON.parse(r.body.toString("utf8")) as { deliveryId: string; redelivery: boolean };

/** Start a dispatcher process. `deliver` resolves once it has the delivery; `recover` once it has exited 0. */
function daemon(o: Record<string, unknown>) {
  const child = spawn(
    process.execPath,
    [
      CHILD,
      JSON.stringify({ storeDir, configDir, workspace, allowedUrls: ["http://127.0.0.1:*/*"], backoffMs: 10, ...o }),
    ],
    {
      env: { ...process.env, ORRERY_EXPERIMENTAL: "hooks", HOOK_SIGNING: SIGNING },
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
  children.push(child);
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (d: Buffer) => (stdout += d.toString()));
  child.stderr.on("data", (d: Buffer) => (stderr += d.toString()));
  const exited = new Promise<{ code: number | null; signal: NodeJS.Signals | null }>((resolve) =>
    child.on("exit", (code, signal) => resolve({ code, signal })),
  );
  return {
    child,
    exited,
    output: () => ({ stdout, stderr }),
    /** Kill it as a power cut or the OOM killer would: no handler runs. */
    kill: async () => {
      child.kill("SIGKILL");
      return exited;
    },
    /** Its summary, once it has exited 0. */
    summary: async () => {
      const { code } = await exited;
      expect(code, stderr).toBe(0);
      return JSON.parse(stdout.trim().split("\n").at(-1)!) as {
        problems: string[];
        ran: { deliveryId: string; state: string; handler?: string }[];
      };
    },
  };
}

async function deliveries() {
  const journal = openHookJournal(storeDir);
  return (await Promise.all((await journal.list()).map((id) => journal.deliveries(id)))).flat();
}

async function effects() {
  const box = new EffectOutbox(
    new JsonlDurableInbox(join(storeDir, HOOK_EFFECT_OUTBOX_DIR), HookHttpEffectRecordSchema),
  );
  return (await Promise.all((await box.outboxes()).map((id) => box.list(id)))).flat();
}

/**
 * Lock directories under the store (`<file>.lock`, packages/store/src/file-lock.ts). A writer's
 * lock is released after its record is committed, so a reader can see the record while the lock
 * is still there. A kill between the token's unlink and the directory's rmdir leaves an empty
 * lock directory, which no contender removes by design (no evidence of a dead owner), so the
 * next daemon would wait out the 60-second lock timeout. A kill that is meant to land while the
 * daemon waits, not while it writes, first waits for every lock to be released.
 */
async function heldLocks(dir = storeDir): Promise<string[]> {
  const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
  const held = entries.filter((entry) => entry.name.endsWith(".lock")).map((entry) => join(dir, entry.name));
  const below = await Promise.all(
    entries
      .filter((entry) => entry.isDirectory() && !entry.name.endsWith(".lock"))
      .map((entry) => heldLocks(join(dir, entry.name))),
  );
  return [...held, ...below.flat()];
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

const httpHook = (url: string) => ({
  id: "notify",
  event: "run.started",
  http: { url, signingKey: { secret: "sign" } },
});

describe("H6 + H11: an http delivery survives a killed daemon, signed every time", () => {
  it("killed with the request in flight: one redelivery under the same id, each signature verifies", async () => {
    // The first request is never answered: the daemon dies waiting for it.
    const sink = await receiver((res, n) => {
      if (n > 1) res.writeHead(200).end();
    });
    const a = daemon({ mode: "deliver", hook: httpHook(sink.url), trust: "stub" });
    await vi.waitUntil(() => sink.received.length === 1, { timeout: 20_000, interval: 20 });
    expect((await a.kill()).signal).toBe("SIGKILL");
    expect(await deliveries()).toMatchObject([{ state: "running", attempts: 1 }]);
    expect(await effects()).toMatchObject([{ state: "pending", intent: { attempt: 1 } }]);

    const b = daemon({ mode: "recover", hook: httpHook(sink.url), trust: "stub" });
    const summary = await b.summary();
    expect(summary.problems).toEqual([]);
    expect(sink.received).toHaveLength(2);
    const [first, second] = sink.received as [Received, Received];
    const id = envelopeOf(first).deliveryId;
    expect([first, second].map((r) => r.headers["orrery-delivery"])).toEqual([id, id]);
    expect([first, second].map((r) => envelopeOf(r).deliveryId)).toEqual([id, id]);
    expect([first, second].map((r) => envelopeOf(r).redelivery)).toEqual([false, true]);
    // H11: each body verifies under the signing secret; nothing else does.
    expect(verifies(first)).toBe(true);
    expect(verifies(second)).toBe(true);
    expect(verifies({ ...second, body: Buffer.concat([second.body, Buffer.from(" ")]) })).toBe(false);
    expect(verifies(second, `${SIGNING}x`)).toBe(false);
    expect(
      verifies({ ...second, headers: { ...second.headers, "orrery-signature": first.headers["orrery-signature"] } }),
    ).toBe(false);

    expect(await deliveries()).toMatchObject([{ deliveryId: id, state: "succeeded", attempts: 2, redeliveries: 1 }]);
    expect((await effects()).map((e) => [e.intent.attempt, e.state, e.uncertain?.reason])).toEqual([
      [1, "uncertain", "interrupted"],
      [2, "success", undefined],
    ]);
    expect(summary.ran).toEqual([{ deliveryId: id, state: "succeeded", handler: "http" }]);

    // Another restart sends nothing more.
    await daemon({ mode: "recover", hook: httpHook(sink.url), trust: "stub" }).summary();
    expect(sink.received).toHaveLength(2);
    // The signing secret is in no store file.
    expect(await storeText()).not.toContain(SIGNING);
  }, 60_000);

  it("killed while a retry waits out its backoff: the pending delivery is sent once more", async () => {
    const sink = await receiver((res, n) => res.writeHead(n === 1 ? 503 : 204).end());
    const a = daemon({ mode: "deliver", hook: httpHook(sink.url), trust: "stub", backoffMs: 3_000 });
    await vi.waitUntil(
      async () => {
        const [d] = await deliveries();
        return d?.state === "pending" && d.attempts === 1 && (await heldLocks()).length === 0;
      },
      { timeout: 20_000, interval: 20 },
    );
    await a.kill();
    expect(await heldLocks()).toEqual([]);
    expect(sink.received).toHaveLength(1);
    expect(await deliveries()).toMatchObject([{ state: "pending", attempts: 1, reason: "http-status" }]);

    const summary = await daemon({ mode: "recover", hook: httpHook(sink.url), trust: "stub" }).summary();
    expect(summary.problems).toEqual([]);
    expect(sink.received).toHaveLength(2);
    const id = envelopeOf(sink.received[0]!).deliveryId;
    expect(sink.received.map((r) => [r.headers["orrery-delivery"], envelopeOf(r).redelivery])).toEqual([
      [id, false],
      [id, true],
    ]);
    expect(sink.received.every((r) => verifies(r))).toBe(true);
    expect(await deliveries()).toMatchObject([{ deliveryId: id, state: "succeeded", attempts: 2 }]);
  }, 60_000);
});

/** Whether anything recorded in `line` still runs: its pid in this namespace, or any process in its own. */
function stillRunning({ pid, ns }: { pid: number; ns?: string }): boolean {
  const own = LINUX ? readlinkSync("/proc/self/ns/pid") : undefined;
  const alive = (p: number) => {
    try {
      if (!LINUX) return process.kill(p, 0);
      const stat = readFileSync(`/proc/${p}/stat`, "utf8");
      const state = stat.slice(stat.lastIndexOf(")") + 2, stat.lastIndexOf(")") + 3);
      return state !== "Z" && state !== "X";
    } catch {
      return false;
    }
  };
  if (ns === undefined || ns === own) return alive(pid);
  return readdirSync("/proc").some((name) => {
    if (!/^\d+$/.test(name)) return false;
    try {
      return readlinkSync(`/proc/${name}/ns/pid`) === ns && alive(Number(name));
    } catch {
      return false;
    }
  });
}

describe("H6: a command delivery survives a killed daemon", () => {
  it(`${HOST.containment ? `ends the hook with the daemon and redelivers it (${HOST.containment.kind})` : `fails closed: the hook never starts (${HOST.refusal?.code})`}`, async () => {
    const record = join(base, "record.jsonl");
    const program = join(configDir, "hooks", "hang-once.mjs");
    await copyFile(HANG_ONCE, program);
    const definition = {
      id: "notify",
      event: "run.started",
      command: { program: "${ORRERY_HOOKS_DIR}/hang-once.mjs", interpreter: process.execPath, args: [record] },
    };
    let trust: Record<string, unknown>;
    if (LINUX) {
      // The real trust store: reviewed, then trusted exactly; the daemon runs the pinned copy.
      const parsed = HookDefinitionSchema.parse(definition);
      const origin = { scope: "daemon" } as const;
      const hook: DeclaredHook = {
        origin,
        sourceId: hookSourceId(origin),
        ref: hookRef(origin, parsed.id),
        definition: parsed,
      };
      const store = openHookTrustStore(storeDir);
      const subject = {
        hook,
        variables: hookCommandVariables(configDir, "posix"),
        roots: [{ source: "workspace.root" as const, path: workspace }],
      };
      await store.trust({ ...subject, reviewed: await store.inspect(subject), by: "owner" });
      trust = { trust: "store" };
    } else {
      trust = { trust: "stub", pinned: { path: program, digest: await hookProgramDigest(program) } };
    }

    const a = daemon({ mode: "deliver", hook: definition, ...trust });
    if (!HOST.containment) {
      // Nothing to kill mid-run: the runner refuses before anything starts.
      await vi.waitUntil(async () => (await deliveries())[0]?.state === "failed" && (await heldLocks()).length === 0, {
        timeout: 20_000,
        interval: 20,
      });
      await a.kill();
      expect(await heldLocks()).toEqual([]);
      expect(existsSync(record)).toBe(false);
      expect(await deliveries()).toMatchObject([{ state: "failed", reason: "refused", attempts: 1 }]);
      const summary = await daemon({ mode: "recover", hook: definition, ...trust }).summary();
      expect(summary.ran).toEqual([]);
      expect(existsSync(record)).toBe(false);
      return;
    }

    await vi.waitUntil(() => existsSync(record) && readFileSync(record, "utf8").includes("\n"), {
      timeout: 20_000,
      interval: 20,
    });
    const [started] = readFileSync(record, "utf8")
      .trim()
      .split("\n")
      .map(
        (l) =>
          JSON.parse(l) as {
            deliveryId: string;
            redelivery: boolean;
            pid: number;
            ns?: string;
          },
      );
    expect(started!.redelivery).toBe(false);
    expect(stillRunning(started!)).toBe(true);
    await a.kill();
    // The hook's processes end with the daemon that started them.
    await vi.waitUntil(() => !stillRunning(started!), { timeout: 10_000, interval: 50 });
    expect(await deliveries()).toMatchObject([{ state: "running", attempts: 1 }]);

    const summary = await daemon({ mode: "recover", hook: definition, ...trust }).summary();
    const lines = readFileSync(record, "utf8")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { deliveryId: string; redelivery: boolean });
    expect(lines.map((l) => [l.deliveryId, l.redelivery])).toEqual([
      [started!.deliveryId, false],
      [started!.deliveryId, true],
    ]);
    const { best: completion, assurance } = HOST.containment;
    const counts = hookCompletionAccepted({ completion, assurance });
    expect(await deliveries()).toMatchObject([
      counts
        ? {
            deliveryId: started!.deliveryId,
            state: "succeeded",
            attempts: 2,
            redeliveries: 1,
            outcome: { completion, ...(assurance ? { assurance } : {}) },
          }
        : { deliveryId: started!.deliveryId, state: "failed", reason: "completion-unverified", attempts: 2 },
    ]);
    expect(summary.ran).toEqual([
      { deliveryId: started!.deliveryId, state: counts ? "succeeded" : "failed", handler: "command" },
    ]);

    // Another restart runs nothing more.
    await daemon({ mode: "recover", hook: definition, ...trust }).summary();
    expect(readFileSync(record, "utf8").trim().split("\n")).toHaveLength(2);
  }, 60_000);
});
