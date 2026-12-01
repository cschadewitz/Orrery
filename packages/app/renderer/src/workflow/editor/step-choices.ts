/**
 * What an agent step can name (#1374): the roles and agent ids in the configuration and the
 * template ids in the catalog, so the inspector offers them as lists rather than asking a
 * person to remember them. A name that matches none is already the daemon validator's error
 * on the draft ("agent selector ... cannot be resolved", "template ... is not registered").
 *
 * Roles resolve the way the daemon's registry does (`agents/src/hosts/registry.ts`): an
 * explicit `roles:` mapping to a configured agent, or the first agent that lists the role.
 */
import { useEffect, useState } from "react";

export interface AgentChoices {
  /** Roles some configured agent fills, sorted. */
  roles: readonly string[];
  /** Configured agent ids, in configuration order. */
  agents: readonly string[];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);

/** The roles and agent ids a step may name; undefined when the configuration cannot be read. */
export function agentChoices(parsedConfig: unknown): AgentChoices | undefined {
  if (!isRecord(parsedConfig)) return undefined;
  const list = Array.isArray(parsedConfig.agents) ? parsedConfig.agents.filter(isRecord) : [];
  const agents = list.flatMap((agent) => (typeof agent.id === "string" && agent.id !== "" ? [agent.id] : []));
  const roles = new Set<string>();
  for (const agent of list)
    if (Array.isArray(agent.roles))
      for (const role of agent.roles) if (typeof role === "string" && role !== "") roles.add(role);
  if (isRecord(parsedConfig.roles))
    for (const [role, id] of Object.entries(parsedConfig.roles))
      if (typeof id === "string" && agents.includes(id)) roles.add(role);
  return { roles: [...roles].sort(), agents };
}

/** An agent selector as the inspector shows it: `{ role }`, `{ id }` or a bare id string. */
export function readSelector(value: unknown): { kind: "role" | "id"; name: string } | undefined {
  if (typeof value === "string") return value === "" ? undefined : { kind: "id", name: value };
  if (!isRecord(value)) return undefined;
  if (typeof value.id === "string") return { kind: "id", name: value.id };
  if (typeof value.role === "string") return { kind: "role", name: value.role };
  return undefined;
}

/**
 * The selector a new agent step starts with: the first configured role, else the first agent,
 * else none - an empty step the validator flags, rather than a role nothing fills.
 */
export function defaultSelector(choices: AgentChoices | undefined): unknown {
  if (!choices) return { role: "builder" };
  if (choices.roles[0] !== undefined) return { role: choices.roles[0] };
  if (choices.agents[0] !== undefined) return { id: choices.agents[0] };
  return undefined;
}

/**
 * Template ids from the catalog, read once when the daemon offers `templates.get`. Undefined
 * while unread or unavailable: the Template field then offers no list and takes a typed id.
 */
export function useTemplateIds(): readonly string[] | undefined {
  const [ids, setIds] = useState<readonly string[] | undefined>(undefined);
  useEffect(() => {
    let live = true;
    const transport = window.orca.templates;
    if (!transport || !window.orca.connection.read().methods?.includes("templates.get")) return;
    void transport
      .call("templates.get", {})
      .then((result) => {
        if (live && result.ok)
          setIds([...new Set(result.result.assets.map((asset) => asset.id).filter((id) => id !== ""))].sort());
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, []);
  return ids;
}
