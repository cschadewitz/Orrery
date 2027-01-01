/**
 * #1945: `orrery hooks list|show|pending|trust|revoke|test|logs|validate`, against a fake daemon
 * transport and against the workspace's store. Missing methods, REVISION_STALE, `--json` schemas
 * and no-leak canaries.
 */
import { chmod, mkdir, mkdtemp, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrreryError } from "@orrery/core";
import { openHookTrustStore } from "@orrery/store";
import {
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_TRUST_METHOD,
  HooksDeliveriesListResultSchema,
  HooksGetResultSchema,
  HooksListResultSchema,
  HooksRevokeResultSchema,
  HooksTestResultSchema,
  HooksTrustResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import type { CommandContext } from "../src/commands/index.js";
import { hooksCommand, type HooksDeps } from "../src/commands/hooks.js";
import type { DaemonHello, DaemonTransport } from "../src/commands/hooks-client.js";

const posixOnly = it.skipIf(process.platform === "win32");
// An absolute interpreter that exists on this host: `validate` checks its real path (#2251: Windows lane).
const INTERPRETER = process.platform === "win32" ? process.execPath : "/bin/sh";
const URL_ = "http://127.0.0.1:6722";
const CANARY = "stdout-canary-7f3a";
const D = (c: string) => `sha256:${c.repeat(64)}`;
const ALL = [
  "hello",
  HOOKS_LIST_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_TRUST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
];
let dir: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  dir = await realpath(await mkdtemp(join(tmpdir(), "orrery-hooks-cli-")));
  const config = join(dir, "config");
  await mkdir(join(config, "hooks"), { recursive: true });
  await mkdir(join(config, "workflows"));
  await mkdir(join(dir, "workspace"));
  await writeFile(join(config, "hooks", "notify.sh"), "#!/bin/sh\necho notify\n");
  await chmod(join(config, "hooks", "notify.sh"), 0o755);
  await writeFile(
    join(config, "orrery.config.yaml"),
    `version: 3
templates: []
workspace: { provider: local, root: ${JSON.stringify(join(dir, "workspace"))} }
hooks:
  list:
    - { id: notify, event: run.finished, command: { program: "\${ORRERY_HOOKS_DIR}/notify.sh", interpreter: ${JSON.stringify(INTERPRETER)} } }
    - { id: off, event: run.started, enabled: false, command: { program: "\${ORRERY_HOOKS_DIR}/notify.sh" } }
`,
  );
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

function ctx(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const err: string[] = [];
  const context: CommandContext = {
    cwd: join(dir, "config"),
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => err.push(line),
  };
  return { context, out, err, text: () => [...out, ...err].join("\n") };
}

/** A daemon that offers `methods` and answers each call with `answer`. */
function fakeDaemon(
  answer: (method: string, params: Record<string, unknown>) => unknown,
  /** `null`: no daemon answers. */
  hello: DaemonHello | null = { methods: ALL, protocol: PROTOCOL_VERSION },
) {
  const calls: { method: string; params: Record<string, unknown>; timeoutMs?: number | undefined }[] = [];
  const transport: DaemonTransport = {
    url: URL_,
    hello: async () => hello ?? undefined,
    async call(method, params, options) {
      calls.push({ method, params: params as Record<string, unknown>, timeoutMs: options?.timeoutMs });
      return answer(method, params as Record<string, unknown>);
    },
  };
  return { transport, calls };
}

const deps = (transport: DaemonTransport, more: Partial<HooksDeps> = {}): HooksDeps => ({
  url: URL_,
  transport,
  confirm: null,
  ...more,
});
const noDaemon = (): DaemonTransport => fakeDaemon(() => undefined, null).transport;

const asOf = "2026-12-11T00:00:00.000Z";
const view = {
  hookRef: "daemon/notify",
  hookId: "notify",
  scope: "daemon",
  source: "daemon",
  events: ["run.finished"],
  handler: "command",
  enabled: true,
  counted: true,
  trust: { state: "untrusted", reason: "untrusted" },
  lastOutcome: {
    deliveryId: "dlv_1",
    event: "run.finished",
    state: "failed",
    reasonCode: "exit",
    attempts: 2,
    runId: "run_1",
    at: asOf,
  },
};
const review = {
  hookRef: "daemon/notify",
  definitionDigest: D("a"),
  programPath: "/srv/hooks/notify.sh",
  programDigest: D("b"),
  interpreterPath: "/bin/sh",
};
const delivery = {
  deliveryId: "dlv_1",
  hookRef: "daemon/notify",
  hookId: "notify",
  event: "run.finished",
  source: "run",
  state: "failed",
  reasonCode: "exit",
  attempts: 2,
  runId: "run_1",
  openedAt: asOf,
  updatedAt: asOf,
  completion: "observed",
  exitCode: 3,
  durationMs: 12,
};

describe("orrery hooks list and show (#1945)", () => {
  it("lists through the daemon, with the filters as params, and --json matches the protocol schema", async () => {
    const { transport, calls } = fakeDaemon(() => ({ hooks: [view], asOf }));
    const human = ctx(["list"], { event: "run.finished" });
    expect(await hooksCommand(human.context, deps(transport))).toBe(0);
    expect(calls).toEqual([{ method: HOOKS_LIST_METHOD, params: { event: "run.finished" }, timeoutMs: undefined }]);
    expect(human.out).toEqual([
      "daemon/notify  run.finished  command  not trusted (untrusted)  last failed (exit) 2026-12-11T00:00:00.000Z",
    ]);
    const json = ctx(["list"], { json: true });
    expect(await hooksCommand(json.context, deps(transport))).toBe(0);
    expect(HooksListResultSchema.strict().parse(JSON.parse(json.out.join("\n")))).toEqual({ hooks: [view], asOf });
  });

  it("refuses a bad filter by path before asking anyone", async () => {
    const { transport, calls } = fakeDaemon(() => ({ hooks: [], asOf }));
    await expect(
      hooksCommand(ctx(["list"], { event: "no.such-event" }).context, deps(transport)),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining("event:") });
    expect(calls).toEqual([]);
  });

  it("refuses an answer with a field the protocol does not define, and shows nothing of it", async () => {
    const { transport } = fakeDaemon(() => ({ hooks: [{ ...view, stdout: CANARY }], asOf }));
    for (const flags of [{}, { json: true }]) {
      const c = ctx(["list"], flags);
      await expect(hooksCommand(c.context, deps(transport))).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
      expect(c.text()).not.toContain(CANARY);
    }
  });

  posixOnly("lists and shows from the store when no daemon answers", async () => {
    const list = ctx(["list"], { json: true });
    expect(await hooksCommand(list.context, deps(noDaemon()))).toBe(0);
    const result = HooksListResultSchema.parse(JSON.parse(list.out.join("\n")));
    expect(result.hooks.map((h) => [h.hookRef, h.enabled, h.trust])).toEqual([
      ["daemon/notify", true, { state: "untrusted", reason: "untrusted" }],
      ["daemon/off", false, { state: "untrusted", reason: "untrusted" }],
    ]);
    const show = ctx(["show", "daemon/off"]);
    expect(await hooksCommand(show.context, deps(noDaemon()))).toBe(0);
    expect(show.out).toEqual([
      "daemon/off",
      "  id           off",
      "  scope        daemon (daemon)",
      "  events       run.started",
      "  handler      command",
      "  enabled      no",
      "  trust        not trusted (untrusted)",
      "  last         never delivered",
    ]);
    // The program's path is configuration, not a view: never shown.
    expect(show.text()).not.toContain("notify.sh");
    const json = ctx(["show", "daemon/missing"], { json: true });
    expect(await hooksCommand(json.context, deps(noDaemon()))).toBe(1);
    expect(HooksGetResultSchema.parse(JSON.parse(json.out.join("\n"))).hook).toBeNull();
  });

  posixOnly("falls back to the store, with a note, when the daemon has hooks off", async () => {
    const { transport, calls } = fakeDaemon(() => undefined, { methods: ["hello"], protocol: PROTOCOL_VERSION });
    const c = ctx(["list"]);
    expect(await hooksCommand(c.context, deps(transport))).toBe(0);
    expect(calls).toEqual([]);
    expect(c.err).toEqual([
      `note: the daemon at ${URL_} has hooks off: its configuration does not opt in with \`experimental: { hooks: true }\` and it was not started with ORRERY_EXPERIMENTAL=hooks; acting on this workspace's store directly`,
    ]);
    expect(c.out[0]).toMatch(/^daemon\/notify {2}run\.finished/);
  });

  it("never switches to the store when the daemon was named and does not answer", async () => {
    await expect(hooksCommand(ctx(["list"]).context, deps(noDaemon(), { explicit: true }))).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      message: `no daemon answers at ${URL_}: start one with 'orrery serve'; --local acts on this workspace's store directly, as its owner`,
    });
  });
});

describe("orrery hooks trust and pending (#1945)", () => {
  function trustingDaemon(stale = false) {
    return fakeDaemon((method, params) => {
      if (method === HOOKS_GET_METHOD) return { hook: params.hookRef === "daemon/notify" ? view : null, asOf };
      if (method === HOOKS_LIST_METHOD)
        return { hooks: [view, { ...view, hookRef: "daemon/ok", hookId: "ok", trust: { state: "trusted" } }], asOf };
      if (method === HOOKS_TRUST_METHOD) {
        if (!params.reviewed) return { trusted: false, review, asOf };
        if (stale)
          throw new OrreryError("REVISION_STALE", "daemon/notify is not what was reviewed (programDigest differ)");
        return {
          trusted: true,
          hookRef: "daemon/notify",
          trustHash: D("c"),
          programDigest: D("b"),
          trustedAt: asOf,
          asOf,
        };
      }
      throw new Error(`unexpected ${method}`);
    });
  }

  it("without a terminal: shows the review and the exact command, and trusts nothing", async () => {
    const { transport, calls } = trustingDaemon();
    const c = ctx(["trust", "daemon/notify"]);
    expect(await hooksCommand(c.context, deps(transport))).toBe(1);
    expect(c.out).toEqual([
      "daemon/notify  not trusted (untrusted)",
      `  definition   ${D("a")}`,
      `  program      /srv/hooks/notify.sh  ${D("b")}`,
      "  interpreter  /bin/sh",
      `  to trust it: orrery hooks trust daemon/notify --definition ${D("a")} --program ${D("b")} --interpreter "/bin/sh"`,
    ]);
    expect(calls.some((call) => call.params.reviewed)).toBe(false);
  });

  it("at a terminal: asks, and trusts exactly the reviewed digests only on yes", async () => {
    const no = trustingDaemon();
    const declined = ctx(["trust", "daemon/notify"]);
    const ask = vi.fn(async () => false);
    expect(await hooksCommand(declined.context, deps(no.transport, { confirm: ask }))).toBe(1);
    expect(ask).toHaveBeenCalledWith("Trust daemon/notify: exactly the definition and program above?");
    expect(declined.out.at(-1)).toBe("  trusted nothing");
    expect(no.calls.some((call) => call.params.reviewed)).toBe(false);

    const yes = trustingDaemon();
    const accepted = ctx(["trust", "daemon/notify"]);
    expect(await hooksCommand(accepted.context, deps(yes.transport, { confirm: async () => true }))).toBe(0);
    expect(yes.calls.at(-1)!.params).toEqual({
      hookRef: "daemon/notify",
      reviewed: { definitionDigest: D("a"), programDigest: D("b"), interpreterPath: "/bin/sh" },
    });
    expect(accepted.out.slice(-3)).toEqual([
      "trusted daemon/notify",
      `  program      /srv/hooks/notify.sh  ${D("b")}`,
      "  interpreter  /bin/sh",
    ]);
  });

  it("with the digests as flags: trusts exactly those; REVISION_STALE says to review again", async () => {
    const flags = { definition: D("a"), program: D("b"), interpreter: "/bin/sh" };
    const ok = trustingDaemon();
    const json = ctx(["trust", "daemon/notify"], { ...flags, json: true });
    expect(await hooksCommand(json.context, deps(ok.transport))).toBe(0);
    expect(HooksTrustResultSchema.parse(JSON.parse(json.out.join("\n")))).toMatchObject({ trusted: true });
    expect(ok.calls.at(-1)!.params.reviewed).toEqual({
      definitionDigest: D("a"),
      programDigest: D("b"),
      interpreterPath: "/bin/sh",
    });

    const stale = trustingDaemon(true);
    const c = ctx(["trust", "daemon/notify"], flags);
    expect(await hooksCommand(c.context, deps(stale.transport))).toBe(1);
    expect(c.err).toEqual([
      "not trusted daemon/notify: daemon/notify is not what was reviewed (programDigest differ)",
      "  it changed since it was reviewed; review it again: orrery hooks trust daemon/notify",
    ]);
    expect(c.out).toEqual([]);
  });

  it("--json review is the hook and the review, and never prompts", async () => {
    const { transport } = trustingDaemon();
    const ask = vi.fn(async () => true);
    const c = ctx(["trust", "daemon/notify"], { json: true });
    expect(await hooksCommand(c.context, deps(transport, { confirm: ask }))).toBe(1);
    expect(ask).not.toHaveBeenCalled();
    expect(JSON.parse(c.out.join("\n"))).toEqual({ hook: view, review });
  });

  it("trust --pending reviews only the hooks not trusted now, one at a time", async () => {
    const { transport, calls } = trustingDaemon();
    const c = ctx(["trust"], { pending: true });
    expect(await hooksCommand(c.context, deps(transport))).toBe(0);
    expect(c.out.filter((line) => line.startsWith("daemon/"))).toEqual(["daemon/notify  not trusted (untrusted)"]);
    expect(calls.map((call) => call.method)).toEqual([HOOKS_LIST_METHOD, HOOKS_TRUST_METHOD]);
  });

  posixOnly("pending at a terminal trusts each confirmed hook in the store, exactly as reviewed", async () => {
    const asked: string[] = [];
    const c = ctx(["pending"]);
    const code = await hooksCommand(
      c.context,
      deps(noDaemon(), {
        confirm: async (question) => {
          asked.push(question);
          return question.includes("daemon/notify");
        },
      }),
    );
    expect(code).toBe(0);
    expect(asked).toHaveLength(2);
    const records = await openHookTrustStore(join(dir, "config", ".orrery")).records();
    expect(records.map((record) => record.ref)).toEqual(["daemon/notify"]);
  });
});

describe("orrery hooks revoke (#1945)", () => {
  it("revokes through the daemon's method", async () => {
    const { transport, calls } = fakeDaemon(() => ({ hookRef: "daemon/notify", revoked: true, asOf }));
    const c = ctx(["revoke", "daemon/notify"], { json: true });
    expect(await hooksCommand(c.context, deps(transport))).toBe(0);
    expect(calls.map((call) => call.method)).toEqual([HOOKS_REVOKE_METHOD]);
    expect(HooksRevokeResultSchema.parse(JSON.parse(c.out.join("\n"))).revoked).toBe(true);
  });

  it("a daemon with hooks but without revoke (read-only) refuses and names --local", async () => {
    const { transport } = fakeDaemon(() => undefined, {
      methods: ["hello", HOOKS_LIST_METHOD, HOOKS_GET_METHOD, HOOKS_DELIVERIES_LIST_METHOD],
      protocol: PROTOCOL_VERSION,
    });
    await expect(hooksCommand(ctx(["revoke", "daemon/notify"]).context, deps(transport))).rejects.toMatchObject({
      code: "NOT_SUPPORTED",
      message: expect.stringMatching(
        /does not offer 'hooks\.revoke'.*--read-only.*--local acts on this workspace's store/,
      ),
    });
  });

  posixOnly("--local, or no daemon, revokes in the store", async () => {
    const { transport, calls } = fakeDaemon(() => undefined);
    const c = ctx(["revoke", "daemon/notify"], { local: true });
    expect(await hooksCommand(c.context, deps(transport))).toBe(1);
    expect(c.err).toEqual(["daemon/notify was not trusted"]);
    expect(calls).toEqual([]);
    const down = ctx(["revoke", "daemon/notify"]);
    expect(await hooksCommand(down.context, deps(noDaemon()))).toBe(1);
  });
});

describe("orrery hooks test (#1945)", () => {
  const testResult = {
    hookRef: "daemon/notify",
    deliveryId: "dlv_test",
    event: "run.finished",
    matched: true,
    outcome: "ok",
    completion: "verified",
    containment: "pid-namespace",
    exitCode: 0,
    durationMs: 9,
    asOf,
  };

  async function fixture(): Promise<string> {
    const file = join(dir, "fixture.json");
    await writeFile(
      file,
      JSON.stringify({
        event: { version: 1, name: "daemon.started", at: asOf, payload: {} },
      }),
    );
    return file;
  }

  it("says plainly that a daemon without hooks.test does not offer it, why, and that a test has effects", async () => {
    const { transport, calls } = fakeDaemon(() => testResult, {
      methods: ALL.filter((m) => m !== HOOKS_TEST_METHOD),
      protocol: PROTOCOL_VERSION,
    });
    const error = await hooksCommand(
      ctx(["test", "daemon/notify"], { "from-run": "run_1", seq: "4" }).context,
      deps(transport),
    ).catch((e: unknown) => e as OrreryError);
    expect(error).toMatchObject({ code: "NOT_SUPPORTED" });
    const message = (error as OrreryError).message;
    expect(message).toContain(`the daemon at ${URL_} does not offer 'hooks.test'`);
    expect(message).toContain("authoritative check of every directory agents can write");
    expect(message).toContain("may have external effects");
    expect(calls).toEqual([]);
  });

  it("an older daemon, and no daemon at all, are refusals too: never a store-side test", async () => {
    const old = fakeDaemon(() => testResult, {
      methods: ["hello", HOOKS_LIST_METHOD],
      protocol: { major: 2, minor: 130 },
    });
    await expect(
      hooksCommand(ctx(["test", "daemon/notify"], { "from-run": "r", seq: "1" }).context, deps(old.transport)),
    ).rejects.toMatchObject({ message: expect.stringContaining("speaks protocol 2.130, older than 2.133") });
    await expect(
      hooksCommand(ctx(["test", "daemon/notify"], { "from-run": "r", seq: "1" }).context, deps(noDaemon())),
    ).rejects.toMatchObject({ message: expect.stringContaining("no daemon answers") });
    await expect(
      hooksCommand(
        ctx(["test", "daemon/notify"], { "from-run": "r", seq: "1", local: true }).context,
        deps(noDaemon()),
      ),
    ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });

  it("asks for assurance only of a daemon that lists it, whatever its protocol (#2073)", async () => {
    const file = await fixture();
    const windows = { completion: "observed", assurance: "job", containment: "job-object" };
    const run = async (hello: Partial<DaemonHello>) => {
      // As the strict schemas of a daemon that does not take the parameter.
      const { transport, calls } = fakeDaemon(
        (method, params) => {
          const asked = params.assurance === true;
          if (asked && !hello.hookFields?.includes("assurance"))
            throw new OrreryError("PROTOCOL_PARAMS" as OrreryError["code"], "unrecognized key: assurance");
          if (method === "hooks.deliveries.list") return { deliveries: [], truncated: false, asOf };
          return { ...testResult, ...(asked ? windows : { completion: "observed", containment: undefined }) };
        },
        { methods: ALL, protocol: PROTOCOL_VERSION, ...hello },
      );
      const test = ctx(["test", "daemon/notify"], { fixture: file, yes: true });
      expect(await hooksCommand(test.context, deps(transport))).toBe(0);
      expect(await hooksCommand(ctx(["logs"]).context, deps(transport))).toBe(0);
      expect(calls.map((c) => c.method)).toEqual(["hooks.test", "hooks.deliveries.list"]);
      return { asked: calls.map((c) => c.params.assurance), out: test.out.join("\n") };
    };
    const known = await run({ hookFields: ["assurance"] });
    expect(known.asked).toEqual([true, true]);
    expect(known.out).toContain("completion   observed, assurance job (job-object)");
    // A daemon with a higher minor from before the parameter (2.179 and 2.183 are such), or a later one without it.
    for (const minor of [177, 179, 183, PROTOCOL_VERSION.minor, 999])
      for (const hookFields of [undefined, [], ["other"]]) {
        const older = await run({ protocol: { major: 2, minor }, hookFields });
        expect(older.asked).toEqual([undefined, undefined]);
        expect(older.out).not.toContain("assurance");
      }
  });

  it("asks before running; without a terminal it needs --yes", async () => {
    const { transport, calls } = fakeDaemon(() => testResult);
    const file = await fixture();
    await expect(
      hooksCommand(ctx(["test", "daemon/notify"], { fixture: file }).context, deps(transport)),
    ).rejects.toMatchObject({ code: "CONFIG_INVALID", message: expect.stringContaining("--yes") });
    const declined = ctx(["test", "daemon/notify"], { fixture: file });
    expect(await hooksCommand(declined.context, deps(transport, { confirm: async () => false }))).toBe(1);
    expect(calls).toEqual([]);
    expect(declined.err[0]).toContain("may have external effects");
  });

  it("runs with --yes, sends the fixture, reports the decision and prints fixed fields only", async () => {
    const { transport, calls } = fakeDaemon(() => ({ ...testResult, decision: "block" }));
    const file = await fixture();
    const c = ctx(["test", "daemon/notify"], { fixture: file, yes: true });
    expect(await hooksCommand(c.context, deps(transport))).toBe(0);
    expect(calls).toHaveLength(1);
    expect(calls[0]!.params.fixture).toEqual({ event: { version: 1, name: "daemon.started", at: asOf, payload: {} } });
    expect(calls[0]!.timeoutMs).toBeGreaterThan(600_000);
    expect(c.out).toContain("  decision     block (reported, not applied)");
    const json = ctx(["test", "daemon/notify"], { "from-run": "run_1", seq: "4", index: "1", yes: true, json: true });
    expect(await hooksCommand(json.context, deps(transport))).toBe(0);
    expect(calls[1]!.params.recorded).toEqual({ runId: "run_1", seq: 4, index: 1 });
    HooksTestResultSchema.parse(JSON.parse(json.out.join("\n")));
  });

  it("a refusal or a failed run is an exit code, not a crash; a leaking answer is refused unseen", async () => {
    const refused = fakeDaemon(() => {
      throw new OrreryError("HOOK_UNTRUSTED", "daemon/notify is not trusted (untrusted)");
    });
    const c = ctx(["test", "daemon/notify"], { "from-run": "r", seq: "1", yes: true });
    expect(await hooksCommand(c.context, deps(refused.transport))).toBe(1);
    expect(c.err.at(-1)).toBe("not run daemon/notify: daemon/notify is not trusted (untrusted)");

    const failed = fakeDaemon(() => ({ ...testResult, outcome: "failed", reasonCode: "completion-unverified" }));
    expect(
      await hooksCommand(
        ctx(["test", "daemon/notify"], { "from-run": "r", seq: "1", yes: true }).context,
        deps(failed.transport),
      ),
    ).toBe(2);

    const leaking = fakeDaemon(() => ({ ...testResult, stderr: CANARY }));
    const leak = ctx(["test", "daemon/notify"], { "from-run": "r", seq: "1", yes: true });
    expect(await hooksCommand(leak.context, deps(leaking.transport))).toBe(1);
    expect(leak.text()).not.toContain(CANARY);
  });

  it("an invalid fixture is refused by path, without its values", async () => {
    const file = join(dir, "bad.json");
    await writeFile(file, JSON.stringify({ event: { version: 1, name: CANARY } }));
    const { transport, calls } = fakeDaemon(() => testResult);
    const error = (await hooksCommand(
      ctx(["test", "daemon/notify"], { fixture: file, yes: true }).context,
      deps(transport),
    ).catch((e: unknown) => e)) as OrreryError;
    expect(error.code).toBe("CONFIG_INVALID");
    expect(error.message).toContain("event");
    expect(error.message).not.toContain(CANARY);
    expect(calls).toEqual([]);
  });
});

describe("orrery hooks logs (#1945)", () => {
  it("shows what the daemon returns, with its filters, as fixed fields only", async () => {
    const { transport, calls } = fakeDaemon(() => ({ deliveries: [delivery], truncated: true, asOf }));
    const c = ctx(["logs"], { run: "run_1", hook: "daemon/notify", state: "failed", limit: "5" });
    expect(await hooksCommand(c.context, deps(transport))).toBe(0);
    expect(calls[0]!.params).toEqual({
      runId: "run_1",
      hookRef: "daemon/notify",
      state: "failed",
      limit: 5,
    });
    expect(c.out).toEqual([
      `${asOf}  failed (exit)  daemon/notify  run.finished  attempts 2  delivery dlv_1  run run_1  completion observed  exit 3  12ms`,
    ]);
    expect(c.err).toEqual(["note: more deliveries match; these are the 1 most recent (--limit)"]);
    const json = ctx(["logs"], { json: true });
    expect(await hooksCommand(json.context, deps(transport))).toBe(0);
    HooksDeliveriesListResultSchema.parse(JSON.parse(json.out.join("\n")));
  });

  it("prints a Windows delivery's assurance, and sends an older daemon nothing it would refuse (#2073)", async () => {
    const windows = { ...delivery, assurance: "job" };
    const now = fakeDaemon(() => ({ deliveries: [windows], truncated: false, asOf }));
    const c = ctx(["logs"]);
    expect(await hooksCommand(c.context, deps(now.transport))).toBe(0);
    expect(c.out[0]).toContain("completion observed, assurance job  exit 3");
    const old = fakeDaemon(() => ({ deliveries: [delivery], truncated: false, asOf }), {
      methods: ALL,
      protocol: { major: 2, minor: 177 },
    });
    const o = ctx(["logs"]);
    expect(await hooksCommand(o.context, deps(old.transport))).toBe(0);
    expect(old.calls[0]!.params).toEqual({});
    expect(o.out[0]).toContain("completion observed  exit 3");
  });

  it("refuses a delivery that carries an envelope, stdout or a reason, and prints none of it", async () => {
    for (const extra of [{ stdout: CANARY }, { envelope: { prompt: CANARY } }, { reason: CANARY }]) {
      const { transport } = fakeDaemon(() => ({ deliveries: [{ ...delivery, ...extra }], truncated: false, asOf }));
      for (const flags of [{}, { json: true }, { follow: true }]) {
        const c = ctx(["logs"], flags);
        await expect(
          hooksCommand(c.context, deps(transport, { signal: new AbortController().signal, pollMs: 1 })),
        ).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
        expect(c.text()).not.toContain(CANARY);
      }
    }
  });

  it("--follow prints each delivery as it changes and ends cleanly when stopped", async () => {
    const stop = new AbortController();
    let poll = 0;
    const { transport } = fakeDaemon(() => {
      poll++;
      if (poll === 3) stop.abort();
      const later = {
        ...delivery,
        state: "succeeded",
        reasonCode: undefined,
        attempts: 3,
        updatedAt: "2026-12-11T00:00:05.000Z",
      };
      return { deliveries: [poll === 1 ? delivery : JSON.parse(JSON.stringify(later))], truncated: false, asOf };
    });
    const c = ctx(["logs"], { follow: true, json: true });
    expect(await hooksCommand(c.context, deps(transport, { signal: stop.signal, pollMs: 1 }))).toBe(0);
    expect(c.out.map((line) => (JSON.parse(line) as { state: string }).state)).toEqual(["failed", "succeeded"]);
  });

  it("--follow with SIGINT ends with 0 and removes its handlers", async () => {
    const before = process.listenerCount("SIGINT");
    const { transport } = fakeDaemon(() => {
      setImmediate(() => process.emit("SIGINT"));
      return { deliveries: [], truncated: false, asOf };
    });
    expect(await hooksCommand(ctx(["logs"], { follow: true }).context, { url: URL_, transport, pollMs: 60_000 })).toBe(
      0,
    );
    expect(process.listenerCount("SIGINT")).toBe(before);
  });

  it("falls back to the store's journal when no daemon answers", async () => {
    const c = ctx(["logs"]);
    expect(await hooksCommand(c.context, deps(noDaemon()))).toBe(0);
    expect(c.out).toEqual(["no delivery"]);
  });
});

describe("orrery hooks validate (#1945)", () => {
  it("checks a configuration file offline and names each problem by its path, without values", async () => {
    const file = join(dir, "other.yaml");
    await writeFile(
      file,
      `version: 3
templates: []
hooks:
  list:
    - { id: bad, event: tool.pre, match: { tool: "^${CANARY}$" }, command: { program: /opt/x } }
    - { id: slow, event: tool.pre, timeout: 600, command: { program: /opt/x } }
`,
    );
    const { transport, calls } = fakeDaemon(() => undefined);
    const c = ctx(["validate", file]);
    expect(await hooksCommand(c.context, deps(transport))).toBe(1);
    expect(c.out[0]).toBe("FAIL configuration");
    expect(c.out.join("\n")).toContain("error   hooks.list[0].match.tool:");
    expect(c.out.join("\n")).toContain("error   hooks.list[1].timeout:");
    expect(c.text()).not.toContain(CANARY);
    expect(calls).toEqual([]);
    const json = ctx(["validate", file], { json: true });
    expect(await hooksCommand(json.context, deps(transport))).toBe(1);
    const report = JSON.parse(json.out.join("\n")) as { ok: boolean; errors: { path: string }[] };
    expect(report.ok).toBe(false);
    expect(report.errors.map((e) => e.path)).toEqual(
      expect.arrayContaining(["hooks.list[0].match.tool", "hooks.list[1].timeout"]),
    );
  });

  it("an unparseable file names the file only; a valid one counts its hooks", async () => {
    const file = join(dir, "broken.yaml");
    await writeFile(file, `version: 3\nhooks: [${CANARY}\n`);
    const broken = ctx(["validate", file]);
    expect(await hooksCommand(broken.context, deps(noDaemon()))).toBe(1);
    expect(broken.text()).not.toContain(CANARY);
    const ok = ctx(["validate"], { json: true });
    expect(await hooksCommand(ok.context, deps(noDaemon()))).toBe(0);
    expect(JSON.parse(ok.out.join("\n"))).toEqual({ ok: true, hooks: 2, errors: [] });
  });
});

describe("orrery hooks with the flag off (#1945)", () => {
  it("refuses every subcommand and names the flag", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    for (const sub of [["list"], ["logs"], ["validate"], ["test", "daemon/notify"]])
      await expect(hooksCommand(ctx(sub).context, deps(noDaemon()))).rejects.toMatchObject({
        code: "NOT_SUPPORTED",
        message: expect.stringContaining("ORRERY_EXPERIMENTAL=hooks"),
      });
  });
});
