/**
 * Hooks wired into a real `orrery serve` (#1950; docs/hooks.md "What `orrery serve` wires"). The
 * compiled CLI is the daemon, the scripted ACP agent is the agent, and every hook is the daemon's
 * own, from its configuration file, trusted through its own `hooks.trust`:
 *
 * - `notify`: a command hook on `run.finished` that appends the envelope it was given to a file;
 * - `guard`: a `tool.pre` command hook that answers `deny`;
 * - `sink`: an `http` observe hook on `run.finished` to a local sink, signed with a secret.
 *
 * The workflow's one agent step asks permission to write its report; Orrery's policy allows it, so
 * `guard` decides. What must hold, on every host the hooks lane runs on:
 *
 * - the deny blocks the tool (a `continue` would not be read from a cgroup leaf either);
 * - the http delivery is signed, under its `Orrery-Delivery` id, and journaled `succeeded`;
 * - `notify` runs once and succeeds only where its end counts (the pid namespace); in a cgroup
 *   leaf it runs once and ends `completion-unverified`; with no containment it never starts
 *   (`refused`);
 * - a restart recovers the journal and delivers nothing twice;
 * - `hooks.test` (#1944) is offered, runs `notify` against the run's recorded `run.finished` through
 *   the same containment as a delivery, and leaves the hook journal and effect outbox byte-identical;
 * - with the flag off, no hook file or directory appears and no hook method is offered.
 *
 * Needs `pnpm run build` (the daemon is the compiled CLI, the agent the compiled testing package).
 */
import { createHmac } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { hookCompletionAccepted, hookContainment } from "@orrery/agents";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { replayLifecycle } from "@orrery/engine";
import { fileStores } from "@orrery/store";
import { startTestDaemon, type TestDaemon } from "@orrery/testing/two-daemons";
import { repoRoot } from "@orrery/testing/child-bundle";

const SCRIPTED = join(repoRoot, "packages", "testing", "dist", "scripted-agent", "main.js");
const HOST = hookContainment();
const ROUTE = HOST.containment?.kind ?? "none";
/** Whether a command hook's answer counts here: a pid namespace's end or a Job Object's. */
const COUNTS =
  HOST.containment !== undefined &&
  hookCompletionAccepted({ completion: HOST.containment.best, assurance: HOST.containment.assurance });
const POSIX = process.platform !== "win32";
// Synthetic: no real credential.
const SIGNING = "SYNTHETIC-SIGNING-1950-serve-k3vQ9pZ2";
const HOOK_FILES = ["hooks", "hook-journal", "hook-effects", "hook-mcp-effects"];
const TERMINAL = ["succeeded", "completed", "failed", "cancelled"];

const WORKFLOW = `
id: gated
name: gated
version: "1"
start: s
nodes:
  s: { type: start }
  work:
    type: agent
    agent: { id: scripted }
    prompt: "Write the report."
    produces:
      - { kind: report, name: report, path: "out/report.md" }
  done: { type: end }
edges:
  - { from: s, to: work }
  - { from: work, to: done }
`;

let base: string;
let sink: Server;
let sinkUrl: string;
const received: { headers: IncomingMessage["headers"]; body: Buffer }[] = [];

beforeAll(async () => {
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-serve-")));
  await mkdir(join(base, "wf"));
  await mkdir(join(base, "hooks"));
  await writeFile(join(base, "wf", "gated.yaml"), WORKFLOW);
  // Outside every workspace: the store's directory is the daemon's workspace root.
  await writeFile(join(base, "hooks", "notify.sh"), '#!/bin/sh\ncat >> "$1"\necho >> "$1"\n');
  await writeFile(
    join(base, "hooks", "guard.sh"),
    "#!/bin/sh\ncat > /dev/null\nprintf '%s' '{\"decision\":\"deny\"}'\n",
  );
  if (POSIX) for (const name of ["notify.sh", "guard.sh"]) await chmod(join(base, "hooks", name), 0o755);
  sink = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      received.push({ headers: req.headers, body: Buffer.concat(chunks) });
      res.writeHead(204).end();
    });
  });
  await new Promise<void>((resolve) => sink.listen(0, "127.0.0.1", resolve));
  sinkUrl = `http://127.0.0.1:${(sink.address() as AddressInfo).port}/hook`;
});

afterAll(async () => {
  sink?.closeAllConnections();
  sink?.close();
  if (base) await rm(base, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

const agent = {
  id: "scripted",
  command: process.execPath,
  args: [SCRIPTED],
  env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds: { report: [{ askPermission: true, body: "report" }] } }) },
  permissions: { default: "allow" },
};

/**
 * A command hook's program. POSIX: a script outside every workspace, run by `sh`. Windows,
 * where no command hook can be trusted from a source checkout (no trust store without the packaged
 * native boundary): this Node with its script inline, so the configuration still validates there.
 */
function command(name: "notify" | "guard", out: string) {
  if (POSIX)
    return {
      program: join(base, "hooks", `${name}.sh`),
      // One through each way to name what runs a script (#2073: a named shell was always refused).
      ...(name === "notify" ? { shell: "sh", args: [out] } : { interpreter: "/bin/sh" }),
    };
  const script =
    name === "notify"
      ? `require("node:fs").appendFileSync(${JSON.stringify(out)}, "ran\\n")`
      : `process.stdout.write('{"decision":"deny"}')`;
  return { program: process.execPath, args: ["-e", script] };
}

function config(out: string, hooks: boolean): string {
  return JSON.stringify({
    ...(hooks ? { version: 3 } : {}),
    workflows: [join(base, "wf", "*.yaml")],
    templates: [],
    agents: [agent],
    ...(hooks
      ? {
          secrets: { sign: { provider: "env", name: "HOOK_SERVE_SIGNING", host: "local" } },
          hooks: {
            http: { allowedUrls: [`${new URL(sinkUrl).origin}/*`] },
            list: [
              { id: "notify", event: "run.finished", command: command("notify", out) },
              { id: "guard", event: "tool.pre", command: command("guard", out) },
              { id: "sink", event: "run.finished", http: { url: sinkUrl, signingKey: { secret: "sign" } } },
            ],
          },
        }
      : {}),
  });
}

async function call<T = Record<string, unknown>>(daemon: TestDaemon, method: string, params: unknown): Promise<T> {
  const answer = await daemon.call(method, params);
  if (!answer.ok) throw new Error(`${method}: ${answer.error.code}: ${answer.error.message}`);
  return answer.result as T;
}

/** The owner's two acts: the review, then trust exactly what it showed. Whether it was trusted. */
async function trust(daemon: TestDaemon, hookRef: string): Promise<boolean> {
  const first = await daemon.call("hooks.trust", { hookRef });
  // Windows without the packaged native boundary: the trust store refuses to open, nothing is trusted.
  if (!first.ok && !POSIX) return false;
  if (!first.ok) throw new Error(`hooks.trust: ${first.error.code}: ${first.error.message}`);
  const { review } = first.result as { review: Record<string, string | undefined> };
  const reviewed = {
    definitionDigest: review["definitionDigest"],
    ...(review["programDigest"] ? { programDigest: review["programDigest"] } : {}),
    ...(review["interpreterPath"] ? { interpreterPath: review["interpreterPath"] } : {}),
  };
  const second = await daemon.call("hooks.trust", { hookRef, reviewed });
  if (!second.ok && !POSIX) return false;
  expect(second).toMatchObject({ ok: true, result: { trusted: true, hookRef } });
  return true;
}

async function runToEnd(daemon: TestDaemon): Promise<{ runId: string; events: { type: string; payload: unknown }[] }> {
  const { runId } = await call<{ runId: string }>(daemon, "runs.start", { workflowId: "gated", vars: {} });
  for (let i = 0; i < 600; i++) {
    const { run } = await call<{ run: { status: string } }>(daemon, "runs.get", { runId });
    if (TERMINAL.includes(run.status)) {
      const { events } = await call<{ events: { type: string; payload: unknown }[] }>(daemon, "runs.events", {
        runId,
        limit: 500,
      });
      return { runId, events };
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("the run did not finish");
}

interface Delivery {
  deliveryId: string;
  hookRef: string;
  event: string;
  state: string;
  reasonCode?: string;
  attempts: number;
  completion?: string;
}

/** The run's deliveries, once every one of `refs` is final. */
async function settledDeliveries(daemon: TestDaemon, runId: string, refs: string[]): Promise<Delivery[]> {
  for (let i = 0; i < 600; i++) {
    const { deliveries } = await call<{ deliveries: Delivery[] }>(daemon, "hooks.deliveries.list", { runId });
    const final = deliveries.filter((d) => ["succeeded", "failed", "skipped"].includes(d.state));
    if (refs.every((ref) => final.some((d) => d.hookRef === ref))) return deliveries;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`deliveries of ${refs.join(", ")} did not settle`);
}

/** Every hook file and directory under the store, by name. */
function hookEntries(storeDir: string): string[] {
  if (!existsSync(storeDir)) return [];
  const found: string[] = [];
  const walk = (dir: string) => {
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch (error) {
      // The daemon is running: a lock's directory may go between its parent's listing and its own.
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return;
      throw error;
    }
    for (const entry of entries) {
      const path = join(dir, entry.name);
      if (HOOK_FILES.includes(entry.name)) found.push(path);
      if (entry.isDirectory()) walk(path);
    }
  };
  walk(storeDir);
  return found;
}

/** Every line of every hook journal file, as written. Not a writer's lock, which comes and goes beside them. */
function journalText(storeDir: string): string {
  const dir = join(storeDir, "hook-journal");
  if (!existsSync(dir)) return "";
  return readdirSync(dir, { recursive: true, encoding: "utf8" })
    .filter((name) => !name.includes(".lock"))
    .sort()
    .map((name) => {
      try {
        return readFileSync(join(dir, name), "utf8");
      } catch {
        return "";
      }
    })
    .join("\n");
}

const helloMethods = async (daemon: TestDaemon): Promise<string[]> =>
  (await call<{ methods: string[] }>(daemon, "hello", { client: "hooks-serve-1950", protocol: PROTOCOL_VERSION }))
    .methods;

describe(`orrery serve with the hooks flag on (#1950; ${ROUTE})`, () => {
  let daemon: TestDaemon;
  let out: string;
  let finishedRunId: string | undefined;
  const trusted = new Map<string, boolean>();

  beforeAll(async () => {
    out = join(base, "notified.jsonl");
    daemon = await startTestDaemon({
      name: "hooks-serve-1950",
      env: { ORRERY_EXPERIMENTAL: "hooks", HOOK_SERVE_SIGNING: SIGNING },
      config: config(out, true),
    });
    for (const ref of ["daemon/notify", "daemon/guard", "daemon/sink"]) trusted.set(ref, await trust(daemon, ref));
    // Every host that has the trust store trusts all three.
    if (POSIX) expect([...trusted.values()]).toEqual([true, true, true]);
  }, 60_000);
  afterAll(async () => {
    await daemon?.close();
  });

  it("a deny blocks the tool, the observe hooks fire once, the http delivery is signed and journaled, and a restart duplicates nothing", async () => {
    const before = received.length;
    const { runId, events } = await runToEnd(daemon);
    finishedRunId = runId;

    // ---- tool.pre: the hook's deny (or, on a host that cannot verify its end, its failure) blocks the call ----
    expect(existsSync(join(daemon.dir, "out", "report.md"))).toBe(false);
    const permissions = events
      .filter((e) => e.type === "agent.permission")
      .map((e) => e.payload as { decision: string; rule?: { hooks?: unknown[] } });
    expect(permissions.length).toBeGreaterThan(0);
    for (const p of permissions) {
      expect(p.decision).toMatch(/deny/);
      expect(p.rule?.hooks).toEqual([{ hookRef: "daemon/guard", hookId: "guard", decision: "deny" }]);
    }
    // `hook.ran` is withheld from a reader before 2.131 (this client said no hello): read the log itself.
    const log = await fileStores(join(daemon.dir, ".orrery")).events.read(runId);
    const ran = log.filter((e) => e.type === "hook.ran").map((e) => e.payload as Record<string, unknown>);
    expect(ran.length).toBeGreaterThan(0);
    expect(ran[0]).toMatchObject({ hookRef: "daemon/guard", event: "tool.pre" });

    // ---- the observe hooks: one delivery each, final ----
    const deliveries = await settledDeliveries(daemon, runId, ["daemon/notify", "daemon/sink"]);
    const notify = deliveries.filter((d) => d.hookRef === "daemon/notify");
    const sent = deliveries.filter((d) => d.hookRef === "daemon/sink");
    expect(notify).toHaveLength(1);
    expect(sent).toHaveLength(1);
    expect(notify[0]!.event).toBe("run.finished");
    const lines = () => (existsSync(out) ? readFileSync(out, "utf8").split("\n").filter(Boolean) : []);
    if (!POSIX) {
      // Windows from a source checkout: the trust store cannot open (no native boundary), so nothing
      // is trusted and nothing ran; the delivery ends final with a fixed code. The packaged server's
      // own run is tools/deploy/server-bundle-native-check.mjs.
      expect(lines()).toHaveLength(0);
      expect(["failed", "skipped"]).toContain(notify[0]!.state);
      expect(["refused", "untrusted", "trust-check-failed"]).toContain(notify[0]!.reasonCode);
      if (!trusted.get("daemon/sink")) {
        // Nothing can be trusted here, so nothing is sent either.
        expect(sent[0]!.state).not.toBe("succeeded");
        expect(received.slice(before)).toHaveLength(0);
        return;
      }
    } else if (COUNTS) {
      expect(notify[0]).toMatchObject({ state: "succeeded", attempts: 1, completion: HOST.containment?.best });
      expect(lines()).toHaveLength(1);
      expect(JSON.parse(lines()[0]!)).toMatchObject({
        event: "run.finished",
        hookId: "notify",
        deliveryId: notify[0]!.deliveryId,
        run: { id: runId },
      });
    } else if (HOST.containment) {
      // A cgroup leaf: it ran once, and its end is only observed, so it is not counted or retried.
      expect(notify[0]).toMatchObject({ state: "failed", reasonCode: "completion-unverified", attempts: 1 });
      expect(lines()).toHaveLength(1);
    } else {
      // No containment: refused before anything starts.
      expect(notify[0]).toMatchObject({ state: "failed", reasonCode: "refused" });
      expect(lines()).toHaveLength(0);
    }

    // ---- http: signed, under its delivery id, journaled succeeded with one outcome in the outbox ----
    expect(sent[0]).toMatchObject({ state: "succeeded", attempts: 1, event: "run.finished" });
    const requests = received.slice(before);
    expect(requests).toHaveLength(1);
    const [request] = requests;
    const envelope = JSON.parse(request!.body.toString("utf8")) as { event: string; deliveryId: string };
    expect(envelope).toMatchObject({ event: "run.finished", deliveryId: sent[0]!.deliveryId, run: { id: runId } });
    expect(request!.headers["orrery-delivery"]).toBe(envelope.deliveryId);
    expect(request!.headers["orrery-signature"]).toBe(
      `sha256=${createHmac("sha256", SIGNING).update(request!.body).digest("hex")}`,
    );
    const storeDir = join(daemon.dir, ".orrery");
    const outbox = readdirSync(join(storeDir, "hook-effects"))
      .map((name) => readFileSync(join(storeDir, "hook-effects", name), "utf8"))
      .join("\n");
    expect(outbox).toContain(sent[0]!.deliveryId);
    // The secret's value is in no store file; its use is audited by id.
    expect(outbox).not.toContain(SIGNING);
    expect(journalText(storeDir)).not.toContain(SIGNING);
    const audit = await readFile(join(daemon.dir, "auth", "audit.jsonl"), "utf8");
    expect(audit).not.toContain(SIGNING);
    expect(
      audit
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line) as { event: string; outcome: string; target?: Record<string, string> })
        .some(
          (line) => line.event === "secret.use" && line.outcome === "succeeded" && line.target?.["hook"] === "sink",
        ),
    ).toBe(true);

    // ---- restart: recovery delivers nothing twice ----
    const journalBefore = journalText(storeDir);
    const linesBefore = lines().length;
    await daemon.stop();
    await daemon.start();
    // Recovery runs at start; give it the time a redelivery would take to show.
    await new Promise((r) => setTimeout(r, 3_000));
    const again = await settledDeliveries(daemon, runId, ["daemon/notify", "daemon/sink"]);
    expect(again.map(({ deliveryId, state, attempts }) => ({ deliveryId, state, attempts })).sort(byId)).toEqual(
      deliveries.map(({ deliveryId, state, attempts }) => ({ deliveryId, state, attempts })).sort(byId),
    );
    expect(received.slice(before)).toHaveLength(1);
    expect(lines()).toHaveLength(linesBefore);
    expect(journalText(storeDir)).toBe(journalBefore);
  }, 180_000);

  it("offers the hook reads, the acts and hooks.test", async () => {
    const methods = await helloMethods(daemon);
    expect(methods).toEqual(
      expect.arrayContaining([
        "hooks.list",
        "hooks.get",
        "hooks.trust",
        "hooks.revoke",
        "hooks.deliveries.list",
        "hooks.deliveries.retry",
        "hooks.test",
      ]),
    );
    // What `orrery hooks` reads off that handshake before it sends the optional parameter (#2073).
    const hello = await call<{ hookFields?: string[] }>(daemon, "hello", {
      client: "hooks-serve-1950",
      protocol: PROTOCOL_VERSION,
    });
    expect(hello.hookFields).toEqual(["assurance"]);
    await call(daemon, "hooks.deliveries.list", { assurance: true });
  });

  it("hooks.test runs a hook against a recorded event as a delivery would, and records nothing (#1944)", async () => {
    expect(finishedRunId).toBeDefined();
    const runId = finishedRunId!;
    const storeDir = join(daemon.dir, ".orrery");
    const recorded = await replayLifecycle({ events: fileStores(storeDir).events }, { source: "run", key: runId });
    const finished = recorded.find((delivery) => delivery.event.name === "run.finished");
    expect(finished).toBeDefined();
    const effects = () => {
      const dir = join(storeDir, "hook-effects");
      return existsSync(dir)
        ? readdirSync(dir)
            .sort()
            .map((name) => readFileSync(join(dir, name), "utf8"))
            .join("\n")
        : "";
    };
    const journalBefore = journalText(storeDir);
    const effectsBefore = effects();
    const linesBefore = existsSync(out) ? readFileSync(out, "utf8").split("\n").filter(Boolean).length : 0;

    // A cursor with no event behind it: refused before anything starts.
    const missing = await daemon.call("hooks.test", {
      hookRef: "daemon/notify",
      recorded: { runId, seq: 999_999 },
    });
    expect(missing).toMatchObject({ ok: false, error: { code: "HOOK_REFUSED" } });
    if (!missing.ok) expect(missing.error.details).toMatchObject({ reason: "event-unavailable" });

    const answer = await daemon.call("hooks.test", {
      hookRef: "daemon/notify",
      recorded: { runId, seq: finished!.cursor.seq, index: finished!.cursor.index },
    });
    const lines = () => (existsSync(out) ? readFileSync(out, "utf8").split("\n").filter(Boolean) : []);
    if (!POSIX) {
      // Windows from a source checkout: nothing is trusted, so nothing runs.
      expect(answer.ok).toBe(false);
      expect(lines()).toHaveLength(linesBefore);
    } else if (COUNTS) {
      expect(answer).toMatchObject({
        ok: true,
        result: { hookRef: "daemon/notify", event: "run.finished", outcome: "ok", completion: HOST.containment?.best },
      });
      // The real program ran once, with the run's own context, under the test's own delivery id.
      expect(lines()).toHaveLength(linesBefore + 1);
      const envelope = JSON.parse(lines().at(-1)!) as { deliveryId: string; run: { id: string } };
      expect(envelope.run.id).toBe(runId);
      if (answer.ok) expect(envelope.deliveryId).toBe((answer.result as { deliveryId: string }).deliveryId);
    } else if (HOST.containment) {
      expect(answer).toMatchObject({
        ok: true,
        result: { outcome: "failed", reasonCode: "completion-unverified" },
      });
    } else {
      expect(answer).toMatchObject({ ok: false, error: { code: "HOOK_REFUSED" } });
      if (!answer.ok) expect(answer.error.details).toMatchObject({ reason: "no-containment" });
      expect(lines()).toHaveLength(linesBefore);
    }
    // Nothing recorded: the journal and the effect outbox are byte-identical.
    expect(journalText(storeDir)).toBe(journalBefore);
    expect(effects()).toBe(effectsBefore);
  }, 60_000);
});

describe("orrery serve with the hooks flag off (#1950)", () => {
  it("constructs nothing of hooks: no hook file or directory, no hook method, no delivery", async () => {
    const out = join(base, "flag-off.jsonl");
    const before = received.length;
    const daemon = await startTestDaemon({
      name: "hooks-serve-1950-off",
      env: { HOOK_SERVE_SIGNING: SIGNING },
      config: config(out, false),
    });
    try {
      const { events } = await runToEnd(daemon);
      expect(events.some((e) => e.type === "hook.ran")).toBe(false);
      const methods = await helloMethods(daemon);
      expect(methods.filter((m) => m.startsWith("hooks."))).toEqual([]);
      expect(hookEntries(join(daemon.dir, ".orrery"))).toEqual([]);
      expect(existsSync(out)).toBe(false);
      expect(received.slice(before)).toHaveLength(0);
    } finally {
      await daemon.close();
    }
  }, 120_000);
});

const byId = (a: { deliveryId: string }, b: { deliveryId: string }) => a.deliveryId.localeCompare(b.deliveryId);
