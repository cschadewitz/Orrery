/**
 * `serveHookMcp` (#1943): a prepared `mcp` call is bound to the configuration generation it was
 * prepared from, and to the directories agents could write then. When either changes while the call
 * waits, for a process slot or for its started server, neither the server nor the tool call is
 * started. The server is a real process; the calls go through the engine's own `runHookMcp`.
 */
import { existsSync, readFileSync } from "node:fs";
import { mkdir, mkdtemp, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { hookProcessSlots } from "@orrery/agents";
import { OrreryConfigSchema, type Logger } from "@orrery/core";
import { UNRESTRICTED, type Permission, type Principal } from "@orrery/daemon";
import { runHookMcp } from "@orrery/engine";
import { repoRoot } from "@orrery/testing/child-bundle";
import { hookServerDefinition, serveHookMcp } from "../src/hook-mcp-serve.js";

const FIXTURES = join(repoRoot, "packages", "agents", "test", "fixtures", "hook-runner");
const SERVER = join(FIXTURES, "mcp-server.mjs");

let base: string;
beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
  vi.stubEnv("HOOK_STALE_TOKEN", "SYNTHETIC-TOKEN-1943-stale");
  base = await realpath(await mkdtemp(join(tmpdir(), "orrery-hook-stale-")));
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(base, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

const principal: Principal = {
  id: "alice",
  kind: "credential",
  credentialId: "c1",
  permissions: new Set<Permission>(["hooks.trust", "capabilities.use", "secrets.use"]),
  scope: UNRESTRICTED,
  capabilities: "*",
  secrets: "*",
};
const logger: Logger = {
  log: () => undefined,
  debug: () => undefined,
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined,
  child: () => logger,
};

function setup(mode = "ok") {
  const log = join(base, "server.jsonl");
  /** A fresh generation; `workspace` is where its agents can write, `secret` what its token names. */
  const generation = (workspace = join(base, "ws"), secret = "HOOK_STALE_TOKEN", args: string[] = []) => ({
    snapshot: {
      config: OrreryConfigSchema.parse({
        version: 3,
        workspace: { provider: "local", root: workspace },
        workflows: [],
        templates: [],
        agents: [{ id: "a", command: "true" }],
        secrets: { token: { provider: "env", name: secret, host: "local" } },
        capabilities: {
          mcpServers: {
            pager: {
              command: process.execPath,
              args: [SERVER, log, mode, ...args],
              env: { TOKEN: { secret: "token" } },
            },
          },
        },
      }),
    },
  });
  const state = { active: generation(), sessions: [] as string[] };
  const trusted = hookServerDefinition(state.active.snapshot.config, "pager");
  const slots = hookProcessSlots(1);
  const mcp = serveHookMcp({
    generation: () => state.active,
    sessionDirectories: () => state.sessions,
    writableRoots: async (active) => {
      const { workspace } = active.snapshot.config;
      return [
        { source: "workspace.root", path: workspace.provider === "local" ? workspace.root! : base },
        ...state.sessions.map((path) => ({ source: "session", path })),
      ];
    },
    principals: () => [principal],
    slots,
    logger,
    clientInfo: { name: "orrery", version: "0" },
  });
  const lines = () =>
    existsSync(log)
      ? readFileSync(log, "utf8")
          .split("\n")
          .filter(Boolean)
          .map((line) => JSON.parse(line) as { started?: number; call?: unknown })
      : [];
  return {
    state,
    slots,
    mcp,
    generation,
    started: () => lines().filter((line) => line.started !== undefined).length,
    called: () => lines().filter((line) => line.call !== undefined).length,
    /** One attempt; `confirmed` is told each time the binding is asked, just before it is read. */
    attempt: (settings: { confirmed?: (time: number) => unknown } = {}) => {
      let asked = 0;
      return runHookMcp(
        {
          hookRef: "daemon/page",
          event: "run.finished",
          deliveryId: "hd_0123456789ABCDEFGHJKMNPQRS",
          server: "pager",
          tool: "page",
          input: {},
          principalId: "alice",
          serverDefinition: trusted,
          timeoutSeconds: 20,
        },
        {
          settings: mcp,
          confirmTrust: () => {
            settings.confirmed?.(++asked);
            return true;
          },
        },
      );
    },
  };
}
type Setup = ReturnType<typeof setup>;

const changes: [string, (s: Setup) => void][] = [
  ["an unrelated configuration is applied", (s) => (s.state.active = s.generation())],
  ["agents may now write where the server's script is", (s) => (s.state.active = s.generation(FIXTURES))],
  ["the secret's binding changes", (s) => (s.state.active = s.generation(undefined, "HOOK_OTHER_TOKEN"))],
  ["a session opens where the server's script is", (s) => s.state.sessions.push(FIXTURES)],
];

describe("a prepared mcp call whose inputs changed (#1943)", () => {
  it.each(changes)("starts no server when, while it waits for a slot, %s", async (_what, change) => {
    const s = setup();
    const release = await s.slots.acquire(AbortSignal.timeout(20_000), "tool.pre");
    const attempt = s.attempt();
    // Prepared and confirmed once: the call now waits for the slot held here.
    await vi.waitUntil(() => s.slots.waiting === 1, { timeout: 10_000, interval: 5 });
    change(s);
    release();
    expect(await attempt).toMatchObject({ outcome: "failed", failure: "connect", sent: "no" });
    await s.mcp.settled();
    expect(s.started()).toBe(0);
  });

  it.each(changes)("calls no tool when, while its server starts, %s", async (_what, change) => {
    const s = setup();
    // Asked before the call, before the start, and (the third time) before `tools/call`.
    const attempt = s.attempt({ confirmed: (time) => time === 3 && change(s) });
    expect(await attempt).toMatchObject({ outcome: "failed", failure: "connect", sent: "no" });
    await s.mcp.settled();
    expect(s.started()).toBe(1);
    expect(s.called()).toBe(0);
  });

  it("prepares afresh at the next attempt, under the configuration active then", async () => {
    const s = setup();
    await s.attempt({ confirmed: (time) => time === 2 && (s.state.active = s.generation()) });
    expect(s.started()).toBe(0);
    expect(await s.attempt()).toMatchObject({ outcome: "ok" });
    await s.mcp.settled();
    expect(s.called()).toBe(1);

    s.state.active = s.generation(FIXTURES);
    expect(await s.attempt()).toMatchObject({ outcome: "failed", failure: "refused", sent: "no" });
    expect(s.started()).toBe(1);
  });

  it("never starts a server defined otherwise than the hook's trust covers, whatever the grant", async () => {
    const s = setup();
    s.state.active = s.generation(undefined, undefined, ["--other"]);
    expect(await s.attempt()).toMatchObject({ outcome: "failed", failure: "refused", sent: "no" });
    expect(s.started()).toBe(0);
  });

  it("goes on when a session opens elsewhere", async () => {
    const s = setup();
    const elsewhere = join(base, "elsewhere");
    await mkdir(elsewhere);
    expect(await s.attempt({ confirmed: (time) => time === 2 && s.state.sessions.push(elsewhere) })).toMatchObject({
      outcome: "ok",
    });
    await s.mcp.settled();
    expect(s.called()).toBe(1);
  });
});
