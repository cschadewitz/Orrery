/**
 * The session factory and a tool-only open (#1881, the coordinator's host session): no route it
 * opens can take an agent's own tools away yet, so it refuses before any route is consulted.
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
  await rm(dir, { recursive: true, force: true });
});

it.each([
  [{ id: "acp", command: "claude-agent-acp" }, "acp"],
  [{ id: "sdk", command: "claude", driver: "claude-agent-sdk" }, "claude-agent-sdk"],
  [{ id: "codex", command: "codex", driver: "codex-app-server" }, "codex-app-server"],
] as const)("refuses %o before opening anything", async (raw, route) => {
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
