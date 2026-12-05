/**
 * Agents installed on this managed server, on its Config surface (#1235). Shown only while the app
 * is connected to a saved SSH profile whose server reports installed agents (#1236). **Add to
 * configuration** puts the agent's `agents:` entry (the one `orrery remote agent install`
 * prints) into the draft. An entry with the same id that an earlier install here added (the same
 * profile, the managed command and arguments at any version) has only what runs the agent
 * updated (`command`, `args` and the agent's own `env` keys), keeping its permissions and every
 * other field. Any other entry with that id, including a local ACP one the person configured, is
 * left alone with the reason. Nothing is
 * written until the person reviews, saves and applies the draft as with any other edit.
 *
 * The report is bound to the connection it was read on (see `useServerReport`).
 */
import type { JSX } from "react";
import type { HostAgentView } from "../../../src/daemon-connection.js";
import { agentEntryPlan } from "@orrery/protocol";
import { Button, Text } from "../ui/index.js";
import { useServerReport } from "./server-report.js";

type Entry = NonNullable<HostAgentView["entry"]>;

// The plan is the protocol's, so the zero-touch setup (#1233) writes exactly what this offers.
export { agentEntryPlan, type AgentEntryPlan } from "@orrery/protocol";

export function HostAgentsSection(): JSX.Element | null {
  const { studio, profile, report, stillCurrent } = useServerReport((profiles) => profiles.hostAgents);
  if (!studio || !profile || !report) return null;
  const installed = report.filter((agent) => agent.installed && agent.entry);
  if (!installed.length) return null;
  const add = (entry: Entry) => {
    // Checked again at the click: the connection, the report and the draft's target are one.
    if (!stillCurrent()) return;
    const plan = agentEntryPlan(studio.value, entry);
    if (plan.kind === "add" || plan.kind === "update") studio.edit(plan.edits);
  };
  return (
    <section className="orrery-connection-stack" aria-label={`Agents installed on ${profile.name}`}>
      <Text style="caption" as="p">
        Agents installed on {profile.name}. Adding one puts the entry that runs it into this configuration&apos;s draft;
        review, save and apply it as usual.
      </Text>
      {installed.map((agent) => {
        const plan = agentEntryPlan(studio.value, agent.entry!);
        const access =
          plan.kind === "conflict"
            ? { allowed: false as const, reason: plan.reason }
            : plan.kind === "current"
              ? { allowed: false as const, reason: "This configuration already runs it." }
              : studio.editAccess(plan.edits);
        return (
          <div key={agent.agent} className="orrery-dialog__actions">
            <Text style="caption" as="span">
              {agent.name} {agent.version}
            </Text>
            {plan.kind === "conflict" ? (
              <Text style="caption" as="span">
                {plan.reason}
              </Text>
            ) : null}
            <Button
              size="sm"
              disabled={!access.allowed}
              {...(access.allowed ? {} : { disabledReason: access.reason })}
              onClick={() => add(agent.entry!)}
            >
              {plan.kind === "current"
                ? "In configuration"
                : plan.kind === "add"
                  ? "Add to configuration"
                  : "Update in configuration"}
            </Button>
          </div>
        );
      })}
    </section>
  );
}
