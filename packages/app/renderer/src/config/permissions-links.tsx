/**
 * Permissions on Configuration (#1365): where each agent's permissions are, not a second copy
 * of them. They are edited on Agents › Permissions, the one place that shows the configured
 * rules, the ones "allow always" wrote and Orrery's own floor together in evaluation order. This
 * says how many each agent has and what happens when none matches, and links there.
 */
import type { JSX } from "react";
import { Button, Text, textClass } from "../ui/index.js";
import type { AgentPolicyView } from "./config-model.js";

const counted = (count: number, noun: string): string => `${count} ${noun}${count === 1 ? "" : "s"}`;

export function PermissionsLinks({
  policies,
  onOpen,
}: {
  policies: readonly AgentPolicyView[];
  /** Open one agent's permissions. Absent where nothing can navigate, and then the rows are text. */
  onOpen?: (agentId: string) => void;
}): JSX.Element {
  return (
    <section className="orrery-config__section" aria-label="Permissions">
      <Text style="heading" as="h2">
        Permissions
      </Text>
      <Text style="caption">
        Each agent&apos;s permissions are edited on Agents, with the rules in the config, the ones &quot;allow
        always&quot; wrote and Orrery&apos;s own defaults in the order Orrery evaluates them.
      </Text>
      {policies.length === 0 ? (
        <Text style="caption">No agent has a permission policy yet.</Text>
      ) : (
        <ul className="orrery-config__rules">
          {policies.map((policy) => {
            const configured = policy.rows.filter((row) => row.source === "config").length;
            const written = policy.rows.filter((row) => row.source === "sidecar").length;
            return (
              <li key={policy.agentId} className="orrery-config__rule">
                <span className={`orrery-config__rule-text ${textClass("mono-body")}`} title={policy.agentId}>
                  {policy.agentId}
                </span>
                <Text style="caption">
                  {`${counted(configured, "configured rule")}, ${written} written by "allow always"; otherwise ${policy.default}`}
                </Text>
                {onOpen !== undefined && (
                  <Button size="sm" onClick={() => onOpen(policy.agentId)}>
                    {`Edit permissions for ${policy.agentId}`}
                  </Button>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
