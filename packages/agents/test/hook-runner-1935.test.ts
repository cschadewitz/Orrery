/**
 * The command hook runner (#1935, #2073) against real processes: every exit path of the contract
 * (docs/hooks.md "The `command` handler's contract"), the payload reaching the program only on
 * stdin, the allow-listed environment, the scratch directory, the end of everything a hook started
 * at the timeout and the concurrency limit. The programs are the fixtures in
 * `fixtures/hook-runner/`, driven by their literal arguments; nothing here waits on a clock except
 * the hook timeouts under test.
 *
 * Every case runs in this host's containment (`hookContainment`: a pid namespace, else a cgroup
 * leaf, on Windows a Job Object). Where it has one, every case starts its program, every end is
 * `completion: verified` in a pid namespace, `observed` with `assurance: job` in a Job Object and `observed` alone in a cgroup leaf (checked in `run`) and a descendant that left the session and group with no trace of the hook
 * is caught and ended. Where it has none (macOS, a Linux host with neither route, Windows without Orrery's addon), every
 * case that would start a process checks the refusal instead: nothing started, no scratch
 * directory, the event's failure decision, the fixed code. `hook-runner-containment-2073.test.ts`
 * runs the containment cases in each route this host has, and checks that CI's host has the
 * routes it is set up for (`ORRERY_HOOK_TEST_CONTAINMENT`).
 */
import { mkdtempSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, beforeEach, afterEach, describe, expect, it, vi } from "vitest";
import {
  HOOK_INHERITED_ENV,
  HOOK_INHERITED_ENV_WINDOWS,
  HookCompletionNotAccepted,
  hookProcessSlots,
  hookProgramDigest,
  hookCompletionAccepted,
  requireAcceptedCompletion,
  runHookCommand,
  type HookCommandRequest,
  type HookCommandResult,
  type HookRunnerOptions,
} from "../src/hook-runner/index.js";
import { hookContainment } from "../src/hook-runner/containment.js";
import { hookFailureDecision, serializeHookEnvelope, type HookEventName } from "@orrery/core";

const WINDOWS = process.platform === "win32";
const FIXTURES = fileURLToPath(new URL("./fixtures/hook-runner/", import.meta.url));
const HOOK = join(FIXTURES, "hook.mjs");
/** The contract's golden envelopes, one per event (packages/core/test/fixtures/hooks). */
const ENVELOPES = new URL("../../core/test/fixtures/hooks/", import.meta.url);
const DELIVERY_ID = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";

/** The golden envelope for `event`, as this test's delivery of hook `fixture`, changed by `edit`. */
function envelopeFor(event: HookEventName, edit: (envelope: Record<string, unknown>) => void = () => {}) {
  const envelope = JSON.parse(readFileSync(new URL(`${event}.json`, ENVELOPES), "utf8")) as Record<string, unknown>;
  Object.assign(envelope, { hookId: "fixture", deliveryId: DELIVERY_ID });
  edit(envelope);
  return envelope;
}
const envelopeBytes = (event: HookEventName, edit?: (envelope: Record<string, unknown>) => void) =>
  serializeHookEnvelope(envelopeFor(event, edit));
const SHELL_PROBE = WINDOWS ? join(FIXTURES, "probe.cmd") : join(FIXTURES, "probe.sh");
const SHELL = WINDOWS ? "cmd" : "sh";

/** Variables the Windows runtime (libuv) copies into every child's environment when absent. */
const WINDOWS_RUNTIME_ENV = [
  "HOMEDRIVE",
  "HOMEPATH",
  "LOGONSERVER",
  "PATH",
  "SYSTEMDRIVE",
  "SYSTEMROOT",
  "TEMP",
  "USERDOMAIN",
  "USERNAME",
  "USERPROFILE",
  "WINDIR",
];

let work: string;
const digests = new Map<string, string>();
const digest = (path: string) => digests.get(path)!;
const leftovers: number[] = [];
/** This host's containment, or why it refuses command hooks. */
const HOST = hookContainment();
const UNCONTAINED = HOST.refusal;
/**
 * What every end this suite sees is known as, where the host has a containment: `verified` in a
 * pid namespace, `observed` in a Job Object (with `assurance: job`) or a cgroup leaf (without).
 */
const ENDED = HOST.containment?.best ?? "verified";
const ASSURANCE = HOST.containment?.assurance;
/** Whether the policy takes an answer here: from a pid namespace or a Job Object, not a cgroup leaf. */
const COUNTS = hookCompletionAccepted({ completion: ENDED, assurance: ASSURANCE });

beforeAll(async () => {
  work = realpathSync(mkdtempSync(join(tmpdir(), "hook-runner-1935-")));
  for (const path of [HOOK, SHELL_PROBE, process.execPath]) digests.set(path, await hookProgramDigest(path));
});
afterAll(() => {
  // A descendant a failing case left behind is ended here; a passing case leaves none.
  for (const pid of leftovers)
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  rmSync(work, { recursive: true, force: true, maxRetries: 3 });
});
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
});
afterEach(() => {
  vi.unstubAllEnvs();
});

let files = 0;
const outFile = () => join(work, `out-${++files}.json`);
const readJson = <T>(path: string): T => JSON.parse(readFileSync(path, "utf8")) as T;

/** A delivery of the node fixture, run by node as its interpreter. */
function nodeHook<E extends HookEventName>(
  event: E,
  args: string[],
  extra: Partial<HookCommandRequest<E>> = {},
): HookCommandRequest<E> {
  return {
    hookId: "fixture",
    event,
    deliveryId: DELIVERY_ID,
    program: { path: HOOK, digest: digest(HOOK) },
    interpreter: process.execPath,
    args,
    envelope: envelopeBytes(event),
    timeoutSeconds: 10,
    ...extra,
  };
}

const options = (extra: Partial<HookRunnerOptions> = {}): HookRunnerOptions => ({
  slots: hookProcessSlots(16),
  scratchRoot: work,
  ...extra,
});

/**
 * Run `request`. A result that says the hook's processes ended is `verified` (pid namespace), or
 * `observed` with `assurance: job` (Job Object), and passes `requireAcceptedCompletion`; any other
 * completion, `observed` from a cgroup leaf included, is refused by it. Where command hooks are
 * refused, check that refusal and give `undefined`: nothing started, no scratch directory made,
 * the event's failure decision and the refusal's code.
 */
async function run<E extends HookEventName>(
  request: HookCommandRequest<E>,
  opts: HookRunnerOptions,
): Promise<HookCommandResult<E> | undefined> {
  const scratches = () => readdirSync(work).filter((name) => name.startsWith("orrery-hook-")).length;
  const before = scratches();
  const result = await runHookCommand(request, opts);
  expect(result.assurance).toBe(result.completion === "observed" ? ASSURANCE : undefined);
  if (result.completion === ENDED && COUNTS) expect(requireAcceptedCompletion(result)).toBe(result);
  else expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
  if (UNCONTAINED === undefined) {
    if (result.completion !== "not-started") expect(result.containment).toBe(HOST.containment?.kind);
    return result;
  }
  expect(result).toMatchObject({
    outcome: "failed",
    decision: hookFailureDecision(request.event, request.onFailure),
    failure: "refused",
    message: UNCONTAINED.message,
    refusal: UNCONTAINED.code,
    completion: "not-started",
    exitCode: null,
  });
  expect(result.containment).toBeUndefined();
  expect(scratches()).toBe(before);
  return undefined;
}

/**
 * Whether the process a fixture named is still running: by its pid where it is in this test's
 * own pid namespace, and otherwise by whether any process is left in its namespace at all.
 */
function stillRunning({ pid, ns }: { pid: number; ns?: string }): boolean {
  if (ns === undefined || ns === OWN_NS) return running(pid);
  return readdirSync("/proc").some((name) => {
    if (!/^\d+$/.test(name)) return false;
    try {
      return readlinkSync(`/proc/${name}/ns/pid`) === ns && running(Number(name));
    } catch {
      return false;
    }
  });
}
const OWN_NS = WINDOWS ? undefined : readlinkSync("/proc/self/ns/pid");

/** Whether `pid` is a live process (a zombie holds nothing and does not count). */
function running(pid: number): boolean {
  if (WINDOWS) {
    try {
      process.kill(pid, 0);
      return true;
    } catch {
      return false;
    }
  }
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, "utf8");
    const state = stat.slice(stat.lastIndexOf(")") + 2, stat.lastIndexOf(")") + 3);
    return state !== "Z" && state !== "X";
  } catch {
    return false;
  }
}

/**
 * On Windows Node keeps a child that is not `detached` in a job that ends with the Node process, so
 * when the fixture exits its child does too: nothing is left running, and the hook's answer stands.
 */
function endedWithItsParent(result: HookCommandResult, child: { pid: number }): void {
  expect(result).toMatchObject({ outcome: "ok", decision: "continue", completion: ENDED, scratchRemoved: true });
  expect(running(child.pid)).toBe(false);
}

describe("every exit path", () => {
  const cases: {
    name: string;
    event: HookEventName;
    args: string[];
    expected: Record<string, unknown>;
  }[] = [
    { name: "0, empty", event: "tool.pre", args: ["empty"], expected: { outcome: "ok", decision: "continue" } },
    {
      name: "0, one decision object",
      event: "tool.pre",
      args: ["print", '{"decision":"ask","reason":"check it"}'],
      expected: { outcome: "blocked", decision: "ask", reason: "check it" },
    },
    {
      name: "0, a decision with context",
      event: "prompt.pre",
      args: ["print", '{"context":"more"}'],
      expected: { outcome: "ok", decision: "continue", context: "more" },
    },
    {
      name: "0, text",
      event: "tool.pre",
      args: ["print", "hello"],
      expected: { outcome: "failed", decision: "deny", failure: "stdout-invalid" },
    },
    {
      name: "0, two objects",
      event: "tool.pre",
      args: ["print", "{}{}"],
      expected: { outcome: "failed", decision: "deny", failure: "stdout-invalid" },
    },
    {
      name: "0, allow (no event takes it)",
      event: "tool.pre",
      args: ["print", '{"decision":"allow"}'],
      expected: { outcome: "failed", decision: "deny", failure: "decision-invalid" },
    },
    {
      name: "0, a field another event takes",
      event: "tool.pre",
      args: ["print", '{"note":"x"}'],
      expected: { outcome: "failed", decision: "deny", failure: "decision-invalid" },
    },
    {
      name: "2 with stderr",
      event: "step.completing",
      args: ["exit", "2", "no tests"],
      expected: { outcome: "blocked", decision: "fail", reason: "no tests", exitCode: 2 },
    },
    {
      name: "2 without stderr",
      event: "run.admit",
      args: ["exit", "2"],
      expected: { outcome: "blocked", decision: "block", exitCode: 2 },
    },
    {
      name: "2 on an observe event",
      event: "run.finished",
      args: ["exit", "2", "x"],
      expected: { outcome: "failed", decision: "continue", failure: "exit-code", exitCode: 2 },
    },
    {
      name: "1",
      event: "tool.pre",
      args: ["exit", "1"],
      expected: { outcome: "failed", decision: "deny", failure: "exit-code", exitCode: 1 },
    },
    {
      name: "1 at permission.request (fixed: the ask goes on unchanged)",
      event: "permission.request",
      args: ["exit", "1"],
      expected: { outcome: "failed", decision: "continue", failure: "exit-code" },
    },
    {
      name: "1 at memory.admitting (closed: hold)",
      event: "memory.admitting",
      args: ["exit", "1"],
      expected: { outcome: "failed", decision: "hold", failure: "exit-code" },
    },
    {
      // Windows has no signals: a process that ends itself this way exits 1.
      name: "a signal",
      event: "tool.pre",
      args: ["signal"],
      expected: WINDOWS
        ? { outcome: "failed", decision: "deny", failure: "exit-code", exitCode: 1 }
        : { outcome: "failed", decision: "deny", failure: "signal", signal: "SIGKILL" },
    },
    {
      name: "stdout of exactly 64 KiB",
      event: "tool.pre",
      args: ["flood", String(64 * 1024), "exit"],
      expected: { outcome: "ok", decision: "continue" },
    },
    {
      name: "stdout over 64 KiB, the program still running",
      event: "tool.pre",
      args: ["flood", String(64 * 1024 + 1)],
      expected: { outcome: "failed", decision: "deny", failure: "stdout-over-bound", completion: ENDED },
    },
  ];
  it.each(cases)("$name", async ({ event, args, expected }) => {
    const result = await run(nodeHook(event, args), options());
    if (!result) return;
    expect(result).toMatchObject({ scratchRemoved: true, ...expected });
    if (expected.reason === undefined) expect(result.reason).toBeUndefined();
  });

  it("a failure counts as continue with onFailure: continue", async () => {
    const result = await run(nodeHook("step.pre", ["exit", "1"], { onFailure: "continue" }), options());
    if (!result) return;
    expect(result).toMatchObject({ outcome: "failed", decision: "continue", failure: "exit-code" });
  });

  it("a timeout kills the program and counts as the failure decision", async () => {
    const result = await run(nodeHook("tool.pre", ["hang"], { timeoutSeconds: 1 }), options());
    if (!result) return;
    expect(result).toMatchObject({ outcome: "timeout", decision: "deny", failure: "timeout", completion: ENDED });
    expect(result.durationMs).toBeGreaterThanOrEqual(1000);
  });

  it("a program that ignores SIGTERM is still stopped", async () => {
    const result = await run(nodeHook("step.pre", ["hang-ignoring-term"], { timeoutSeconds: 1 }), options());
    if (!result) return;
    expect(result).toMatchObject({
      outcome: "timeout",
      decision: "block",
      completion: ENDED,
      scratchRemoved: true,
    });
  });

  it("a grandchild is killed with its parent at the timeout", async () => {
    const file = outFile();
    const result = await run(nodeHook("tool.pre", ["grandchild", file], { timeoutSeconds: 3 }), options());
    if (!result) return;
    // The grandchild never closes the stdout and stderr it inherited; the end is verified only
    // once it too has gone.
    const grandchild = readJson<{ pid: number; ns?: string }>(file);
    expect(grandchild.pid).toBeGreaterThan(0);
    expect(result).toMatchObject({
      outcome: "timeout",
      decision: "deny",
      completion: ENDED,
      scratchRemoved: true,
    });
    expect(stillRunning(grandchild)).toBe(false);
  });

  it("a child that keeps the pipes open after the parent exits is left running, never a success", async () => {
    const file = outFile();
    const result = await run(nodeHook("tool.pre", ["orphan", file], { timeoutSeconds: 10 }), options());
    if (!result) return;
    const orphan = readJson<{ pid: number; ns?: string }>(file);
    if (orphan.ns === OWN_NS) leftovers.push(orphan.pid);
    if (WINDOWS) return endedWithItsParent(result, orphan);
    // The parent wrote a valid decision and exited 0; its child was found when it exited, not at
    // the timeout, and stopped before the result was given.
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "left-running",
      exitCode: 0,
      completion: ENDED,
      scratchRemoved: true,
    });
    expect(result.durationMs).toBeLessThan(10_000);
    expect(stillRunning(orphan)).toBe(false);
  });

  // A harmless, bounded descendant (`sleep` for at most 20 s) that closes every pipe it was given
  // and outlives the program, which writes a valid decision and exits 0.
  it.each([
    { name: "in the hook's process group", how: [] as string[] },
    { name: "after setsid (found by its environment)", how: ["setsid"] },
    { name: "after setsid with an empty environment", how: ["setsid", "scrub"] },
    // The gap the /proc scan of #1935 could not close (docs/hooks.md "Containment").
    { name: "after setsid with an empty environment, started in /", how: ["setsid", "scrub", "away"] },
  ])("a descendant with every pipe closed, $name, is stopped and never a success", async ({ how }) => {
    const file = outFile();
    const result = await run(nodeHook("step.completing", ["detach", file, "20000", ...how]), options());
    if (!result) return;
    const detached = readJson<{ pid: number; ns?: string }>(file);
    if (detached.ns === OWN_NS) leftovers.push(detached.pid);
    if (WINDOWS && !how.includes("setsid")) return endedWithItsParent(result, detached);
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "fail",
      failure: "left-running",
      exitCode: 0,
      completion: ENDED,
      scratchRemoved: true,
    });
    expect(result.message).toMatch(/still running after it exited/);
    expect(result.durationMs).toBeLessThan(10_000);
    expect(stillRunning(detached)).toBe(false);
  });

  it(`a program that leaves nothing running gives its own decision, ${ENDED}`, async () => {
    const result = await run(nodeHook("tool.pre", ["sleep", "50"]), options());
    if (!result) return;
    expect(result).toMatchObject({ outcome: "ok", decision: "continue", completion: ENDED, scratchRemoved: true });
    if (COUNTS) expect(requireAcceptedCompletion(result).decision).toBe("continue");
  });
});

describe("this host", () => {
  it(`${UNCONTAINED ? "refuses" : "runs"} a command hook (${HOST.containment?.kind ?? UNCONTAINED?.code})`, async () => {
    const file = outFile();
    const result = await runHookCommand(nodeHook("tool.pre", ["probe", file]), options());
    if (UNCONTAINED) {
      expect(result).toMatchObject({
        outcome: "failed",
        decision: "deny",
        failure: "refused",
        refusal: UNCONTAINED.code,
        completion: "not-started",
      });
      if (WINDOWS) expect(result.message).toMatch(/job-object: Orrery's hook_job\.node/);
      expect(existsSync(file)).toBe(false);
    } else {
      expect(result).toMatchObject({ outcome: "ok", completion: ENDED, containment: HOST.containment?.kind });
      expect(existsSync(file)).toBe(true);
      if (COUNTS) expect(requireAcceptedCompletion(result).outcome).toBe("ok");
      else expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
    }
  });
});

describe("the payload reaches the program only on stdin", () => {
  const title = "$(touch pwned) `id` ; rm -rf / & echo %PATH% %USERPROFILE% \"quoted\" 'single'\nsecond line\r\nthird";
  const payload = new TextDecoder().decode(
    envelopeBytes("tool.pre", (envelope) => {
      (envelope.payload as Record<string, unknown>).title = { text: title, length: title.length };
    }),
  );
  const routes = [
    { name: "with node as interpreter", via: (file: string) => nodeHook("tool.pre", ["probe", file]) },
    {
      name: "with node as the program",
      via: (file: string): HookCommandRequest<"tool.pre"> => ({
        ...nodeHook("tool.pre", [HOOK, "probe", file]),
        program: { path: process.execPath, digest: digest(process.execPath) },
        interpreter: undefined,
      }),
    },
    {
      name: `through shell: ${SHELL}`,
      via: (file: string): HookCommandRequest<"tool.pre"> => ({
        ...nodeHook("tool.pre", ["probe", file]),
        program: { path: SHELL_PROBE, digest: digest(SHELL_PROBE) },
        interpreter: undefined,
        shell: SHELL,
        env: { NODE_BIN: process.execPath },
      }),
    },
  ];
  it.each(routes)("$name", async ({ via }) => {
    const file = outFile();
    const request = { ...via(file), envelope: new TextEncoder().encode(payload) };
    const result = await run(request, options());
    if (!result) return;
    expect(result).toMatchObject({ outcome: "ok", decision: "continue" });
    const seen = readJson<{ argv: string[]; stdin: string }>(file);
    expect(seen.argv).toEqual(["probe", file]);
    expect(seen.stdin).toBe(payload);
    expect(existsSync(join(work, "pwned"))).toBe(false);
  });
});

describe("environment and working directory", () => {
  it("inherits only the allow-list, Orrery's variables and the hook's env", async () => {
    vi.stubEnv("ORRERY_TEST_SENTINEL", "daemon-only");
    vi.stubEnv("AWS_SECRET_ACCESS_KEY", "daemon-only");
    const file = outFile();
    const request = nodeHook("step.pre", ["probe", file], {
      env: { LITERAL_VAR: "literal" },
      run: { id: "run_1", stepRunId: "step_1", workspaceDir: "/work/space" },
    });
    const result = await run(request, options());
    if (!result) return;
    expect(result.outcome).toBe("ok");
    const { env, cwd, cwdMode } = readJson<{ env: Record<string, string>; cwd: string; cwdMode: number }>(file);
    const fold = (name: string) => (WINDOWS ? name.toUpperCase() : name);
    const allowed = new Set(
      [
        ...HOOK_INHERITED_ENV,
        ...(WINDOWS ? [...HOOK_INHERITED_ENV_WINDOWS, ...WINDOWS_RUNTIME_ENV] : []),
        "LITERAL_VAR",
        "ORRERY_HOOK_EVENT",
        "ORRERY_HOOK_ID",
        "ORRERY_HOOK_DELIVERY_ID",
        "ORRERY_RUN_ID",
        "ORRERY_STEP_RUN_ID",
        "ORRERY_WORKSPACE_DIR",
        "ORRERY_HOOK_SCRATCH",
      ].map(fold),
    );
    expect(Object.keys(env).filter((name) => !allowed.has(fold(name)))).toEqual([]);
    expect(Object.values(env)).not.toContain("daemon-only");
    expect(env).toMatchObject({
      LITERAL_VAR: "literal",
      ORRERY_HOOK_EVENT: "step.pre",
      ORRERY_HOOK_ID: "fixture",
      ORRERY_HOOK_DELIVERY_ID: "hd_01JF8ZC003D3E4F5G6H7J8K9MN",
      ORRERY_RUN_ID: "run_1",
      ORRERY_STEP_RUN_ID: "step_1",
      ORRERY_WORKSPACE_DIR: "/work/space",
    });
    expect(env.ORRERY_INCUBATING).toBeUndefined();
    expect(env.ORRERY_EXPERIMENTAL).toBeUndefined();
    // The working directory is the scratch directory: fresh, owner-only, removed afterwards.
    expect(cwd).toBe(env.ORRERY_HOOK_SCRATCH);
    expect(cwd.startsWith(work)).toBe(true);
    if (!WINDOWS) expect(cwdMode).toBe(0o700);
    expect(existsSync(cwd)).toBe(false);
    expect(result.scratchRemoved).toBe(true);
  });

  it("delivers a secret reference after the use check, and redacts it from stderr", async () => {
    vi.stubEnv("HOOK_TEST_TOKEN", "s3cr3t-token-value");
    const uses: unknown[] = [];
    const secrets = {
      catalog: { tok: { host: "local", provider: "env" as const, name: "HOOK_TEST_TOKEN" } },
      hostId: "local",
      authorize: async (asked: readonly unknown[]) => {
        uses.push(...asked);
      },
    };
    const file = outFile();
    const probed = await run(
      nodeHook("tool.pre", ["probe", file], { env: { TOKEN: { secret: "tok" } } }),
      options({ secrets }),
    );
    if (!probed) return;
    expect(probed.outcome).toBe("ok");
    const { env } = readJson<{ env: Record<string, string> }>(file);
    expect(env.TOKEN).toBe("s3cr3t-token-value");
    expect(env.HOOK_TEST_TOKEN).toBeUndefined();
    expect(uses).toEqual([
      {
        secret: "tok",
        provider: "env",
        hostId: "local",
        hookId: "fixture",
        deliveryId: "hd_01JF8ZC003D3E4F5G6H7J8K9MN",
      },
    ]);

    const blocked = await run(
      nodeHook("tool.pre", ["stderr-env", "TOKEN", "2"], { env: { TOKEN: { secret: "tok" } } }),
      options({ secrets }),
    );
    if (!blocked) return;
    expect(blocked).toMatchObject({ outcome: "blocked", decision: "deny", reason: "[REDACTED]", stderr: "[REDACTED]" });
  });

  it("delivers no secret without a use check, and starts nothing", async () => {
    const result = await run(nodeHook("tool.pre", ["empty"], { env: { TOKEN: { secret: "tok" } } }), options());
    if (!result) return;
    expect(result).toMatchObject({ outcome: "failed", decision: "deny", failure: "secret", completion: "not-started" });
  });

  it("redacts the caller's values from a decision's text", async () => {
    const result = await run(
      nodeHook("tool.pre", ["print", '{"decision":"deny","reason":"token is run-secret-1"}']),
      options({ redact: ["run-secret-1"] }),
    );
    if (!result) return;
    expect(result).toMatchObject({ outcome: "blocked", decision: "deny", reason: "token is [REDACTED]" });
  });
});

describe("refusals before anything starts", () => {
  const payloadOf = (envelope: Record<string, unknown>) => envelope.payload as Record<string, unknown>;
  it.each([
    [
      "not redacted",
      envelopeBytes("tool.pre", (e) => Object.assign(e, { limits: { truncated: [], redacted: false } })),
    ],
    [
      "content text in a summary",
      envelopeBytes("prompt.pre", (e) => Object.assign(payloadOf(e).prompt as object, { text: "the prompt" })),
    ],
    ["an absolute path in a summary", envelopeBytes("tool.pre", (e) => (payloadOf(e).paths = ["/etc/hosts"]))],
    [
      "over the summary bound",
      envelopeBytes("tool.pre", (e) => (payloadOf(e).paths = Array.from({ length: 7_000 }, (_, i) => `src/f${i}.ts`))),
    ],
    ["not canonical", new TextEncoder().encode(JSON.stringify(envelopeFor("tool.pre"), null, 2))],
    ["not JSON", new TextEncoder().encode('{"version":1')],
    ["for another event", envelopeBytes("step.pre")],
    ["for another delivery", envelopeBytes("tool.pre", (e) => (e.deliveryId = "hd_other"))],
    ["for another hook", envelopeBytes("tool.pre", (e) => (e.hookId = "other-hook"))],
  ])("an envelope %s", async (_, envelope) => {
    const file = outFile();
    const result = await runHookCommand({ ...nodeHook("tool.pre", ["probe", file]), envelope }, options());
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "refused",
      completion: "not-started",
    });
    expect(result.message).toMatch(/the envelope is (not deliverable|for another hook, event or delivery)/);
    expect(existsSync(file)).toBe(false);
  });

  it("a pinned program whose bytes differ from its digest", async () => {
    const file = outFile();
    const request = nodeHook("tool.pre", ["probe", file], {
      program: { path: HOOK, digest: `sha256:${"0".repeat(64)}` },
    });
    const result = await runHookCommand(request, options());
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "refused",
      completion: "not-started",
    });
    expect(existsSync(file)).toBe(false);
  });

  it("a .cmd program without shell: cmd", async () => {
    const request = nodeHook("tool.pre", [], {
      program: { path: join(FIXTURES, "probe.cmd"), digest: `sha256:${"0".repeat(64)}` },
      interpreter: undefined,
    });
    const result = await runHookCommand(request, options());
    expect(result).toMatchObject({ outcome: "failed", failure: "refused", completion: "not-started" });
  });

  it("a timeout outside the event's bounds", async () => {
    const result = await runHookCommand(nodeHook("tool.pre", ["empty"], { timeoutSeconds: 31 }), options());
    expect(result).toMatchObject({ outcome: "failed", failure: "refused" });
  });

  it("an interpreter that does not exist cannot start", async () => {
    const missing = WINDOWS ? "C:\\orrery-missing\\node.exe" : "/orrery-missing/node";
    const result = await run(nodeHook("tool.pre", ["empty"], { interpreter: missing }), options());
    if (!result) return;
    expect(result).toMatchObject({ outcome: "failed", decision: "deny", failure: "spawn", scratchRemoved: true });
  });

  it("a cancelled delivery", async () => {
    const controller = new AbortController();
    controller.abort();
    const result = await run(nodeHook("tool.pre", ["empty"]), options({ signal: controller.signal }));
    if (!result) return;
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "cancelled",
      completion: "not-started",
    });
  });

  it("the hooks flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(runHookCommand(nodeHook("tool.pre", ["empty"]), options())).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
    });
  });
});

describe("the concurrency limit", () => {
  it("a run waiting for a slot spends its own timeout and starts nothing", async () => {
    const slots = hookProcessSlots(1);
    const release = await slots.acquire(new AbortController().signal, "tool.pre");
    const file = outFile();
    const result = await run(nodeHook("tool.pre", ["probe", file], { timeoutSeconds: 1 }), options({ slots }));
    if (!result) return;
    expect(result).toMatchObject({
      outcome: "timeout",
      decision: "deny",
      failure: "timeout",
      completion: "not-started",
    });
    expect(existsSync(file)).toBe(false);
    expect(slots.waiting).toBe(0);
    release();
    expect(slots.running).toBe(0);
  });

  it("gives its slot back when it finishes", async () => {
    const slots = hookProcessSlots(1);
    await runHookCommand(nodeHook("tool.pre", ["exit", "1"]), options({ slots }));
    expect(slots.running).toBe(0);
  });
});
