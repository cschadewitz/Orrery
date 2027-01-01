/**
 * Sealed verify under `orrery serve` (#1852, experimental flag `feedback-triggers`): the operator's
 * `feedbackTriggers.verifyIsolation` asked of the host once, at the start (`feedbackSealedVerify`,
 * `startFeedbackTriggers`). Absent, nothing is asked and verify gets nothing, as before. Set,
 * only the host's own answer (`systemFeedbackVerifyIsolation`) makes it available and reaches
 * verify; anything else is unavailable, with the reason logged, and verify gets nothing: its
 * evidence stays provisional, which publication holds (`verify-provisional`; the hold path of
 * `feedback-acceptance-1852.test.ts`).
 *
 * The cases on this system's bubblewrap run only where it is offered, like the other verify input
 * tests; under `ORRERY_REQUIRE_VERIFY_ISOLATION=1` (the feedback verify inputs workflow) they must.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { parseOrreryConfig, silentLogger, type FeedbackTriggersConfig, type Logger } from "@orrery/core";
import { feedbackToolchainProblem, type FeedbackVerifyIsolation } from "@orrery/engine";
import { openAuthDirectory, type AdmissionRetryModel, type Authorizer } from "@orrery/daemon";
import { emptyFixture } from "../../daemon/test/fixture.js";
import { startFeedbackTriggers } from "../src/feedback-pipeline.js";
import {
  feedbackSealedVerify,
  sealedVerifyLines,
  SYSTEM_SEALED_VERIFY_HOST,
  type FeedbackSealedVerifyHost,
} from "../src/feedback-sealed-verify.js";
import { FEEDBACK_TOOLCHAIN, feedbackVerifyOffer } from "./feedback-pipeline-fixture.js";

const cleanup: (() => Promise<unknown>)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const done of cleanup.splice(0).reverse()) await done();
  vi.unstubAllEnvs();
});

const ISOLATION: FeedbackVerifyIsolation = {
  bubblewrap: "/usr/bin/bwrap",
  version: "bubblewrap 0.9.0",
  hostRoots: [{ path: "/usr" }, { path: "/opt/node" }],
  covered: ["/usr/local"],
};

/** A host whose answers a test sets; it counts what it was asked. */
function fakeHost(over: Partial<FeedbackSealedVerifyHost> = {}) {
  const asked = { offers: [] as (readonly string[])[], problems: [] as string[] };
  const host: FeedbackSealedVerifyHost = {
    platform: "linux",
    bubblewrap: () => "/usr/bin/bwrap",
    toolchainProblem: async (path) => {
      asked.problems.push(path);
      return undefined;
    },
    offer: async (toolchain) => {
      asked.offers.push(toolchain);
      return ISOLATION;
    },
    ...over,
  };
  return { host, asked };
}
const set = (...toolchain: string[]): FeedbackTriggersConfig => ({ verifyIsolation: { toolchain } });

describe("feedbackSealedVerify", () => {
  it("asks the host nothing while the setting is absent", async () => {
    const { host, asked } = fakeHost({ bubblewrap: () => expect.unreachable() });
    expect(await feedbackSealedVerify(undefined, host)).toEqual({ status: { state: "absent" } });
    expect(await feedbackSealedVerify({}, host)).toEqual({ status: { state: "absent" } });
    expect(asked).toEqual({ offers: [], problems: [] });
  });

  it("is available only with the host's own answer, given the toolchain as set", async () => {
    const { host, asked } = fakeHost();
    expect(await feedbackSealedVerify(set("/opt/node"), host)).toEqual({
      status: {
        state: "available",
        toolchain: ["/opt/node"],
        bubblewrap: "/usr/bin/bwrap",
        version: "bubblewrap 0.9.0",
      },
      isolation: ISOLATION,
    });
    expect(asked.offers).toEqual([["/opt/node"]]);
  });

  it("asks the host for the scratch directories set, and says them either way (#453)", async () => {
    const asked: (readonly string[])[] = [];
    const settings: FeedbackTriggersConfig = {
      verifyIsolation: { toolchain: ["/opt/node"], scratch: ["node_modules/.vite-temp"] },
    };
    const offer = (answer: FeedbackVerifyIsolation | undefined) =>
      fakeHost({ offer: async (_toolchain, scratch) => (asked.push(scratch), answer) }).host;
    const available = await feedbackSealedVerify(settings, offer(ISOLATION));
    expect(available.status).toMatchObject({ state: "available", scratch: ["node_modules/.vite-temp"] });
    const unavailable = await feedbackSealedVerify(settings, offer(undefined));
    expect(unavailable.status).toMatchObject({ state: "unavailable", scratch: ["node_modules/.vite-temp"] });
    expect(asked).toEqual([["node_modules/.vite-temp"], ["node_modules/.vite-temp"]]);
    for (const { status } of [available, unavailable])
      expect(sealedVerifyLines(status).join("\n")).toMatch(/scratch: +node_modules\/\.vite-temp \(empty and writable/);
    expect(
      sealedVerifyLines((await feedbackSealedVerify(set("/opt/node"), offer(ISOLATION))).status).join("\n"),
    ).not.toMatch(/scratch/);
  });

  it("is unavailable, with why and no isolation, on any other answer", async () => {
    const cases: [Partial<FeedbackSealedVerifyHost>, RegExp][] = [
      [{ platform: "darwin" }, /not Linux \(darwin\)/],
      [{ bubblewrap: () => undefined }, /no bubblewrap the system installed/],
      [
        { toolchainProblem: async (path) => `${path} is, or holds, /opt whole` },
        /the toolchain is refused: \/opt\/node is, or holds/,
      ],
      [{ offer: async () => undefined }, /probe did not show the isolation/],
      [{ offer: () => Promise.reject(new Error("spawn EACCES")) }, /could not be asked: spawn EACCES/],
      [{ toolchainProblem: () => Promise.reject(new Error("EIO")) }, /could not be asked: EIO/],
    ];
    for (const [over, reason] of cases) {
      const { host } = fakeHost(over);
      const result = await feedbackSealedVerify(set("/opt/node"), host);
      expect(result.isolation).toBeUndefined();
      expect(result.status).toMatchObject({ state: "unavailable", toolchain: ["/opt/node"] });
      expect(result.status.state === "unavailable" && result.status.reason).toMatch(reason);
    }
    // The checks that say why never make it available: only the host's answer does.
    const offers: (readonly string[])[] = [];
    const { host } = fakeHost({ offer: async (toolchain) => void offers.push(toolchain) });
    expect((await feedbackSealedVerify(set(), host)).status.state).toBe("unavailable");
    expect(offers).toEqual([[]]);
  });

  it("refuses at the host what the configuration refuses from its spelling", async () => {
    for (const path of ["/opt", "/etc", "/etc/node", "/home/alice", "/root/.nvm", "/usr", "/tmp/node", "/var/x"]) {
      expect(() => parseOrreryConfig({ feedbackTriggers: set(path) }), path).toThrow();
      expect(await feedbackToolchainProblem(path), path).toBeDefined();
    }
    // And more where it runs: the daemon's own home, a path that is not a real directory.
    const missing = join(tmpdir(), "orrery-no-such-toolchain");
    for (const path of [homedir(), missing]) {
      const result = await feedbackSealedVerify(set(path), SYSTEM_SEALED_VERIFY_HOST);
      expect(result.isolation, path).toBeUndefined();
      expect(result.status.state, path).toBe("unavailable");
    }
  });
});

/** `startFeedbackTriggers` as `serve` calls it, over empty stores, with a logger that keeps what it says. */
async function serve(feedbackTriggers: FeedbackTriggersConfig | undefined, host: FeedbackSealedVerifyHost) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-sealed-verify-"));
  cleanup.push(() => rm(dir, { recursive: true, force: true }));
  const { orchestrator } = emptyFixture();
  const logged: { level: string; msg: string; fields?: Record<string, unknown> }[] = [];
  const logger: Logger = {
    ...silentLogger,
    info: (msg, fields) => void logged.push({ level: "info", msg, ...(fields ? { fields } : {}) }),
    warn: (msg, fields) => void logged.push({ level: "warn", msg, ...(fields ? { fields } : {}) }),
    child: () => logger,
  };
  const config = parseOrreryConfig(feedbackTriggers ? { feedbackTriggers } : {});
  const started = await startFeedbackTriggers({
    configDir: dir,
    storeDir: join(dir, "store"),
    workspaceId: "ws_test",
    config: () => config,
    credentials: openAuthDirectory(join(dir, "auth")).credentials,
    leases: orchestrator.stores.leases,
    holder: "serve-test",
    logger,
    orchestrator,
    admissions: {} as AdmissionRetryModel,
    authorizer: {} as Authorizer,
    profileDigest: async () => undefined,
    sealedVerifyHost: host,
  });
  cleanup.push(async () => started?.close());
  return { started: started!, logged };
}

describe("orrery serve's composition (startFeedbackTriggers)", () => {
  it("setting absent: asks nothing, gives verify nothing, says nothing", async () => {
    const { host, asked } = fakeHost();
    const { started, logged } = await serve(undefined, host);
    expect(started.sealedVerify).toEqual({ state: "absent" });
    expect(started.pipeline?.nodeSource).toBeDefined();
    expect(started.pipeline?.nodeSource.verifyIsolation).toBeUndefined();
    expect(asked).toEqual({ offers: [], problems: [] });
    expect(logged).toEqual([]);
  });

  it("set and offered: the host's isolation is what verify gets", async () => {
    const { host } = fakeHost();
    const { started, logged } = await serve(set("/opt/node"), host);
    expect(started.sealedVerify).toMatchObject({ state: "available", toolchain: ["/opt/node"] });
    expect(started.pipeline?.nodeSource.verifyIsolation).toBe(ISOLATION);
    expect(logged).toEqual([
      expect.objectContaining({ level: "info", fields: expect.objectContaining({ version: "bubblewrap 0.9.0" }) }),
    ]);
  });

  it("set and unavailable: verify gets nothing (provisional, held), and the reason is logged", async () => {
    const { host } = fakeHost({ offer: async () => undefined });
    const { started, logged } = await serve(set("/opt/node"), host);
    expect(started.sealedVerify).toMatchObject({ state: "unavailable", reason: expect.stringMatching(/probe/) });
    expect(started.pipeline?.nodeSource.verifyIsolation).toBeUndefined();
    expect(logged).toEqual([
      {
        level: "warn",
        msg: expect.stringMatching(/does not offer it; verify evidence stays provisional and every push is held/),
        fields: { reason: expect.stringMatching(/probe/), toolchain: ["/opt/node"] },
      },
    ]);
  });

  it("starts nothing with the flag off, whatever the setting says", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { host, asked } = fakeHost();
    expect(
      await startFeedbackTriggers({
        config: () => parseOrreryConfig({ feedbackTriggers: set("/opt/node") }),
        sealedVerifyHost: host,
      } as Parameters<typeof startFeedbackTriggers>[0]),
    ).toBeUndefined();
    expect(asked.offers).toEqual([]);
  });
});

const required = process.env["ORRERY_REQUIRE_VERIFY_ISOLATION"] === "1";
let offered: FeedbackVerifyIsolation | undefined;
beforeAll(async () => {
  offered = await feedbackVerifyOffer();
});

describe("on this system's bubblewrap", () => {
  it("is offered here, where the run requires it", () => {
    if (required) expect(offered).toBeDefined();
  });

  it("set with the toolchain of the Node running the tests: available, and serve gives it to verify", async (ctx) => {
    if (!offered && !required) return ctx.skip();
    const result = await feedbackSealedVerify(set(FEEDBACK_TOOLCHAIN));
    expect(result.status).toMatchObject({
      state: "available",
      toolchain: [FEEDBACK_TOOLCHAIN],
      version: expect.stringMatching(/^bubblewrap /),
    });
    expect(result.isolation?.hostRoots.map((r) => r.path)).toContain(FEEDBACK_TOOLCHAIN);
    const { started } = await serve(set(FEEDBACK_TOOLCHAIN), SYSTEM_SEALED_VERIFY_HOST);
    expect(started.sealedVerify?.state).toBe("available");
    expect(started.pipeline?.nodeSource.verifyIsolation?.hostRoots.map((r) => r.path)).toContain(FEEDBACK_TOOLCHAIN);
  });
});
