/**
 * Role overrides (#1365): every role an agent lists, with which agent fills it. Left alone, the
 * first agent listing a role fills it; choosing another writes `roles.<role>: <agent id>`, and
 * choosing the first again removes the override. An override the file sets for a role no
 * agent lists is kept and shown, so nothing in the map is lost.
 */
import type { JSX } from "react";
import { ConfigField, Text, textClass } from "../../ui/index.js";
import type { EditIntent } from "./contracts.js";
import { isObject, pathLabel } from "./collection-model.js";
import type { StructuredFormProps } from "./structured-form.js";

interface AgentRoles {
  id: string;
  roles: readonly string[];
}

/** The agents in the draft, with the roles each lists, in file order. */
export function agentRoles(document: unknown): AgentRoles[] {
  if (!isObject(document) || !Array.isArray(document.agents)) return [];
  return document.agents.flatMap((agent) =>
    isObject(agent) && typeof agent.id === "string"
      ? [
          {
            id: agent.id,
            roles: Array.isArray(agent.roles) ? agent.roles.filter((r): r is string => typeof r === "string") : [],
          },
        ]
      : [],
  );
}

export function RoleOverrides({
  form,
  document,
}: {
  form: StructuredFormProps;
  /** The whole draft, for the agents and the roles they list. */
  document: unknown;
}): JSX.Element {
  const agents = agentRoles(document);
  const overrides = isObject(form.value) ? form.value : {};
  const roles = [...new Set([...agents.flatMap((agent) => agent.roles), ...Object.keys(overrides)])];
  const change = (role: string, agent: string): void => {
    const path = [...form.path, role];
    const edits: EditIntent[] = agent === "" ? [{ kind: "remove", path }] : [{ kind: "set", path, value: agent }];
    if (form.access(edits).allowed) form.onEdit(edits);
  };
  return (
    <div className="orrery-config__section" role="group" aria-label={form.label}>
      <Text style="label-strong">{form.label}</Text>
      <Text style="caption">
        Which agent fills each role. An agent lists the roles it can fill under Agents; the first one listing a role
        fills it unless you choose another here.
      </Text>
      {roles.length === 0 && <Text style="caption">No agent lists a role yet.</Text>}
      {roles.map((role) => {
        const first = agents.find((agent) => agent.roles.includes(role))?.id;
        const current = typeof overrides[role] === "string" ? overrides[role] : "";
        return (
          <ConfigField key={role} label={role} path={pathLabel([...form.path, role])}>
            {(control) => (
              <select
                {...control}
                className={`orrery-input ${textClass("mono-body")}`}
                value={current}
                onChange={(event) => change(role, event.target.value)}
              >
                <option value="">{first === undefined ? "No agent lists it" : `First listing it (${first})`}</option>
                {current !== "" && !agents.some((agent) => agent.id === current) && (
                  <option value={current}>{current} (not an agent)</option>
                )}
                {agents.map((agent) => (
                  <option key={agent.id} value={agent.id}>
                    {agent.id}
                  </option>
                ))}
              </select>
            )}
          </ConfigField>
        );
      })}
    </div>
  );
}
