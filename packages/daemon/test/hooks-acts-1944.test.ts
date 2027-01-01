/**
 * #1944 (protocol 2.132-2.134): `hooks.trust`, `hooks.revoke`, `hooks.test`,
 * `hooks.deliveries.list` and `hooks.deliveries.retry` through the real transport and guard:
 * owner-only acts, exactly-reviewed trust (`REVISION_STALE` otherwise), revocation, test runs that
 * refuse what a delivery would not run and change no byte of the store, no test without an
 * authoritative writable-roots resolver (not offered, and refused), deliveries filtered by run
 * visibility, `hooks.changed` on trust and revoke, and nothing with the flag off or read-only.
 * Synthetic credentials, ids and programs only.
 */
import { createHash } from "node:crypto";
import { chmod, mkdir, mkdtemp, readdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { parseOrreryConfig, type OrreryConfig, type OrreryEventInput } from "@orrery/core";
import type { HookCommandResult, HookContainmentChoice } from "@orrery/agents";
import {
  HOOK_ACT_METHODS,
  HOOKS_CHANGED,
  HOOKS_DELIVERIES_LIST_METHOD,
  HooksDeliveriesListResultSchema,
  HooksDeliveriesRetryResultSchema,
  HooksGetResultSchema,
  HooksRevokeResultSchema,
  HooksTestResultSchema,
  HooksTrustResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { InMemoryHookJournal, hookJournalId, openHookTrustStore, type HookTrustStore } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, type HooksModel, type HooksTestSource } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message: string; details?: Record<string, unknown> };
};

const posixOnly = it.skipIf(process.platform === "win32");
const RUN = "run-hooks";
const RUN_DELIVERY = "hd_01JFZ0000000000000000000AB";
const DAEMON_DELIVERY = "hd_01JFZ0000000000000000000AC";
const PENDING_DELIVERY = "hd_01JFZ0000000000000000000AD";
const STDERR_CANARY = "hook-stderr-canary";
const REASON_CANARY = "hook-reason-canary";
const FIXTURE = { version: 1, name: "daemon.started", at: "2026-12-11T00:00:00.000Z", payload: {} } as const;

let base: string;
let configDir: string;
let workspace: string;
const closers: (() => Promise<void> | void)[] = [];

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-acts-")));
  configDir = join(base, "config");
  workspace = join(base, "workspace");
  await mkdir(join(configDir, "hooks"), { recursive: true });
  await mkdir(workspace);
  await program("notify.sh", "#!/bin/sh\necho notify\n");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

async function program(name: string, text: string): Promise<void> {
  await writeFile(join(configDir, "hooks", name), text);
  await chmod(join(configDir, "hooks", name), 0o755);
}

function config(): OrreryConfig {
  return parseOrreryConfig({
    version: 3,
    workspace: { provider: "local", root: workspace },
    hooks: {
      list: [
        {
          id: "notify",
          event: ["daemon.started", "run.finished"],
          command: { program: "${ORRERY_HOOKS_DIR}/notify.sh", interpreter: "/bin/sh", args: ["--arg-canary"] },
        },
        { id: "off", event: "daemon.started", command: { program: "${ORRERY_HOOKS_DIR}/notify.sh" }, enabled: false },
      ],
    },
  });
}

/** A containment that would run a hook, and a runner that answers as a verified run would. */
const contained: HookContainmentChoice = {
  containment: {
    kind: "pid-namespace",
    best: "verified",
    launch: () => {
      throw new Error("the test's runner never launches");
    },
  },
};
const verifiedRun = (
  completion: HookCommandResult["completion"] = "verified",
  containment: NonNullable<HookCommandResult["containment"]> = "pid-namespace",
  assurance?: HookCommandResult["assurance"],
) =>
  vi.fn(async (): Promise<HookCommandResult> => ({
    outcome: "ok",
    decision: "continue",
    reason: REASON_CANARY,
    exitCode: 0,
    signal: null,
    completion,
    ...(assurance === undefined ? {} : { assurance }),
    containment,
    stderr: STDERR_CANARY,
    scratchRemoved: true,
    durationMs: 7,
  }));

async function journalWithDeliveries(): Promise<InMemoryHookJournal> {
  const journal = new InMemoryHookJournal();
  const runJournal = hookJournalId("run", RUN);
  await journal.open(runJournal, {
    deliveryId: RUN_DELIVERY,
    hook: { ref: "daemon/notify", id: "notify" },
    event: "run.finished",
    cursor: { source: "run", key: RUN, seq: 3, index: 0 },
    runId: RUN,
  });
  await journal.start(runJournal, RUN_DELIVERY, 1);
  await journal.settle(runJournal, RUN_DELIVERY, 1, {
    state: "failed",
    reason: "completion-unverified",
    outcome: { completion: "observed", exitCode: 0, durationMs: 4 },
  });
  await journal.open(runJournal, {
    deliveryId: PENDING_DELIVERY,
    hook: { ref: "daemon/notify", id: "notify" },
    event: "run.finished",
    cursor: { source: "run", key: RUN, seq: 4, index: 0 },
    runId: RUN,
  });
  await journal.open(hookJournalId("daemon", "daemon"), {
    deliveryId: DAEMON_DELIVERY,
    hook: { ref: "daemon/notify", id: "notify" },
    event: "daemon.started",
    cursor: { source: "daemon", key: "boot-1", seq: 1, index: 0 },
    lifecycle: FIXTURE,
  });
  return journal;
}

interface Setup {
  hooks?: boolean;
  readOnly?: boolean;
  test?: Partial<HooksTestSource>;
}

async function setup(options: Setup = {}) {
  const { orchestrator: orc, stores } = emptyFixture();
  const append = (e: OrreryEventInput) => stores.events.append(e);
  await append({
    type: "run.created",
    runId: RUN,
    payload: {
      workflowId: "build-app",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: workspace, repo: "hooks", branch: "main" },
      vars: {},
    },
  });
  const store: HookTrustStore = openHookTrustStore(join(base, "store"));
  const journal = await journalWithDeliveries();
  const audit = new MemoryAuditSink();
  let model: HooksModel | undefined;
  const runner = (options.test?.runner as ReturnType<typeof verifiedRun> | undefined) ?? verifiedRun();

  const ownership = new OwnershipStore();
  ownership.record(RUN, "laptop");
  const credentials = new CredentialStore();
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    // Every read, configuration and runs, but not hooks.trust.
    configAll: (
      await credentials.issue({
        principal: "all-reader",
        permissions: ["config.read", "runs.read", "config.write", "runs.control"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
    // Configuration only: hook definitions yes, run activity no.
    configOnly: (
      await credentials.issue({
        principal: "config-reader",
        permissions: ["config.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const reads = new ReadModel({ orchestrator: orc });
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    ...(options.hooks === false
      ? {}
      : {
          hooksSource: {
            generation: () => ({ config: config(), workflows: [] }),
            configDir,
            trust: store,
            journal,
            acts: {
              store,
              journal,
              test: {
                slots: { limit: 1, running: 0, waiting: 0, acquire: async () => () => undefined },
                daemon: {
                  instanceId: "instance-1",
                  workspaceId: "workspace-1",
                  orreryVersion: "test",
                  protocol: "2.134",
                },
                containment: () => contained,
                // The authoritative writable-roots answer a daemon must give for a test to run.
                roots: async () => [],
                ...options.test,
                runner,
              },
            },
            onModel: (m: HooksModel) => (model = m),
          },
        }),
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orc), audit },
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
  const listen = async (token: string) => {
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
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    return frames;
  };
  /** Review then trust exactly what the review showed. */
  const trust = async (token = tokens.owner, hookRef = "daemon/notify") => {
    const review = HooksTrustResultSchema.parse((await call(token, "hooks.trust", { hookRef })).result);
    if (review.trusted) throw new Error("a review trusts nothing");
    const { hookRef: _ref, programPath: _path, ...reviewed } = review.review;
    return call(token, "hooks.trust", { hookRef, reviewed });
  };
  return { call, listen, trust, tokens, audit, journal, store, runner, model: () => model };
}

const until = (ready: () => boolean) => vi.waitFor(() => expect(ready()).toBe(true), { timeout: 5000 });

/** Every file under `dir` with a digest of its bytes. */
async function snapshot(dir: string): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const entry of await readdir(dir, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const path = join(entry.parentPath, entry.name);
    out[path] = createHash("sha256")
      .update(await readFile(path))
      .digest("hex");
  }
  return out;
}

describe("hooks.trust and hooks.revoke (#1944, 2.132)", () => {
  posixOnly("trust in two steps, exactly what was reviewed, audited by reference and digests", async () => {
    const { call, trust, tokens, audit } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.protocol).toEqual(PROTOCOL_VERSION);
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...HOOK_ACT_METHODS, HOOKS_DELIVERIES_LIST_METHOD]));
    // What a client asks before it sends the parameter: a list, not the minor (#2073).
    expect(hello.result!.hookFields).toEqual(["assurance"]);

    // Step one trusts nothing.
    const review = HooksTrustResultSchema.parse(
      (await call(tokens.owner, "hooks.trust", { hookRef: "daemon/notify" })).result,
    );
    expect(review).toMatchObject({
      trusted: false,
      review: {
        hookRef: "daemon/notify",
        definitionDigest: expect.stringMatching(/^sha256:/),
        programPath: join(configDir, "hooks", "notify.sh"),
        programDigest: expect.stringMatching(/^sha256:/),
        interpreterPath: await realpath("/bin/sh"),
      },
    });
    const before = HooksGetResultSchema.parse(
      (await call(tokens.owner, "hooks.get", { hookRef: "daemon/notify" })).result,
    );
    expect(before.hook?.trust).toEqual({ state: "untrusted", reason: "untrusted" });

    const trusted = await trust();
    expect(trusted.ok, JSON.stringify(trusted.error)).toBe(true);
    const record = HooksTrustResultSchema.parse(trusted.result);
    expect(record).toMatchObject({
      trusted: true,
      hookRef: "daemon/notify",
      trustHash: expect.stringMatching(/^sha256:/),
    });
    const after = HooksGetResultSchema.parse(
      (await call(tokens.owner, "hooks.get", { hookRef: "daemon/notify" })).result,
    );
    expect(after.hook?.trust).toEqual({ state: "trusted" });

    const lines = audit.records.filter((r) => r.operation === "hooks.trust");
    expect(lines).toEqual([
      expect.objectContaining({
        event: "operation",
        outcome: "succeeded",
        actor: expect.objectContaining({ principal: "laptop" }),
        target: {
          ref: "daemon/notify",
          trustHash: (record as { trustHash: string }).trustHash,
          programDigest: expect.stringMatching(/^sha256:/),
        },
      }),
    ]);
    // Ids and digests only: no path, argument or interpreter.
    expect(JSON.stringify(audit.records)).not.toContain("--arg-canary");
    expect(JSON.stringify(lines)).not.toContain(configDir);
  });

  posixOnly("refuses REVISION_STALE when the program changed since the review, and trusts nothing", async () => {
    const { call, tokens, audit } = await setup();
    const review = HooksTrustResultSchema.parse(
      (await call(tokens.owner, "hooks.trust", { hookRef: "daemon/notify" })).result,
    );
    if (review.trusted) throw new Error("unreachable");
    await program("notify.sh", "#!/bin/sh\necho changed\n");
    const { hookRef: _ref, programPath: _path, ...reviewed } = review.review;
    const stale = await call(tokens.owner, "hooks.trust", { hookRef: "daemon/notify", reviewed });
    expect(stale).toMatchObject({ ok: false, error: { code: "REVISION_STALE" } });
    const got = HooksGetResultSchema.parse(
      (await call(tokens.owner, "hooks.get", { hookRef: "daemon/notify" })).result,
    );
    expect(got.hook?.trust.state).toBe("untrusted");
    expect(audit.records.filter((r) => r.operation === "hooks.trust")).toEqual([
      expect.objectContaining({ outcome: "failed", code: "REVISION_STALE", target: { ref: "daemon/notify" } }),
    ]);
    // A hook the generation does not declare is refused by fixed code.
    expect(await call(tokens.owner, "hooks.trust", { hookRef: "daemon/nope" })).toMatchObject({
      ok: false,
      error: { code: "HOOK_REFUSED", details: { reason: "not-declared" } },
    });
  });

  posixOnly("revoke ends trust at once; a revoked hook will not run in a test", async () => {
    const { call, trust, tokens, audit } = await setup();
    expect((await trust()).ok).toBe(true);
    const revoked = HooksRevokeResultSchema.parse(
      (await call(tokens.owner, "hooks.revoke", { hookRef: "daemon/notify" })).result,
    );
    expect(revoked).toMatchObject({ hookRef: "daemon/notify", revoked: true });
    const got = HooksGetResultSchema.parse(
      (await call(tokens.owner, "hooks.get", { hookRef: "daemon/notify" })).result,
    );
    expect(got.hook?.trust).toEqual({ state: "untrusted", reason: "untrusted" });
    expect(
      HooksRevokeResultSchema.parse((await call(tokens.owner, "hooks.revoke", { hookRef: "daemon/notify" })).result)
        .revoked,
    ).toBe(false);
    expect(
      await call(tokens.owner, "hooks.test", { hookRef: "daemon/notify", fixture: { event: FIXTURE } }),
    ).toMatchObject({
      ok: false,
      error: { code: "HOOK_UNTRUSTED", details: { hookRef: "daemon/notify", reason: "untrusted" } },
    });
    expect(audit.records.filter((r) => r.operation === "hooks.revoke").map((r) => [r.outcome, r.target])).toEqual([
      ["succeeded", { ref: "daemon/notify" }],
      ["failed", { ref: "daemon/notify" }],
    ]);
  });

  it("are owner-only: a principal without hooks.trust is AUTH_FORBIDDEN, audited, and nothing changes", async () => {
    const { call, tokens, audit, journal } = await setup();
    const records = JSON.stringify(await journal.read(hookJournalId("run", RUN)));
    for (const token of [tokens.configAll, tokens.configOnly])
      for (const [method, params] of [
        ["hooks.trust", { hookRef: "daemon/notify" }],
        ["hooks.revoke", { hookRef: "daemon/notify" }],
        ["hooks.test", { hookRef: "daemon/notify", fixture: { event: FIXTURE } }],
        ["hooks.deliveries.retry", { deliveryId: RUN_DELIVERY }],
      ] as const)
        expect(await call(token, method, params)).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    const denied = audit.records.filter((r) => r.event === "authz.denied");
    expect(denied).toHaveLength(8);
    // Refused before the params are read: the method and the missing grant, nothing else.
    expect(new Set(denied.map((r) => r.reason))).toEqual(new Set(["missing-permission:hooks.trust"]));
    expect(JSON.stringify(await journal.read(hookJournalId("run", RUN)))).toBe(records);
  });

  posixOnly("send hooks.changed to a config.read subscriber on trust and on revoke", async () => {
    const { call, trust, listen, tokens } = await setup();
    const frames = await listen(tokens.configOnly);
    expect((await trust()).ok).toBe(true);
    await until(() => frames.filter((f) => f.method === HOOKS_CHANGED).length === 1);
    expect((await call(tokens.owner, "hooks.revoke", { hookRef: "daemon/notify" })).ok).toBe(true);
    await until(() => frames.filter((f) => f.method === HOOKS_CHANGED).length === 2);
    // A revoke that changed nothing says nothing: the next change is the third notification.
    await call(tokens.owner, "hooks.revoke", { hookRef: "daemon/notify" });
    expect((await trust()).ok).toBe(true);
    await until(() => frames.filter((f) => f.method === HOOKS_CHANGED).length >= 3);
    expect(frames.filter((f) => f.method === HOOKS_CHANGED)).toHaveLength(3);
  });
});

describe("hooks.test (#1944, 2.133)", () => {
  posixOnly("runs a trusted hook once and reports its decision; no byte of the store changes", async () => {
    const { call, trust, tokens, journal, runner } = await setup();
    expect((await trust()).ok).toBe(true);
    const storeBefore = await snapshot(join(base, "store"));
    const journalBefore = JSON.stringify(
      await Promise.all((await journal.list()).map(async (id) => [id, await journal.read(id)])),
    );
    const answer = await call(tokens.owner, "hooks.test", { hookRef: "daemon/notify", fixture: { event: FIXTURE } });
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    expect(HooksTestResultSchema.parse(answer.result)).toEqual({
      hookRef: "daemon/notify",
      deliveryId: expect.stringMatching(/^hd_/),
      event: "daemon.started",
      matched: true,
      outcome: "ok",
      decision: "continue",
      completion: "verified",
      containment: "pid-namespace",
      exitCode: 0,
      durationMs: 7,
      asOf: expect.any(String),
    });
    // The runner got the pinned copy and the envelope's bytes; the answer holds nothing it wrote.
    const [request] = runner.mock.calls[0] as unknown as [{ program: { path: string }; envelope: Uint8Array }];
    expect(request.program.path).toContain(join(base, "store"));
    expect(JSON.parse(Buffer.from(request.envelope).toString("utf8"))).toMatchObject({ event: "daemon.started" });
    for (const leak of [STDERR_CANARY, REASON_CANARY, "--arg-canary", configDir])
      expect(JSON.stringify(answer)).not.toContain(leak);
    // Not a delivery's id, and nothing recorded.
    for (const id of [RUN_DELIVERY, DAEMON_DELIVERY, PENDING_DELIVERY])
      expect((answer.result as { deliveryId: string }).deliveryId).not.toBe(id);
    expect(await snapshot(join(base, "store"))).toEqual(storeBefore);
    expect(
      JSON.stringify(await Promise.all((await journal.list()).map(async (id) => [id, await journal.read(id)]))),
    ).toBe(journalBefore);
  });

  posixOnly(
    "names the Windows route and its assurance only to a client that asks with assurance, and never as verified (#2073)",
    async () => {
      const { call, trust, tokens } = await setup({
        test: { runner: verifiedRun("observed", "job-object", "job") },
      });
      expect((await trust()).ok).toBe(true);
      const ask = { hookRef: "daemon/notify", fixture: { event: FIXTURE } };
      const older = HooksTestResultSchema.parse((await call(tokens.owner, "hooks.test", ask)).result);
      expect(older).toMatchObject({ outcome: "ok", decision: "continue", completion: "observed" });
      expect(older).not.toHaveProperty("containment");
      expect(older).not.toHaveProperty("assurance");
      const now = await call(tokens.owner, "hooks.test", { ...ask, assurance: true });
      expect(HooksTestResultSchema.parse(now.result)).toMatchObject({
        outcome: "ok",
        decision: "continue",
        completion: "observed",
        containment: "job-object",
        assurance: "job",
      });
    },
  );

  posixOnly("lists a Windows delivery's assurance only to a client that asks with assurance (#2073)", async () => {
    const { call, tokens, journal } = await setup();
    const id = hookJournalId("daemon", "boot_windows");
    const deliveryId = "hd_01JF8ZC003D3E4F5G6H7J8K9MW";
    await journal.open(id, {
      deliveryId,
      hook: { ref: "daemon/notify", id: "notify" },
      event: "daemon.started",
      cursor: { source: "daemon", key: "boot_windows", seq: 1, index: 0 },
      lifecycle: FIXTURE,
    });
    await journal.start(id, deliveryId, 1);
    await journal.settle(id, deliveryId, 1, {
      state: "failed",
      reason: "exit-code",
      outcome: { completion: "observed", assurance: "job", exitCode: 1, durationMs: 4 },
    });
    const listed = async (params: object) => {
      const answer = await call(tokens.owner, "hooks.deliveries.list", params);
      expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
      return HooksDeliveriesListResultSchema.parse(answer.result).deliveries.find((d) => d.deliveryId === deliveryId)!;
    };
    const older = await listed({});
    expect(older.completion).toBe("observed");
    expect(older).not.toHaveProperty("assurance");
    expect(await listed({ assurance: true })).toMatchObject({ completion: "observed", assurance: "job" });
    // A retry's answer names no reader, so it never carries it.
    const retried = await call(tokens.owner, "hooks.deliveries.retry", { deliveryId });
    expect(retried.ok, JSON.stringify(retried.error)).toBe(true);
    expect((retried.result as { delivery: object }).delivery).not.toHaveProperty("assurance");
  });

  posixOnly("gives no decision from an end that was only observed", async () => {
    const { call, trust, tokens } = await setup({ test: { runner: verifiedRun("observed") } });
    expect((await trust()).ok).toBe(true);
    const result = HooksTestResultSchema.parse(
      (await call(tokens.owner, "hooks.test", { hookRef: "daemon/notify", fixture: { event: FIXTURE } })).result,
    );
    expect(result).toMatchObject({ outcome: "failed", reasonCode: "completion-unverified", completion: "observed" });
    expect(result.decision).toBeUndefined();
  });

  posixOnly("refuses an untrusted hook, a host with no containment, a disabled hook and a recorded event", async () => {
    const refusing = await setup({
      test: {
        containment: () => ({ refusal: { code: "HOOK_CONTAINMENT_PLATFORM", message: "not here" } }),
      },
    });
    const fixture = { event: FIXTURE };
    // Untrusted first: nothing about the host is asked.
    expect(
      await refusing.call(refusing.tokens.owner, "hooks.test", { hookRef: "daemon/notify", fixture }),
    ).toMatchObject({ ok: false, error: { code: "HOOK_UNTRUSTED", details: { reason: "untrusted" } } });
    expect((await refusing.trust()).ok).toBe(true);
    expect(
      await refusing.call(refusing.tokens.owner, "hooks.test", { hookRef: "daemon/notify", fixture }),
    ).toMatchObject({
      ok: false,
      error: { code: "HOOK_REFUSED", details: { reason: "no-containment", refusal: "HOOK_CONTAINMENT_PLATFORM" } },
    });
    expect(await refusing.call(refusing.tokens.owner, "hooks.test", { hookRef: "daemon/off", fixture })).toMatchObject({
      ok: false,
      error: { code: "HOOK_REFUSED", details: { reason: "disabled" } },
    });
    expect(
      await refusing.call(refusing.tokens.owner, "hooks.test", {
        hookRef: "daemon/notify",
        recorded: { runId: RUN, seq: 0 },
      }),
    ).toMatchObject({ ok: false, error: { code: "HOOK_REFUSED", details: { reason: "event-unavailable" } } });
    expect(refusing.runner).not.toHaveBeenCalled();
    // Exactly one of fixture and recorded.
    expect(await refusing.call(refusing.tokens.owner, "hooks.test", { hookRef: "daemon/notify" })).toMatchObject({
      ok: false,
    });
  });

  posixOnly(
    "without an authoritative writable-roots resolver: not offered, refused, and the runner is never asked",
    async () => {
      const missing = await setup({ test: { roots: undefined } });
      expect((await missing.trust()).ok).toBe(true);
      const hello = await missing.call(missing.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
      // The other acts stay; the test, which runs the real program, is not in the method table.
      expect(hello.result!.methods).toContain("hooks.trust");
      expect(hello.result!.methods).not.toContain("hooks.test");
      expect(
        await missing.call(missing.tokens.owner, "hooks.test", {
          hookRef: "daemon/notify",
          fixture: { event: FIXTURE },
        }),
      ).toMatchObject({ ok: false, error: { code: "PROTOCOL_METHOD" } });
      // The model itself fails closed too: no fallback to the configuration's roots.
      expect(missing.model()!.testing).toBe(false);
      await expect(
        missing.model()!.test({ hookRef: "daemon/notify", fixture: { event: FIXTURE } }),
      ).rejects.toMatchObject({
        code: "HOOK_REFUSED",
        details: { hookRef: "daemon/notify", reason: "writable-roots-unavailable" },
      });
      expect(missing.runner).toHaveBeenCalledTimes(0);

      // A resolver that throws: offered, refused the same way, its message not passed on.
      const throwing = await setup({
        test: {
          roots: async () => {
            throw new Error("roots-canary");
          },
        },
      });
      expect((await throwing.trust()).ok).toBe(true);
      const answer = await throwing.call(throwing.tokens.owner, "hooks.test", {
        hookRef: "daemon/notify",
        fixture: { event: FIXTURE },
      });
      expect(answer).toMatchObject({
        ok: false,
        error: { code: "HOOK_REFUSED", details: { reason: "writable-roots-unavailable" } },
      });
      expect(JSON.stringify(answer)).not.toContain("roots-canary");
      expect(throwing.runner).toHaveBeenCalledTimes(0);
    },
  );
});

describe("hooks.deliveries.list and hooks.deliveries.retry (#1944, 2.134)", () => {
  it("lists a run's deliveries only to a caller that may read the run; ids and codes only", async () => {
    const { call, tokens } = await setup();
    const ids = async (token: string, params: Record<string, unknown> = {}) => {
      const answer = await call(token, "hooks.deliveries.list", params);
      expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
      const parsed = HooksDeliveriesListResultSchema.parse(answer.result);
      return { ids: parsed.deliveries.map((d) => d.deliveryId).sort(), text: JSON.stringify(answer.result), parsed };
    };
    const configOnly = await ids(tokens.configOnly);
    expect(configOnly.ids).toEqual([DAEMON_DELIVERY]);
    expect(configOnly.text).not.toContain(RUN);
    expect((await ids(tokens.configOnly, { runId: RUN })).ids).toEqual([]);

    const all = await ids(tokens.configAll);
    expect(all.ids).toEqual([RUN_DELIVERY, DAEMON_DELIVERY, PENDING_DELIVERY].sort());
    expect(all.parsed.deliveries.find((d) => d.deliveryId === RUN_DELIVERY)).toEqual({
      deliveryId: RUN_DELIVERY,
      hookRef: "daemon/notify",
      hookId: "notify",
      event: "run.finished",
      source: "run",
      state: "failed",
      reasonCode: "completion-unverified",
      attempts: 1,
      runId: RUN,
      openedAt: expect.any(String),
      updatedAt: expect.any(String),
      completion: "observed",
      exitCode: 0,
      durationMs: 4,
    });
    // A daemon delivery keeps its event whole in the journal; the view carries none of it, nor the boot id.
    expect(all.text).not.toContain("boot-1");
    expect(all.text).not.toContain('"payload"');
    expect((await ids(tokens.configAll, { state: "pending" })).ids).toEqual([DAEMON_DELIVERY, PENDING_DELIVERY].sort());
    const limited = await ids(tokens.configAll, { limit: 1 });
    expect([limited.ids.length, limited.parsed.truncated]).toEqual([1, true]);
  });

  it("retries a failed delivery under its own id; refuses anything else", async () => {
    const { call, listen, tokens, model } = await setup();
    const frames = await listen(tokens.configOnly);
    const retried = await call(tokens.owner, "hooks.deliveries.retry", { deliveryId: RUN_DELIVERY });
    expect(retried.ok, JSON.stringify(retried.error)).toBe(true);
    expect(HooksDeliveriesRetryResultSchema.parse(retried.result).delivery).toMatchObject({
      deliveryId: RUN_DELIVERY,
      state: "pending",
      attempts: 1,
      reopened: 1,
    });
    await until(() => frames.some((f) => f.method === HOOKS_CHANGED));
    expect(model()).toBeDefined();
    // Pending now: not failed.
    expect(await call(tokens.owner, "hooks.deliveries.retry", { deliveryId: RUN_DELIVERY })).toMatchObject({
      ok: false,
      error: { code: "REVISION_STALE" },
    });
    expect(
      await call(tokens.owner, "hooks.deliveries.retry", { deliveryId: "hd_01JFZ0000000000000000000ZZ" }),
    ).toMatchObject({
      ok: false,
      error: { code: "HOOK_REFUSED", details: { reason: "delivery-unknown" } },
    });
  });
});

describe("with the flag off, or read-only (#1944)", () => {
  it("lists none of the methods with the flag off: they answer PROTOCOL_METHOD", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const off = await setup();
    const hello = await off.call(off.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!).not.toHaveProperty("hookFields");
    for (const method of [...HOOK_ACT_METHODS, HOOKS_DELIVERIES_LIST_METHOD])
      expect(hello.result!.methods).not.toContain(method);
    for (const method of [...HOOK_ACT_METHODS, HOOKS_DELIVERIES_LIST_METHOD])
      expect(await off.call(off.tokens.owner, method, {})).toMatchObject({
        ok: false,
        error: { code: "PROTOCOL_METHOD" },
      });
  });

  it("a --read-only daemon reads deliveries and has none of the acts", async () => {
    const ro = await setup({ readOnly: true });
    const hello = await ro.call(ro.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toContain(HOOKS_DELIVERIES_LIST_METHOD);
    for (const method of HOOK_ACT_METHODS) expect(hello.result!.methods).not.toContain(method);
    expect(await ro.call(ro.tokens.owner, "hooks.trust", { hookRef: "daemon/notify" })).toMatchObject({
      ok: false,
      error: { code: "PROTOCOL_METHOD" },
    });
  });
});
