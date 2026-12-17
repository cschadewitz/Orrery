/**
 * The session factory and a tool-only open (#1881, the coordinator's host session): no route it
 * opens takes an agent's own tools away but the Claude Agent SDK route (#1904), and that one only
 * with the coordinator flag and its experimental setting on; the rest refuse before any route starts.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AgentSpecSchema } from "@orrery/core";
import { LocalHost, TOOL_ONLY_UNAVAILABLE, type AgentSession, type OpenSessionOptions } from "@orrery/agents";
import { makeSessionFactory } from "../src/bootstrap.js";

let dir: string;
beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-tool-only-factory-")));
});
afterEach(async () => {
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

it.each([
  [{ id: "acp", command: "claude-agent-acp" }, "acp"],
  [{ id: "sdk", command: "claude", driver: "claude-agent-sdk" }, "claude-agent-sdk"],
  [{ id: "codex", command: "codex", driver: "codex-app-server" }, "codex-app-server"],
] as const)("refuses %o before opening anything", async (raw, route) => {
  // With the coordinator flag off, as a release runs: the incubating job turns every flag on.
  vi.stubEnv("ORRERY_INCUBATING", "");
  const open = vi.fn<(o: OpenSessionOptions) => Promise<AgentSession>>(() => Promise.reject(new Error("opened")));
  const factory = makeSessionFactory(
    {
      configDir: dir,
      storeDir: ".orrery",
      experimental: () => ({ "claude-agent-sdk": true, "codex-app-server": true }),
    },
    open,
  );
  await expect(
    factory({
      host: new LocalHost({ id: "local", type: "local" }),
      agent: AgentSpecSchema.parse(raw),
      cwd: dir,
      ownTools: "none",
    }),
  ).rejects.toMatchObject({ code: "NOT_SUPPORTED", details: { reason: TOOL_ONLY_UNAVAILABLE, route } });
  expect(open).not.toHaveBeenCalled();
});

/** #1904: the Claude Agent SDK route hosts a tool-only session with both settings on, on this machine. */
it.each([
  [true, true, false],
  [true, false, true],
  [false, true, true],
] as const)(
  "the Claude Agent SDK route qualifies only with both settings on (coordinator %s, experimental %s)",
  async (coordinator, experimental, refused) => {
    vi.stubEnv("ORRERY_INCUBATING", coordinator ? "coordinator" : "");
    try {
      const open = vi.fn<(o: OpenSessionOptions) => Promise<AgentSession>>(() => Promise.reject(new Error("opened")));
      const factory = makeSessionFactory(
        { configDir: dir, storeDir: ".orrery", experimental: () => ({ "claude-agent-sdk": experimental }) },
        open,
      );
      const opening = factory({
        host: new LocalHost({ id: "local", type: "local" }),
        // A `claude` that does not exist: past the tool-only check, the route's own preflight refuses it.
        agent: AgentSpecSchema.parse({ id: "sdk", command: "/nonexistent/claude", driver: "claude-agent-sdk" }),
        cwd: dir,
        ownTools: "none",
      });
      const error = (await opening.catch((e: unknown) => e)) as { details?: { reason?: string } };
      if (refused)
        expect(error).toMatchObject({ details: { reason: TOOL_ONLY_UNAVAILABLE, route: "claude-agent-sdk" } });
      else expect(error.details?.reason).not.toBe(TOOL_ONLY_UNAVAILABLE);
      expect(open).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllEnvs();
    }
  },
);
