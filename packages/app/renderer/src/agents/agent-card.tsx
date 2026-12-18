/**
 * `AgentHealthCard` — one configured agent: who it is, where it runs, and how it is
 * (`component-api.d.ts`, corrected in this change).
 *
 * The card is the design system's `.orrery-agent`, so the border, the grid and the three
 * health modifiers are the component layer's and nothing here restates them. What it adds is
 * the reading of `AgentView`:
 *
 * - **Never colour alone (rule 4).** The state is its glyph *and* its word, both from
 *   `AGENT_HEALTH_PRESENTATION`; the tinted border is the third channel. There is no local
 *   list of states here and there must never be one.
 * - **`unknown` is said out loud.** Health is tracked in the daemon's process and never
 *   persisted (#222), so on a freshly started daemon every agent is `unknown` — and the
 *   card says "not contacted since the daemon started" rather than leaving a person to read
 *   a blank card as a broken one. It is the honest state, not a missing one.
 * - **Two timestamps, because they answer different questions (#227).** `lastHandshakeAt`
 *   is when Orrery last established a connection — what the state, the round trip and the
 *   failure count are about — and `lastSeenAt` is when the agent last said anything. Both
 *   are the `Time` primitive, and both drop to absolute when the daemon is not answering,
 *   because a relative time read off a stale clock is a lie
 *   (docs/design/40-connection-states.md).
 * - **There is no "working on" line.** A claim names the work item and the *run* that holds
 *   it and no agent, and an `AgentView` names no run, so `agents.list` cannot say what this
 *   agent is on. The surface renders the claims as their own region instead of guessing
 *   (RULES.md rule 12).
 * - **Test connection is the card's first action (#1361).** It is `agents.ping`: the daemon
 *   starts the agent, shakes hands, closes it and records the health, so a never-contacted
 *   agent can be told from a broken one without starting a run. The card moves through the
 *   ordinary `agent.changed` fold; what the card adds is the in-progress label, the round trip
 *   on success, and a plain sentence when the daemon declines to start an agent that uses
 *   secret references, which is not a failure of the agent.
 * - **It says what the agent is (#1369).** The display name leads when the configuration sets
 *   one, with the id under it; then the kind (the product its command starts, which the daemon
 *   reads from the command's file name), the default model, and the command itself. A daemon
 *   before protocol 2.34 sends none of these, and the card is then the id alone, as before.
 *   The command is the executable only: no argument or environment value is on `AgentView`.
 * - **Command not found leads somewhere (#1369).** "Check its command" opens Config on this
 *   agent's entry, when the surface has somewhere to open it.
 */
import { useContext, type JSX } from "react";
import { AGENT_HEALTH_PRESENTATION } from "@orrery/design";
import { agentKindLabel, type AgentView } from "@orrery/protocol";
import { Button, Chip, Text, Time, textClass } from "../ui/index.js";
import { transportLabel } from "./agent-groups.js";
import type { TestReport } from "./use-agents.js";
import { AgentLinksContext, useLandOnCard } from "./agent-links.js";
import "./agent-card.css";

export interface AgentCardProps {
  agent: AgentView;
  /** False when the daemon is not answering: the timestamps stop reading as relative. */
  live: boolean;
  /**
   * Open this agent's permission policy (#176). A read, not a write — the policy is
   * `config.get`'s and a `--read-only` daemon answers it — so the action is present
   * whatever the connection says, and it is the *editor* inside that goes read-only.
   *
   * Absent means there is nowhere to open it: the card is mounted somewhere with no panel
   * to put it in, and a button that did nothing would be worse than no button.
   */
  onEditPermissions?: () => void;
  onModels?: () => void;
  /**
   * Test this agent's connection (#1361). Absent where the daemon or the bridge has no
   * `agents.ping`: the control is absent rather than disabled, like every other.
   */
  onTest?: () => void;
  /** A test is in flight for this agent. */
  testing?: boolean;
  /** Why Test connection cannot be pressed right now, in `disabledReason` words. */
  testBlocked?: string;
  /** What the last test said, until the list is read again. */
  test?: TestReport;
}

export function AgentCard({
  agent,
  live,
  onEditPermissions,
  onModels,
  onTest,
  testing = false,
  testBlocked,
  test,
}: AgentCardProps): JSX.Element {
  /* The surface's links (#1369), from context so the host sections between need not carry
     them: which card a link selected, and where "Check its command" goes. */
  const links = useContext(AgentLinksContext);
  const selected = links.focus?.agentId === agent.id;
  const card = useLandOnCard(agent.id, links.focus);
  const openSettings = links.openSettings;
  const onOpenSettings = openSettings === undefined ? undefined : () => openSettings(agent.id);
  const { word, glyph } = AGENT_HEALTH_PRESENTATION[agent.state];
  const transport = transportLabel(agent.hostType);
  const show = live ? "both" : "absolute";
  const named = agent.name !== undefined && agent.name !== agent.id;
  const kind = agentKindLabel(agent.kind);
  const about = [
    kind,
    named ? agent.id : undefined,
    agent.defaultModel === undefined ? undefined : `model ${agent.defaultModel}`,
  ].filter((part): part is string => part !== undefined);
  /* The daemon's health keeps its own error, and the last test's failure is shown beside it
     whenever it says something else — a call the daemon never answered leaves an old
     `lastError` in place, and a retry must not read as that old failure again. */
  const testError =
    test?.outcome === "failed" &&
    (agent.lastError === undefined ||
      agent.lastError.code !== test.error.code ||
      agent.lastError.message !== test.error.message)
      ? test.error
      : undefined;

  return (
    <article
      ref={card}
      className={[
        "orrery-agent",
        agent.state === "ok" ? "" : `orrery-agent--${agent.state}`,
        selected ? "orrery-agent--selected" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      /* The state word first, so the card reads as "degraded, gemini" — the same ordering
         the run rows use (docs/design/50-accessibility-and-keyboard.md). A display name joins
         the id rather than replacing it: the id is what a workflow and a role name. */
      aria-label={`${word}, ${named ? `${agent.name} (${agent.id})` : agent.id}${kind ? `, ${kind}` : ""}${agent.commandMissing ? ", command not found" : ""}`}
      data-agent-id={agent.id}
      /* Focusable by script only, so `orrery://agent/<id>` can put focus on it (#1369). */
      tabIndex={-1}
    >
      <span className={`orrery-agent__health orrery-agent__health--${agent.state} ${textClass("caption")}`}>
        <span aria-hidden="true">{glyph}</span>
        <span>{word}</span>
      </span>
      {/* One line each. The name takes the room it needs and the host label gives way, and
          either one that runs out truncates at its end — so each carries its whole value in
          its title (components.css, `.orrery-agent`). */}
      {named ? (
        <span
          className={`orrery-agent__name orrery-agent__name--display ${textClass("label-strong")}`}
          title={agent.name}
        >
          {agent.name}
        </span>
      ) : (
        <span className={`orrery-agent__name ${textClass("mono-strong")}`} title={agent.id}>
          {agent.id}
        </span>
      )}
      <span
        className={`orrery-agent__host ${textClass("caption")}`}
        title={transport === undefined ? agent.hostId : `${agent.hostId} · ${transport}`}
      >
        <span className={`orrery-id ${textClass("mono-id")}`}>{agent.hostId}</span>
        {transport !== undefined && <Text style="caption">{` · ${transport}`}</Text>}
      </span>

      {/* What it is (#1369): kind, then the id when a name stood in for it, then the default
          model; and on its own line the command, verbatim and mono because it is the
          configuration's (rule 8), truncating at its end with the whole of it in its title. */}
      {about.length > 0 && (
        <Text style="caption" className="orrery-agent__about">
          {about.join(" · ")}
        </Text>
      )}
      {agent.command !== undefined && (
        <span className={`orrery-agent__command ${textClass("mono-id")}`} title={agent.command}>
          {agent.command}
        </span>
      )}

      {/* Every role, wrapping inside the card: a workflow picks an agent by role, so a role
          that ran out past the card's edge — or hid behind a "+3" — is the one a person
          was looking for. A card is not a row, so it may take the extra line. */}
      {agent.roles.length > 0 && (
        <span className="orrery-agent__roles orrery-chips">
          {agent.roles.map((role) => (
            <Chip key={role}>{role}</Chip>
          ))}
        </span>
      )}

      <div className="orrery-agents__meta">
        {agent.commandMissing ? (
          /* The daemon looked for the command on its own host and it is not there (#1200), so
             this agent cannot start, which is not the same as nobody having asked it yet. It
             stays beside the failure a Test connection records (#1361), because it is the
             half of the answer that says what to change. */
          <span className="orrery-agent__missing">
            <Text style="caption" className="orrery-agents__unknown">
              Command not found on this host.
            </Text>
            {onOpenSettings !== undefined ? (
              <Button
                size="sm"
                tone="ghost"
                onClick={onOpenSettings}
                aria-label={`Check the command of ${agent.id} in Settings`}
              >
                Check its command in Settings
              </Button>
            ) : (
              <Text style="caption" className="orrery-agents__unknown">
                Check the agent&apos;s command in Settings.
              </Text>
            )}
          </span>
        ) : agent.state === "unknown" && test?.outcome !== "not-started" ? (
          /* Not a placeholder and not an error: nothing has asked this agent anything since
             the daemon started, and there is nothing older to fall back on because health
             does not survive a restart (#222). */
          <Text style="caption" className="orrery-agents__unknown">
            Not contacted since the daemon started.
          </Text>
        ) : null}
        {test?.outcome === "not-started" && (
          /* The daemon declined, and learned nothing about the agent, so its health is as it
             was. Said as what happened rather than as a failure (#1361). */
          <Text style="caption" className="orrery-agents__unknown">
            Not tested: this agent uses secret references, which a connection test does not pass to it. Its first run
            contacts it.
          </Text>
        )}
        {agent.state !== "unknown" && (
          <>
            {agent.lastHandshakeAt !== undefined && (
              <Metric label="Last connected">
                <Time at={new Date(agent.lastHandshakeAt)} show={show} />
              </Metric>
            )}
            {agent.lastSeenAt !== undefined && (
              <Metric label="Last seen">
                <Time at={new Date(agent.lastSeenAt)} show={show} />
              </Metric>
            )}
            {agent.roundTripMs !== undefined && (
              <Metric label="Time to connect">
                {/* The last *successful* handshake's, which survives a later failure: a down
                    agent still reports what it cost when it last worked. */}
                <span className={`orrery-agent__metric ${textClass("mono-id")}`}>{`${agent.roundTripMs} ms`}</span>
              </Metric>
            )}
            {agent.consecutiveFailures > 0 && (
              <Metric label="Failed connections">
                <span className={`orrery-agent__metric ${textClass("mono-id")}`}>{agent.consecutiveFailures}</span>
              </Metric>
            )}
          </>
        )}
        {agent.usageLimits !== undefined && agent.usageLimits.windows.length > 0 && (
          /* The login's usage windows, as the agent's last session reported them (#1179): a
             snapshot, so it says when. A workflow's usage hold reads the same numbers. */
          <div className="orrery-agents__usage" data-usage-limits="">
            <Metric label={agent.usageLimits.plan ? `Usage (${agent.usageLimits.plan} plan)` : "Usage"}>
              <Time at={new Date(agent.usageLimits.observedAt)} show={show} />
            </Metric>
            {agent.usageLimits.windows.map((w) => (
              <Metric key={w.name} label={w.name}>
                <>
                  <span className={`orrery-agent__metric ${textClass("mono-id")}`}>
                    {`${Math.round(w.usedPercent)}% used${w.resetsAt ? ", resets " : ""}`}
                  </span>
                  {w.resetsAt ? <Time at={new Date(w.resetsAt)} show="absolute" /> : <></>}
                </>
              </Metric>
            ))}
          </div>
        )}
        {test?.outcome === "ok" && test.roundTripMs !== undefined && (
          <Text style="caption" className="orrery-agents__unknown">
            {`Connected in ${test.roundTripMs} ms.`}
          </Text>
        )}
      </div>

      {/* Only a down agent has one — the tracker keeps it exactly while the state holds —
          and it is the whole of why the card is red, so it is on the card and not in a
          tooltip. Mono: the daemon produced it (rule 8). */}
      {agent.lastError !== undefined && (
        <div className={`orrery-agents__error ${textClass("mono-log")}`}>
          <span className="orrery-agents__error-code">{agent.lastError.code}</span>
          <span>{agent.lastError.message}</span>
        </div>
      )}
      {testError !== undefined && (
        <div className={`orrery-agents__error ${textClass("mono-log")}`} data-test-error="">
          <span className="orrery-agents__error-code">{`Test connection failed · ${testError.code}`}</span>
          <span>{testError.message}</span>
        </div>
      )}

      {/* The card's actions. Each names the agent so that the accessible name is
          unambiguous with four cards on screen, and so the palette's keyless entry and this
          button read as the same command. */}
      {(onModels || onTest !== undefined || onEditPermissions !== undefined) && (
        <div className="orrery-agents__actions">
          {onTest !== undefined && (
            <Button
              size="sm"
              tone="ghost"
              onClick={onTest}
              aria-label={`Test connection to ${agent.id}`}
              aria-busy={testing || undefined}
              disabled={testing || testBlocked !== undefined}
              {...(testBlocked === undefined ? {} : { disabledReason: testBlocked })}
            >
              {testing ? "Testing\u2026" : "Test connection"}
            </Button>
          )}
          {onModels && (
            <Button size="sm" tone="ghost" onClick={onModels} aria-label={`Models for ${agent.id}`}>
              Models
            </Button>
          )}
          {onEditPermissions !== undefined && (
            <Button size="sm" tone="ghost" onClick={onEditPermissions} aria-label={`Permissions for ${agent.id}`}>
              Permissions
            </Button>
          )}
        </div>
      )}
    </article>
  );
}

/** A label and its value, on one line of the card's metric block. */
function Metric({ label, children }: { label: string; children: JSX.Element }): JSX.Element {
  return (
    <span className="orrery-agents__metric-row">
      <Text style="caption" className="orrery-agents__metric-label">
        {label}
      </Text>
      {children}
    </span>
  );
}
