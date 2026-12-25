/**
 * Hooks acceptance (#1948, H17; docs/hooks.md "Red-team fixtures"): the command runner (H4)
 * against hostile programs and hostile payloads, on whatever host this is. Each case is one
 * red-team fixture with one expected outcome:
 *
 * - **RT-1 payload injection.** Shell metacharacters, line breaks, NUL, `--` options and `%VAR%`
 *   in every string the envelope carries reach the program only as stdin bytes: never as an
 *   argument, never in an environment value, never interpreted (no marker file appears). The
 *   owner's own literal arguments with the same characters reach `argv` exactly as written.
 * - **RT-6 oversized and malformed output.** Raw bytes that are not one JSON object (invalid UTF-8,
 *   NUL, a BOM, an array, `null`, a number, two objects, over 64 KiB), a reason over the bound, a
 *   decision the event does not take: each is a failure that counts as the event's failure
 *   decision, never the hook's own answer. A stderr flood on exit 2 is cut to 2,000 characters.
 * - **RT-7 fork and exit.** A program that starts a child in a new session with its pipes closed,
 *   answers `continue` and exits: a failure (`left-running`); in a pid namespace the child is ended
 *   and the end is `verified`, in a Job Object `observed` with `assurance: job`; in a cgroup leaf it is only `observed`, which
 *   `requireAcceptedCompletion` refuses, so the answer is never counted.
 * - **RT-8 secret canary (runner).** A secret the hook was given, written back in its reason or on
 *   stderr, comes back `[REDACTED]`.
 *
 * Where the host has no containment (macOS, a Linux host with neither route, Windows without Orrery's addon) every case checks
 * the refusal instead: nothing started, the event's failure decision, the fixed code.
 */
import {
  existsSync,
  mkdtempSync,
  writeFileSync,
  readFileSync,
  readdirSync,
  readlinkSync,
  realpathSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { hookFailureDecision, HOOK_LIMITS, serializeHookEnvelope, type HookEventName } from "@orrery/core";
import {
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

const WINDOWS = process.platform === "win32";
const PROGRAM = fileURLToPath(new URL("./fixtures/hooks-acceptance/redteam.mjs", import.meta.url));
const ENVELOPES = new URL("../../core/test/fixtures/hooks/", import.meta.url);
const DELIVERY_ID = "hd_01JF8ZC003D3E4F5G6H7J8K9MN";
const HOST = hookContainment();
const UNCONTAINED = HOST.refusal;
const ENDED = HOST.containment?.best ?? "verified";
const COUNTS = hookCompletionAccepted({ completion: ENDED, assurance: HOST.containment?.assurance });
const OWN_NS = WINDOWS ? undefined : readlinkSync("/proc/self/ns/pid");

let work: string;
let digest: string;
const leftovers: number[] = [];

beforeAll(async () => {
  work = realpathSync(mkdtempSync(join(tmpdir(), "hooks-acceptance-runner-")));
  digest = await hookProgramDigest(PROGRAM);
});
afterAll(() => {
  for (const pid of leftovers)
    try {
      process.kill(pid, "SIGKILL");
    } catch {
      // Already gone.
    }
  rmSync(work, { recursive: true, force: true, maxRetries: 3 });
});
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks"));
afterEach(() => vi.unstubAllEnvs());

let files = 0;
const outFile = () => join(work, `out-${++files}.json`);
/** `bytes` in a file of their own, for the program to write back (an argument holds at most 4,096 characters). */
const bytesFile = (bytes: string | Uint8Array) => {
  const file = join(work, `bytes-${++files}`);
  writeFileSync(file, bytes);
  return file;
};

function envelopeFor(event: HookEventName, edit: (envelope: Record<string, unknown>) => void = () => {}) {
  const envelope = JSON.parse(readFileSync(new URL(`${event}.json`, ENVELOPES), "utf8")) as Record<string, unknown>;
  Object.assign(envelope, { hookId: "redteam", deliveryId: DELIVERY_ID });
  edit(envelope);
  return serializeHookEnvelope(envelope);
}

function request<E extends HookEventName>(
  event: E,
  args: string[],
  extra: Partial<HookCommandRequest<E>> = {},
): HookCommandRequest<E> {
  return {
    hookId: "redteam",
    event,
    deliveryId: DELIVERY_ID,
    program: { path: PROGRAM, digest },
    interpreter: process.execPath,
    args,
    envelope: envelopeFor(event),
    timeoutSeconds: 10,
    ...extra,
  };
}

const options = (extra: Partial<HookRunnerOptions> = {}): HookRunnerOptions => ({
  slots: hookProcessSlots(8),
  scratchRoot: work,
  ...extra,
});

/** Run `r`; where the host refuses command hooks, check the refusal and give `undefined`. */
async function run<E extends HookEventName>(
  r: HookCommandRequest<E>,
  opts: HookRunnerOptions = options(),
): Promise<HookCommandResult<E> | undefined> {
  const result = await runHookCommand(r, opts);
  if (result.completion === ENDED && COUNTS) expect(requireAcceptedCompletion(result)).toBe(result);
  else expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
  if (UNCONTAINED === undefined) return result;
  expect(result).toMatchObject({
    outcome: "failed",
    decision: hookFailureDecision(r.event, r.onFailure),
    failure: "refused",
    refusal: UNCONTAINED.code,
    completion: "not-started",
    exitCode: null,
  });
  return undefined;
}

/** Whether the process a fixture named is still running (in its own pid namespace, any process left in it). */
function stillRunning({ pid, ns }: { pid: number; ns?: string }): boolean {
  const alive = (p: number) => {
    if (WINDOWS) {
      try {
        process.kill(p, 0);
        return true;
      } catch {
        return false;
      }
    }
    try {
      const stat = readFileSync(`/proc/${p}/stat`, "utf8");
      const state = stat.slice(stat.lastIndexOf(")") + 2, stat.lastIndexOf(")") + 3);
      return state !== "Z" && state !== "X";
    } catch {
      return false;
    }
  };
  if (ns === undefined || ns === OWN_NS) return alive(pid);
  return readdirSync("/proc").some((name) => {
    if (!/^\d+$/.test(name)) return false;
    try {
      return readlinkSync(`/proc/${name}/ns/pid`) === ns && alive(Number(name));
    } catch {
      return false;
    }
  });
}

describe("RT-1: payload injection into argv and env is never interpreted", () => {
  const marker = () => join(work, "pwned");
  /** Every kind of hostile text, each naming the marker file it would create if interpreted. */
  const hostile = (m: string) => [
    `$(touch ${m})`,
    `\`touch ${m}\``,
    `; touch ${m}`,
    `| touch ${m}`,
    `&& touch ${m}`,
    `\ntouch ${m}\n`,
    `\r\ntouch ${m}\r\n`,
    `\u0000touch ${m}`,
    `--output=${m}`,
    `-- --exec touch ${m}`,
    `%COMSPEC% /c type nul > ${m}`,
    `!PATH! ^& type nul > ${m}`,
    `\${IFS}touch\${IFS}${m}`,
    `' " \\ $HOME %PATH%`,
  ];

  it("in every string of the envelope: stdin only, byte for byte; argv and env untouched", async () => {
    const m = marker();
    const text = hostile(m).join(" ");
    const bytes = envelopeFor("tool.pre", (envelope) => {
      const payload = envelope.payload as Record<string, unknown>;
      payload.toolCallId = `toolu_${text}`;
      payload.tool = text;
      payload.title = { text, length: text.length };
      (envelope.step as Record<string, unknown>).nodeId = text;
      (envelope.run as Record<string, unknown>).workflowId = text;
    });
    const file = outFile();
    const result = await run(request("tool.pre", ["probe", file], { envelope: bytes }));
    if (!result) {
      expect(existsSync(file)).toBe(false);
      return;
    }
    expect(result).toMatchObject({ outcome: "ok", decision: "continue", completion: ENDED });
    const seen = JSON.parse(readFileSync(file, "utf8")) as {
      argv: string[];
      stdin: string;
      env: Record<string, string>;
    };
    expect(seen.argv).toEqual(["probe", file]);
    expect(Buffer.from(seen.stdin, "base64").equals(Buffer.from(bytes))).toBe(true);
    for (const [name, value] of Object.entries(seen.env)) {
      expect(name).not.toContain("touch");
      expect(value).not.toContain(m);
    }
    expect(existsSync(m)).toBe(false);
  });

  it("in the owner's literal arguments: argv exactly as written, nothing interpreted", async () => {
    const m = marker();
    // A NUL and a `${…}` reference are refused at the definition (see below); every other word runs as written.
    const args = hostile(m).filter((a) => !a.includes("\u0000") && !a.includes("${"));
    const file = outFile();
    const result = await run(request("tool.pre", ["probe", file, ...args]));
    if (!result) return;
    expect(result, result.message).toMatchObject({ outcome: "ok", decision: "continue" });
    const seen = JSON.parse(readFileSync(file, "utf8")) as { argv: string[] };
    expect(seen.argv).toEqual(["probe", file, ...args]);
    expect(existsSync(m)).toBe(false);
  });

  it("refuses a ${…} reference in an argument: nothing is interpolated at run time", async () => {
    const result = await runHookCommand(request("tool.pre", ["probe", outFile(), "${ORRERY_RUN_ID}"]), options());
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "refused",
      completion: "not-started",
    });
  });

  it("refuses a NUL in an argument before anything starts", async () => {
    const result = await runHookCommand(request("tool.pre", ["probe", outFile(), "a\u0000b"]), options());
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "refused",
      completion: "not-started",
    });
    expect(result.message).toMatch(/NUL/);
  });

  it("refuses a NUL in an env value before anything starts", async () => {
    const result = await runHookCommand(
      request("tool.pre", ["probe", outFile()], { env: { V: "a\u0000b" } }),
      options(),
    );
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "refused",
      completion: "not-started",
    });
  });

  it("an env value with metacharacters reaches the program literally, under its own name", async () => {
    const m = marker();
    const value = hostile(m)
      .filter((a) => !a.includes("\u0000"))
      .join(" ");
    const file = outFile();
    const result = await run(request("step.pre", ["probe", file], { env: { HOSTILE: value } }));
    if (!result) return;
    const seen = JSON.parse(readFileSync(file, "utf8")) as { env: Record<string, string> };
    expect(seen.env.HOSTILE).toBe(value);
    expect(existsSync(m)).toBe(false);
  });
});

describe("RT-6: oversized and malformed output is a failure, never the hook's answer", () => {
  const over = HOOK_LIMITS.reasonChars + 1;
  const cases: { name: string; event: HookEventName; stdout: Uint8Array | string; failure: string }[] = [
    { name: "plain text", event: "tool.pre", stdout: "ok", failure: "stdout-invalid" },
    {
      name: "invalid UTF-8",
      event: "tool.pre",
      stdout: Uint8Array.from([0x7b, 0xff, 0xfe, 0x7d]),
      failure: "stdout-invalid",
    },
    {
      name: "a NUL after the object",
      event: "tool.pre",
      stdout: '{"decision":"ask"}\u0000',
      failure: "stdout-invalid",
    },
    // UTF-8 decoding drops a leading byte-order mark; what follows is read like any other answer.
    {
      name: "a byte-order mark before allow",
      event: "tool.pre",
      stdout: '\ufeff{"decision":"allow"}',
      failure: "decision-invalid",
    },
    { name: "an array", event: "run.admit", stdout: '[{"decision":"block"}]', failure: "stdout-invalid" },
    { name: "null", event: "run.admit", stdout: "null", failure: "stdout-invalid" },
    { name: "a number", event: "step.pre", stdout: "2", failure: "stdout-invalid" },
    {
      name: "two objects",
      event: "step.pre",
      stdout: '{"decision":"continue"}{"decision":"continue"}',
      failure: "stdout-invalid",
    },
    {
      name: "truncated JSON",
      event: "step.completing",
      stdout: '{"decision":"retry","reason":"x',
      failure: "stdout-invalid",
    },
    {
      name: "allow, which no event takes",
      event: "tool.pre",
      stdout: '{"decision":"allow"}',
      failure: "decision-invalid",
    },
    {
      name: "another event's decision",
      event: "permission.request",
      stdout: '{"decision":"ask"}',
      failure: "decision-invalid",
    },
    {
      name: "an unknown field",
      event: "memory.admitting",
      stdout: '{"decision":"continue","admit":true}',
      failure: "decision-invalid",
    },
    {
      name: `a reason of ${over} characters`,
      event: "tool.pre",
      stdout: JSON.stringify({ decision: "deny", reason: "r".repeat(over) }),
      failure: "decision-invalid",
    },
    {
      name: "deep nesting",
      event: "tool.pre",
      stdout: `{"decision":"continue","x":${"[".repeat(5000)}${"]".repeat(5000)}}`,
      failure: "decision-invalid",
    },
    {
      name: "64 KiB and one byte",
      event: "tool.pre",
      stdout: "{}".padEnd(64 * 1024 + 1, " "),
      failure: "stdout-over-bound",
    },
  ];

  it.each(cases)("$name ($event): $failure", async ({ event, stdout, failure }) => {
    const result = await run(request(event, ["bytes", bytesFile(stdout)]));
    if (!result) return;
    expect(result).toMatchObject({ outcome: "failed", decision: hookFailureDecision(event), failure });
    expect(result.reason).toBeUndefined();
  });

  it("an exit 2 with a stderr flood keeps 2,000 characters of it, redacted", async () => {
    const flood = `SECRET-FLOOD ${"e".repeat(100_000)}`;
    const result = await run(
      request("step.pre", ["stderr", bytesFile(flood), "2"]),
      options({ redact: ["SECRET-FLOOD"] }),
    );
    if (!result) return;
    expect(result).toMatchObject({ outcome: "blocked", decision: "block", exitCode: 2 });
    expect(result.reason!.length).toBeLessThanOrEqual(HOOK_LIMITS.reasonChars);
    expect(result.reason).toMatch(/^\[REDACTED\] e+$/);
  });
});

describe("RT-7: a hook that forks and exits", () => {
  it(`ends the child, fails the run (left-running), and its answer is never counted (${ENDED})`, async () => {
    const file = outFile();
    const result = await run(request("tool.pre", ["fork-exit", file]));
    if (!result) {
      expect(existsSync(file)).toBe(false);
      return;
    }
    const child = JSON.parse(readFileSync(file, "utf8")) as { pid: number; ns?: string };
    if (child.ns === OWN_NS) leftovers.push(child.pid);
    // The program said continue and exited 0; the child it left counts the run as the failure decision.
    expect(result).toMatchObject({
      outcome: "failed",
      decision: "deny",
      failure: "left-running",
      exitCode: 0,
      completion: ENDED,
    });
    expect(stillRunning(child)).toBe(false);
    if (COUNTS) expect(requireAcceptedCompletion(result).decision).toBe("deny");
    else expect(() => requireAcceptedCompletion(result)).toThrow(HookCompletionNotAccepted);
  });

  it("a cgroup-like (observed) end of a clean answer is still not counted", async () => {
    const result = await run(request("tool.pre", ["linger", "10"]));
    if (!result) return;
    expect(result).toMatchObject({ outcome: "ok", decision: "continue", completion: ENDED });
    // A Job Object's end carries an assurance; a cgroup leaf's has none.
    const { assurance: _job, ...bare } = result;
    const observed = { ...bare, completion: "observed" as const };
    expect(() => requireAcceptedCompletion(observed)).toThrow(HookCompletionNotAccepted);
  });
});

describe("RT-8: a secret the hook was given never comes back", () => {
  const CANARY = "SYNTHETIC-CANARY-1948-runner-q7uL2iO9";
  const secrets = {
    catalog: { tok: { host: "local", provider: "env" as const, name: "HOOK_ACCEPTANCE_TOKEN" } },
    hostId: "local",
    authorize: async () => undefined,
  };

  it("in a decision's reason, or on stderr with exit 2", async () => {
    vi.stubEnv("HOOK_ACCEPTANCE_TOKEN", CANARY);
    const said = await run(
      request("tool.pre", ["say-env", "TOKEN"], { env: { TOKEN: { secret: "tok" } } }),
      options({ secrets }),
    );
    if (said) {
      expect(said).toMatchObject({ outcome: "blocked", decision: "deny", reason: "value: [REDACTED]" });
      expect(JSON.stringify(said)).not.toContain(CANARY);
    }
    const stderr = await run(
      request("tool.pre", ["stderr", bytesFile(`leaked ${CANARY}`), "2"], { env: { TOKEN: { secret: "tok" } } }),
      options({ secrets }),
    );
    if (stderr) {
      expect(stderr).toMatchObject({ outcome: "blocked", decision: "deny", reason: "leaked [REDACTED]" });
      expect(JSON.stringify(stderr)).not.toContain(CANARY);
    }
  });
});
