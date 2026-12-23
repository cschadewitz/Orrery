/** Which agents can be asked a question (`asker.ts`), and by which route. Starts nothing. */
import { AgentSpecSchema, isSecretRef, LOCAL_HOST_ID, OrreryError, type AgentSpec } from "@orrery/core";

export type AgentAskRoute = "claude-agent-sdk" | "codex-app-server" | "acp";

export function askRoute(agent: Pick<AgentSpec, "driver">): AgentAskRoute {
  return agent.driver ?? "acp";
}

/** The agent as these sessions use it, or the refusal of one that cannot be asked. */
export function askableAgent(agent: AgentSpec): AgentSpec {
  const refuse = (why: string) =>
    new OrreryError("NOT_SUPPORTED", `agent ${agent.id} cannot be asked a question: ${why}`, { agentId: agent.id });
  if (agent.type !== "acp") throw refuse("its steps run on another daemon");
  if (agent.hostId !== LOCAL_HOST_ID) throw refuse("it runs on another machine");
  if (Object.values(agent.env).some((v) => isSecretRef(v))) throw refuse("its env uses secret references");
  return AgentSpecSchema.parse({
    id: agent.id,
    type: agent.type,
    command: agent.command,
    args: agent.args,
    env: agent.env,
    ...(agent.driver ? { driver: agent.driver } : {}),
    permissions: { default: "deny", rules: [] },
    cancelGraceMs: 1_000,
  });
}
