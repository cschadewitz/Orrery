/** Tool-only sessions (#1881): no route Orrery ships takes an agent's own tools away yet, so each refuses. */
import { expect, it } from "vitest";
import { AgentSpecSchema } from "@orrery/core";
import { LocalHost, openAcpSession, toolOnlyRefusal, TOOL_ONLY_UNAVAILABLE } from "@orrery/agents";

it("names why each route cannot host a tool-only session", () => {
  const routes = [
    [{ id: "a", command: "x" }, "acp"],
    [{ id: "b", command: "claude", driver: "claude-agent-sdk" }, "claude-agent-sdk"],
    [{ id: "c", command: "codex", driver: "codex-app-server" }, "codex-app-server"],
    [{ id: "d", type: "orrery-daemon", profile: "r", workflow: "w" }, "orrery-daemon"],
  ] as const;
  for (const [raw, route] of routes) {
    const refusal = toolOnlyRefusal(AgentSpecSchema.parse(raw))!;
    expect(refusal.code).toBe("NOT_SUPPORTED");
    expect(refusal.details).toMatchObject({ reason: TOOL_ONLY_UNAVAILABLE, route, agentId: raw.id });
  }
});

it("an ACP session asked for no tools of its own is refused before anything is spawned", async () => {
  // A command that does not exist: had the open spawned it, the error would be a spawn failure.
  const agent = AgentSpecSchema.parse({ id: "acp", command: "/nonexistent/orrery-test-agent" });
  await expect(
    openAcpSession({ host: new LocalHost({ id: "local", type: "local" }), agent, cwd: "/", ownTools: "none" }),
  ).rejects.toMatchObject({ code: "NOT_SUPPORTED", details: { reason: TOOL_ONLY_UNAVAILABLE, route: "acp" } });
});
