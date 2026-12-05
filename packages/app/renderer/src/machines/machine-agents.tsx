/**
 * The agents on a managed server, in its Machines section (#1236): each agent Orrery can put
 * there, in the Agents surface's card fields (name, kind, command), with its state from the
 * server's own status — installed at the version this Orrery pins, signed in or not.
 *
 * A state is a plain `Chip` with its word and glyph (`HOST_AGENT_STATE_PRESENTATION`): it is not
 * a run status, so it is never a `StatusChip`. A status that could not be read is one `unknown`
 * line with the reason; nothing is said about any agent then. Installing and signing in stay in
 * the connection dialog's **Agents**: this section only reads.
 */
import type { JSX } from "react";
import { HOST_AGENT_STATE_PRESENTATION, type HostAgentState } from "@orrery/design";
import { Button, Chip, Text, Time, textClass } from "../ui/index.js";
import { hostAgentCard } from "./host-agent-model.js";
import type { MachineAgents } from "./use-host-agents.js";

function StateChip({ state }: { state: HostAgentState }): JSX.Element {
  const { word, glyph } = HOST_AGENT_STATE_PRESENTATION[state];
  return (
    <span className="orrery-machine__agent-state">
      <Chip glyph={glyph}>{word}</Chip>
    </span>
  );
}

export function MachineAgentsGroup({
  machineName,
  agents,
  onCheck,
}: {
  machineName: string;
  agents: MachineAgents;
  onCheck: () => void;
}): JSX.Element {
  const { report, reading, readable } = agents;
  const result = report?.result;
  const cards = result?.ok ? result.value.map(hostAgentCard) : [];
  const yourself = result?.ok ? result.value.filter((agent) => agent.installed && agent.signIn === "yourself") : [];
  return (
    <div className="orrery-machine__group" role="group" aria-label={`Agents on ${machineName}`}>
      <div className="orrery-machine__group-bar">
        <Text style="eyebrow" as="h3" className="orrery-machine__group-head">
          Agents
        </Text>
        <Button
          size="sm"
          tone="ghost"
          onClick={onCheck}
          disabled={reading || !readable}
          {...(reading
            ? { disabledReason: "Checking its agents" }
            : !readable
              ? { disabledReason: "Its agents are read while it is connected" }
              : {})}
          aria-label={`Check the agents on ${machineName} again`}
        >
          Check again
        </Button>
      </div>

      {!report ? (
        reading ? (
          <Text style="caption" as="p" role="status" className="orrery-machine__hint">
            Checking its agents…
          </Text>
        ) : (
          <div className="orrery-machine__row">
            <StateChip state="unknown" />
            <Text style="caption" className="orrery-machine__question orrery-truncate">
              {readable ? "Not read yet." : "Not read: its agents are read while it is connected."}
            </Text>
          </div>
        )
      ) : !result!.ok ? (
        <div className="orrery-machine__row">
          <StateChip state="unknown" />
          <Text
            style="caption"
            className="orrery-machine__question orrery-truncate"
            title={`Could not read its agents: ${result!.message}`}
          >
            Could not read its agents: {result!.message}
          </Text>
        </div>
      ) : (
        <>
          <ul className="orrery-machine__list">
            {cards.map((card) => (
              <li
                key={card.id}
                className="orrery-machine__row"
                aria-label={`${HOST_AGENT_STATE_PRESENTATION[card.state].word}, ${card.name ? `${card.name} (${card.id})` : card.id}, ${card.about}`}
              >
                <StateChip state={card.state} />
                {card.name !== undefined ? (
                  <Text style="label-strong" className="orrery-machine__agent-name orrery-truncate" title={card.name}>
                    {card.name}
                  </Text>
                ) : (
                  <Text style="mono-strong" className="orrery-machine__agent-name orrery-truncate" title={card.id}>
                    {card.id}
                  </Text>
                )}
                <Text style="caption" className="orrery-machine__agent-about orrery-truncate" title={card.about}>
                  {card.about}
                </Text>
                {card.problem !== undefined ? (
                  <Text style="caption" className="orrery-machine__question orrery-truncate" title={card.problem}>
                    {card.problem}
                  </Text>
                ) : card.command !== undefined ? (
                  <span
                    className={`orrery-machine__agent-command ${textClass("mono-id")} orrery-truncate`}
                    title={card.command}
                  >
                    {card.command}
                  </span>
                ) : null}
              </li>
            ))}
          </ul>
          {yourself.map((agent) => (
            <Text key={agent.agent} style="caption" as="p" className="orrery-machine__hint">
              Orrery does not read {agent.name}&apos;s sign-in: you sign it in on that machine.
            </Text>
          ))}
        </>
      )}
      {report && (
        <Text style="caption" as="p" className="orrery-machine__hint">
          Read <Time at={new Date(report.at)} show="relative" />. Install and sign in from Agents on its profile in the
          connection dialog.
        </Text>
      )}
    </div>
  );
}
