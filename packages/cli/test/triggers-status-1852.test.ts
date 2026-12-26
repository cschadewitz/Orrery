/**
 * `orrery triggers status` (#1852): where each enrolled repository stands, read from the running
 * daemon over `triggers.list` and `triggers.get`, against an in-memory trigger source.
 */
import { mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../../daemon/src/auth/index.js";
import { emptyFixture } from "../../daemon/test/fixture.js";
import {
  NEVER_SHOWN,
  binding,
  fakeTriggersSource,
  lane,
  workspaceRecords,
  type FakeTriggerRecords,
} from "../../daemon/test/triggers-fixture.js";
import { DEFAULT_TRIGGERS_DEPS, triggersCommand } from "../src/commands/triggers.js";
import type { FeedbackSealedVerifyHost } from "../src/feedback-sealed-verify.js";
import { ago } from "../src/commands/triggers-status.js";
import type { CommandContext } from "../src/commands/index.js";

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function context(positionals: string[], flags: CommandContext["flags"] = {}) {
  const out: string[] = [];
  const ctx: CommandContext = {
    cwd: process.cwd(),
    flags,
    positionals,
    out: (line) => out.push(line),
    err: (line) => out.push(line),
  };
  return { ctx, out };
}

async function daemon(options: { source?: boolean; preset?: "owner" | "viewer"; records?: FakeTriggerRecords } = {}) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const { token } = await credentials.issue({ principal: "laptop", preset: options.preset ?? "owner" });
  const handle = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.source === false
      ? {}
      : { triggersSource: fakeTriggersSource(options.records ?? workspaceRecords()).source }),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => handle.close());
  vi.stubEnv("ORRERY_DAEMON_TOKEN", token);
  vi.stubEnv("ORRERY_DAEMON_URL", handle.url);
}

describe("orrery triggers status", () => {
  it("lists every binding with its source, events, lanes and what asks for a person", async () => {
    await daemon();
    const { ctx, out } = context(["status"]);
    expect(await triggersCommand(ctx)).toBe(0);
    const text = out.join("\n");
    expect(text).toContain("fb_gadgets  acme/gadgets (#7002)  suspended (profile-changed)  rev 3");
    expect(text).toContain("attention: binding suspended");
    expect(text).toContain("fb_widgets  acme/widgets (#7001)  enabled  rev 3");
    expect(text).toMatch(
      /source: {4}saturated \(scan-saturated\), last complete scan \d+[smhd] ago, 3 dropped, 1 saturated/,
    );
    expect(text).toContain("events:    4 accepted, 2 suppressed, 10 baseline, 1 superseded, 0 tombstoned");
    expect(text).toContain("lanes:     1 running, 1 accumulating, 1 held, 1 uncertain, 1 idle");
    expect(text).toContain("attention: 1 held, 1 uncertain");
    for (const word of NEVER_SHOWN) expect(text).not.toContain(word);
  });

  it("shows one binding's lanes, batches, runs and effects", async () => {
    await daemon();
    const { ctx, out } = context(["status", "fb_widgets"]);
    expect(await triggersCommand(ctx)).toBe(0);
    const text = out.join("\n");
    expect(text).toContain("reviewers: reviewer-one (#5001)");
    expect(text).toMatch(/PR #42 {2}running {2}round 1\/3/);
    expect(text).toMatch(/batch 2 1{12} {2}head a{12} {2}1 event\(s\) {2}run run-2/);
    expect(text).toMatch(/PR #43 {2}held \(protected-path\)/);
    expect(text).toMatch(/push f{12} to refs\/heads\/feature\/x {2}held \(protected-path\)/);
    expect(text).toMatch(/comment {2}undecided/);
    expect(text).toMatch(/PR #44 {2}accumulating {2}2 pending/);

    const json = context(["status", "fb_widgets"], { json: true });
    await triggersCommand(json.ctx);
    expect(JSON.parse(json.out.join("\n"))).toMatchObject({ trigger: { bindingId: "fb_widgets" } });
  });

  it("follows every page of bindings and lanes, sorted by name to read", async () => {
    const records = workspaceRecords();
    const many = Array.from({ length: 120 }, (_, i) =>
      binding({
        bindingId: `fb_${String(i).padStart(3, "0")}`,
        repositoryId: 8000 + i,
        repositoryName: `z/r${119 - i}`,
      }),
    );
    const lanes = Array.from({ length: 130 }, (_, i) => lane(100 + i));
    await daemon({
      records: { ...records, bindings: [...records.bindings, ...many], lanes: [...records.lanes!, ...lanes] },
    });
    const { ctx, out } = context(["status"], { json: true });
    expect(await triggersCommand(ctx)).toBe(0);
    const list = JSON.parse(out.join("\n")) as { triggers: { bindingId: string; repositoryName: string }[] };
    expect(list.triggers).toHaveLength(122);
    expect(list.triggers.slice(0, 3).map((t) => t.repositoryName)).toEqual(["acme/gadgets", "acme/widgets", "z/r0"]);
    const detail = context(["status", "fb_widgets"], { json: true });
    expect(await triggersCommand(detail.ctx)).toBe(0);
    const { trigger } = JSON.parse(detail.out.join("\n")) as { trigger: { laneViews: { prNumber: number }[] } };
    expect(trigger.laneViews).toHaveLength(135);
    expect(new Set(trigger.laneViews.map((l) => l.prNumber)).size).toBe(135);
  });

  it("says why when the daemon reads no triggers, or the binding is unknown", async () => {
    await daemon({ source: false });
    await expect(triggersCommand(context(["status"]).ctx)).rejects.toThrow(/reads no feedback triggers/);
  });

  it("refuses an unknown binding and too many arguments", async () => {
    await daemon();
    await expect(triggersCommand(context(["status", "fb_nope"]).ctx)).rejects.toThrow(/fb_nope/);
    await expect(triggersCommand(context(["status", "a", "b"]).ctx)).rejects.toThrow(/at most one/);
  });

  it("refuses with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    await expect(triggersCommand(context(["status"]).ctx)).rejects.toThrow(/feedback triggers are off/);
  });

  describe("sealed verify on this host (feedbackTriggers.verifyIsolation)", () => {
    /** A workspace whose configuration file is `yaml`, and what is in its directory. */
    async function workspace(yaml?: string) {
      const dir = await mkdtemp(join(tmpdir(), "orrery-status-sealed-"));
      closers.push(() => rm(dir, { recursive: true, force: true }));
      if (yaml !== undefined) await writeFile(join(dir, "orrery.config.yaml"), yaml);
      return { dir, entries: () => readdir(dir) };
    }
    const host = (offer: FeedbackSealedVerifyHost["offer"]): FeedbackSealedVerifyHost => ({
      platform: "linux",
      bubblewrap: () => "/usr/bin/bwrap",
      toolchainProblem: async () => undefined,
      offer,
    });
    const offered = host(async (toolchain) => ({
      bubblewrap: "/usr/bin/bwrap",
      version: "bubblewrap 0.9.0",
      hostRoots: toolchain.map((path) => ({ path })),
      covered: [],
    }));
    const SET =
      "# sealed verify for feedback triggers\nfeedbackTriggers:\n  verifyIsolation:\n    toolchain: [/opt/node] # the runtime\n";
    async function status(cwd: string, sealedVerifyHost: FeedbackSealedVerifyHost, json = false, args: string[] = []) {
      const { ctx, out } = context(["status", ...args], json ? { json: true } : {});
      ctx.cwd = cwd;
      expect(await triggersCommand(ctx, { ...DEFAULT_TRIGGERS_DEPS, sealedVerifyHost })).toBe(0);
      return out.join("\n");
    }

    it("absent: says so, and asks the host nothing", async () => {
      await daemon();
      const { dir } = await workspace("agents: []\n");
      const never = host(() => expect.unreachable());
      expect(await status(dir, never)).toContain(
        "sealed verify: not set (feedbackTriggers.verifyIsolation): verify evidence is provisional and every push is held (verify-provisional)",
      );
      expect(JSON.parse(await status(dir, never, true))).toMatchObject({ sealedVerify: { state: "absent" } });
      // No configuration file at all reads the same.
      const empty = await workspace();
      expect(JSON.parse(await status(empty.dir, never, true)).sealedVerify).toEqual({ state: "absent" });
    });

    it("set but unavailable: says why, and that every push stays held", async () => {
      await daemon();
      const { dir } = await workspace(SET);
      const refused = host(async () => undefined);
      const text = await status(dir, refused);
      expect(text).toMatch(/sealed verify: set, unavailable on this host: bubblewrap's probe did not show/);
      expect(text).toContain("toolchain:     /opt/node (named, not digested)");
      expect(text).toContain("verify evidence stays provisional and every push is held (verify-provisional)");
      expect(JSON.parse(await status(dir, refused, true)).sealedVerify).toEqual({
        state: "unavailable",
        toolchain: ["/opt/node"],
        reason: expect.stringMatching(/probe/),
      });
    });

    it("available: bubblewrap's version and the toolchain, claiming no publication", async () => {
      await daemon();
      const { dir, entries } = await workspace(SET);
      const before = await entries();
      const text = await status(dir, offered);
      expect(text).toContain("sealed verify: available on this host: bubblewrap 0.9.0 (/usr/bin/bwrap)");
      expect(text).toContain("toolchain:     /opt/node (named, not digested)");
      expect(text).toMatch(/approves no publication; experimental, not a certified guard/);
      expect(JSON.parse(await status(dir, offered, true, ["fb_widgets"]))).toMatchObject({
        trigger: { bindingId: "fb_widgets" },
        sealedVerify: {
          state: "available",
          toolchain: ["/opt/node"],
          bubblewrap: "/usr/bin/bwrap",
          version: "bubblewrap 0.9.0",
        },
      });
      // A reader: nothing written beside the configuration, which is as it was.
      expect(await entries()).toEqual(before);
      expect(await readFile(join(dir, "orrery.config.yaml"), "utf8")).toBe(SET);
    });

    it("says it is not known when the configuration cannot be read, and still reports the daemon", async () => {
      await daemon();
      const { dir } = await workspace("feedbackTriggers:\n  verifyIsolation:\n    toolchain: [/etc]\n");
      const text = await status(dir, offered);
      expect(text).toContain("fb_widgets  acme/widgets (#7001)");
      expect(text).toMatch(/sealed verify: not known: .*orrery\.config\.yaml/);
    });
  });

  it("formats ages", () => {
    const asOf = "2026-12-10T12:00:00Z";
    expect(ago("2026-12-10T11:59:30Z", asOf)).toBe("30s ago");
    expect(ago("2026-12-10T11:30:00Z", asOf)).toBe("30m ago");
    expect(ago("2026-12-10T09:00:00Z", asOf)).toBe("3h ago");
    expect(ago("2026-12-08T12:00:00Z", asOf)).toBe("2d ago");
  });
});
