/**
 * #1944 (protocol 2.133): `testHook`, what `hooks.test` runs. A gate's answer is reported, from a
 * verified end only; an untrusted hook, a host with no containment, an event the hook does not name
 * and missing run context are refused before anything starts; nothing a hook wrote is returned.
 */
import { chmod, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { daemonHooks, parseOrreryConfig, type DeclaredHook, type LifecycleEvent } from "@orrery/core";
import type { HookCommandRequest, HookCommandResult, HookContainmentChoice } from "@orrery/agents";
import type { HookTrustCheck } from "@orrery/store";
import { testHook, type HookTestOptions } from "../src/index.js";

const posixOnly = it.skipIf(process.platform === "win32");
const RUN = "run_01JF8Z6W3K2M4N5P6Q7R8S9T0V";
const STEP = "step_01JF8Z7A1B2C3D4E5F6G7H8J9K";
const CANARY = "hook-written-canary";

let base: string;
let program: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-test-run-")));
  program = join(base, "guard.sh");
  await writeFile(program, "#!/bin/sh\nexit 0\n");
  await chmod(program, 0o755);
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true });
});

function hook(extra: Record<string, unknown> = {}): DeclaredHook {
  const config = parseOrreryConfig({
    version: 3,
    hooks: { list: [{ id: "guard", event: "tool.pre", command: { program }, ...extra }] },
  });
  return daemonHooks(config)[0]!;
}

const toolPre: LifecycleEvent = {
  version: 1,
  name: "tool.pre",
  at: "2026-12-10T21:00:00.000Z",
  runId: RUN,
  stepRunId: STEP,
  payload: {
    toolCallId: "toolu_01",
    tool: "Bash",
    kind: "execute",
    title: { text: "Run psql against the staging database", length: 37 },
    paths: [],
    decision: "allow",
    basis: "rule",
  },
};
const context = {
  run: { id: RUN, rootRunId: RUN, workflowId: "ai-sdlc", workflowVersion: "3" },
  step: { id: STEP, nodeId: "build", nodeType: "agent", attempt: 1 },
  secrets: { redactSecrets: <T>(value: T): T => value },
};

const contained: HookContainmentChoice = {
  containment: {
    kind: "pid-namespace",
    best: "verified",
    launch: () => {
      throw new Error("not launched");
    },
  },
};

function options(result: Partial<HookCommandResult>, trusted = true) {
  const runner = vi.fn(async (_request: HookCommandRequest): Promise<HookCommandResult> => ({
    outcome: "blocked",
    decision: "deny",
    reason: CANARY,
    exitCode: 2,
    signal: null,
    completion: "verified",
    containment: "pid-namespace",
    stderr: CANARY,
    scratchRemoved: true,
    durationMs: 12,
    ...result,
  }));
  const trust = {
    check: async (h: DeclaredHook): Promise<HookTrustCheck> =>
      trusted
        ? { trusted: true, ref: h.ref, trustHash: "sha256:x", program: program, programDigest: "sha256:y" }
        : { trusted: false, ref: h.ref, reason: "program-changed" },
  };
  const opts: HookTestOptions = {
    trust,
    variables: { ORRERY_CONFIG_DIR: base, ORRERY_HOOKS_DIR: join(base, "hooks") },
    roots: async () => [],
    daemon: { instanceId: "i", workspaceId: "w", orreryVersion: "test", protocol: "2.134" },
    workspaceRoot: base,
    slots: { limit: 1, running: 0, waiting: 0, acquire: async () => () => undefined },
    containment: () => contained,
    runner: runner,
  };
  return { opts, runner };
}

describe("testHook (#1944)", () => {
  posixOnly("reports a gate's decision from a verified end, and nothing the hook wrote", async () => {
    const { opts, runner } = options({});
    const result = await testHook(hook(), { event: toolPre, run: context }, opts);
    expect(result).toEqual({
      hookRef: "daemon/guard",
      deliveryId: expect.stringMatching(/^hd_[0-9A-HJKMNP-TV-Z]{26}$/),
      event: "tool.pre",
      matched: true,
      outcome: "ok",
      decision: "deny",
      completion: "verified",
      containment: "pid-namespace",
      exitCode: 2,
      durationMs: 12,
    });
    expect(JSON.stringify(result)).not.toContain(CANARY);
    // The pinned copy, the trusted digest, and the envelope for this test's own delivery id.
    const request = runner.mock.calls[0]![0];
    expect(request.program).toEqual({ path: program, digest: "sha256:y" });
    expect(request.deliveryId).toBe(result.deliveryId);
    expect(request.run).toMatchObject({ id: RUN, stepRunId: STEP });
    // Two tests never share a delivery id.
    expect((await testHook(hook(), { event: toolPre, run: context }, opts)).deliveryId).not.toBe(result.deliveryId);
  });

  posixOnly("takes no decision from an end it could not verify", async () => {
    const { opts } = options({ completion: "observed" });
    const result = await testHook(hook(), { event: toolPre, run: context }, opts);
    expect(result).toMatchObject({ outcome: "failed", reasonCode: "completion-unverified", completion: "observed" });
    expect(result.decision).toBeUndefined();
  });

  posixOnly(
    "refuses before anything starts: untrusted, no containment, an event it does not name, no context",
    async () => {
      const untrusted = options({}, false);
      await expect(testHook(hook(), { event: toolPre, run: context }, untrusted.opts)).rejects.toMatchObject({
        code: "HOOK_UNTRUSTED",
        details: { hookRef: "daemon/guard", reason: "program-changed" },
      });
      const host = options({});
      const refusing = {
        ...host.opts,
        containment: (): HookContainmentChoice => ({
          refusal: { code: "HOOK_CONTAINMENT_UNAVAILABLE", message: "none" },
        }),
      };
      await expect(testHook(hook(), { event: toolPre, run: context }, refusing)).rejects.toMatchObject({
        code: "HOOK_REFUSED",
        details: { reason: "no-containment", refusal: "HOOK_CONTAINMENT_UNAVAILABLE" },
      });
      const started: LifecycleEvent = { version: 1, name: "daemon.started", at: toolPre.at, payload: {} };
      await expect(testHook(hook(), { event: started }, host.opts)).rejects.toMatchObject({
        code: "HOOK_REFUSED",
        details: { reason: "event-not-handled" },
      });
      await expect(testHook(hook(), { event: toolPre }, host.opts)).rejects.toMatchObject({
        code: "HOOK_REFUSED",
        details: { reason: "context-unavailable" },
      });
      await expect(
        testHook(hook({ enabled: false }), { event: toolPre, run: context }, host.opts),
      ).rejects.toMatchObject({ code: "HOOK_REFUSED", details: { reason: "disabled" } });
      expect(untrusted.runner).not.toHaveBeenCalled();
      expect(host.runner).not.toHaveBeenCalled();
    },
  );

  posixOnly(
    "fails closed without an authoritative writable-roots check: missing or throwing, nothing runs",
    async () => {
      // Missing: no fallback to the configuration's roots; the runner is never asked.
      const missing = options({});
      const { roots: _roots, ...withoutRoots } = missing.opts;
      await expect(
        testHook(hook(), { event: toolPre, run: context }, withoutRoots as HookTestOptions),
      ).rejects.toMatchObject({
        code: "HOOK_REFUSED",
        details: { hookRef: "daemon/guard", reason: "writable-roots-unavailable" },
      });
      await expect(
        testHook(hook(), { event: toolPre, run: context }, { ...missing.opts, roots: undefined }),
      ).rejects.toMatchObject({ code: "HOOK_REFUSED", details: { reason: "writable-roots-unavailable" } });
      expect(missing.runner).toHaveBeenCalledTimes(0);

      // Throwing: the same refusal, and its message is not passed on.
      const throwing = options({});
      const broken = {
        ...throwing.opts,
        roots: async (): Promise<never> => {
          throw new Error(CANARY);
        },
      };
      const error = await testHook(hook(), { event: toolPre, run: context }, broken).catch((e: unknown) => e);
      expect(error).toMatchObject({ code: "HOOK_REFUSED", details: { reason: "writable-roots-unavailable" } });
      expect(JSON.stringify(error)).not.toContain(CANARY);
      expect(throwing.runner).toHaveBeenCalledTimes(0);

      // With the resolver: it runs, once.
      const present = options({});
      await expect(testHook(hook(), { event: toolPre, run: context }, present.opts)).resolves.toMatchObject({
        outcome: "ok",
      });
      expect(present.runner).toHaveBeenCalledTimes(1);
    },
  );

  it("refuses with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { opts } = options({});
    await expect(testHook({} as DeclaredHook, { event: toolPre }, opts)).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});
