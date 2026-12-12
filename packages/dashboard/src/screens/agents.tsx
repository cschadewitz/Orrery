/**
 * Agents (#2009): from `dashboard.agents`, three parts read separately. The configured agents,
 * each with its kind, host, roles, handshake health (glyph and word) and last handshake; the
 * daemon's agent sessions in use against its cap; and the live sessions, each with the run and
 * step it serves, for the runs this session can see. A part this session cannot read says "No
 * access" (a credential without `agents.read` sees that on the agents), never an empty list.
 *
 * Status and structure only: nothing an agent printed, no command line, no failure text.
 */
import type { JSX } from "react";
import { PART_GRANTS } from "../contract.js";
import type { ReadState } from "../controller.js";
import type { AgentsData } from "../read-packet.js";
import { href } from "../route.js";
import { AsOf, HealthChip, Link, ObjectId, Pairs, Part, Pending, ScreenTitle, StatusChip, Time } from "../ui.js";
import { counted, plain } from "../words.js";

type Agent = Extract<AgentsData["agents"], { state: "ok" }>["value"]["items"][number];
type Live = Extract<AgentsData["liveSessions"], { state: "ok" }>["value"]["items"][number];

/** The agent kinds this build names; any other word reads as `custom`, as the contract says. */
const KINDS = new Set(["claude", "codex", "orrery-daemon", "custom"]);

function AgentLine({ agent }: { agent: Agent }): JSX.Element {
  const facts: (JSX.Element | string)[] = [
    `kind ${KINDS.has(agent.kind) ? agent.kind : "custom"}`,
    <span key="host">
      host <span className="orrery-mono">{agent.hostId}</span>
    </span>,
    agent.roles.length === 0
      ? "no roles"
      : `${agent.roles.length === 1 ? "role" : "roles"} ${agent.roles.join(", ")}${agent.rolesCompleteness === "truncated" ? " and more" : ""}`,
    agent.lastHandshakeAt ? (
      <span key="hs">
        last handshake <Time at={agent.lastHandshakeAt} />
      </span>
    ) : (
      "no handshake yet"
    ),
  ];
  if (agent.failure) facts.push(`failure ${agent.failure.code}`);
  if (agent.sessions)
    facts.push(
      agent.sessions.cap === undefined
        ? `${counted(agent.sessions.inUse, "session")} in use`
        : `${agent.sessions.inUse} of ${agent.sessions.cap} sessions in use`,
    );
  return (
    <div className="orrery-dash-row">
      <div className="orrery-dash-row__head">
        <HealthChip health={agent.health} />
        <span className="orrery-dash-row__name orrery-text-label-strong">
          {agent.name ? (
            <span className="orrery-objid-named">
              <span className="orrery-objid-named__name">{plain(agent.name)}</span>
              <span className="orrery-objid orrery-objid--faint orrery-text-mono-id" title={agent.agentId}>
                {agent.agentId}
              </span>
            </span>
          ) : (
            <span className="orrery-mono orrery-truncate" title={agent.agentId}>
              {agent.agentId}
            </span>
          )}
        </span>
      </div>
      <p className="orrery-dash-row__facts orrery-text-caption orrery-muted">
        {facts.map((fact, i) => (
          <span key={i}>{fact}</span>
        ))}
      </p>
    </div>
  );
}

function LiveLine({ live }: { live: Live }): JSX.Element {
  return (
    <div className="orrery-dash-row">
      <div className="orrery-dash-row__head">
        <StatusChip status={live.status} aligned />
        <Link
          to={href({ screen: "run", runId: live.runId })}
          className="orrery-dash-row__name orrery-text-label-strong"
        >
          <ObjectId id={live.runId} kind="run" name="Run" />
        </Link>
      </div>
      <p className="orrery-dash-row__facts orrery-text-caption orrery-muted">
        <span>
          <ObjectId id={live.stepRunId} kind="step" name={live.nodeId} />
        </span>
        <span>
          agent <span className="orrery-mono">{live.agent.agentId}</span>
          {live.agent.hostId && (
            <>
              {" on "}
              <span className="orrery-mono">{live.agent.hostId}</span>
            </>
          )}
        </span>
        <span>
          since <Time at={live.since} />
        </span>
      </p>
    </div>
  );
}

function Card({ id, title, children }: { id: string; title: string; children: JSX.Element }): JSX.Element {
  return (
    <section className="orrery-card orrery-dash-card" aria-labelledby={id}>
      <h2 id={id} className="orrery-text-heading">
        {title}
      </h2>
      {children}
    </section>
  );
}

export function Agents({ read }: { read: ReadState<AgentsData> }): JSX.Element {
  const shown = read.shown;
  if (!shown)
    return (
      <>
        <ScreenTitle>Agents</ScreenTitle>
        <Pending problem={read.problem} what="the agents" />
      </>
    );
  const { agents, sessions, liveSessions } = shown.data;
  return (
    <>
      <ScreenTitle>Agents</ScreenTitle>
      <AsOf at={shown.asOf} held={shown.held.agents ?? shown.held.sessions ?? shown.held.liveSessions} />
      <div className="orrery-dash-grid">
        <Card id="dash-agents-slots" title="Agent sessions">
          <Part part={sessions} grant={PART_GRANTS.agents.sessions}>
            {(slots) => (
              <Pairs
                rows={[
                  ["In use", slots.cap === undefined ? `${slots.inUse}, no cap` : `${slots.inUse} of ${slots.cap}`],
                  ["Queued", String(slots.queued)],
                ]}
              />
            )}
          </Part>
        </Card>
        <Card id="dash-agents-live" title="Live sessions">
          <Part part={liveSessions} grant={PART_GRANTS.agents.liveSessions}>
            {(live) =>
              live.items.length === 0 ? (
                <p className="orrery-text-body">No step of a run this session can see has a session open.</p>
              ) : (
                <>
                  <ul className="orrery-dash-rows" aria-label={counted(live.items.length, "live session")}>
                    {live.items.map((item) => (
                      <li key={item.stepRunId}>
                        <LiveLine live={item} />
                      </li>
                    ))}
                  </ul>
                  {live.completeness === "truncated" && (
                    <p className="orrery-text-caption orrery-muted">More than fit: the list is partial.</p>
                  )}
                </>
              )
            }
          </Part>
        </Card>
      </div>
      <section className="orrery-dash-section" aria-labelledby="dash-agents-list">
        <h2 id="dash-agents-list" className="orrery-text-heading">
          Configured agents
        </h2>
        <Part part={agents} grant={PART_GRANTS.agents.agents}>
          {(list) =>
            list.items.length === 0 ? (
              <p className="orrery-text-body">No agent is configured.</p>
            ) : (
              <>
                <ul className="orrery-dash-rows" aria-label={counted(list.items.length, "agent")}>
                  {list.items.map((agent) => (
                    <li key={agent.agentId}>
                      <AgentLine agent={agent} />
                    </li>
                  ))}
                </ul>
                {list.completeness === "truncated" && (
                  <p className="orrery-text-caption orrery-muted">More agents than fit: the list is partial.</p>
                )}
              </>
            )
          }
        </Part>
      </section>
    </>
  );
}
