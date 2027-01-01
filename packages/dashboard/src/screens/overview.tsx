/**
 * Overview (#2009): what this daemon is doing at a glance. Its name, release, protocol, uptime
 * and mode; a count for each of the eight statuses, each a link to the runs list filtered by it;
 * the waiting count; agent sessions against the cap; agent health; and the host's readings with
 * the snapshot's own warnings.
 *
 * Every count links to the rows it counts. A part the session cannot read says why instead of
 * a number. Nothing here is a completion percentage, a time remaining or a cost: the only
 * percentage is the CPU's measured utilisation.
 */
import type { JSX, ReactNode } from "react";
import { AGENT_HEALTH_STATES, RUN_STATUSES } from "@orrery/design";
import type { ResourceMetric, ResourceWarning } from "@orrery/protocol";
import type { ShownOverview } from "../controller.js";
import type { HostView } from "../read-packet.js";
import { href } from "../route.js";
import { HealthChip, Link, Pairs, Part, ScreenTitle, StatusChip, Time } from "../ui.js";
import { bytes, counted, elapsed, percent, plain } from "../words.js";

/** One part's card. `held`: when its value was read, if the daemon was too busy to read it again. */
function Card({
  id,
  title,
  held,
  children,
}: {
  id: string;
  title: string;
  held?: string | undefined;
  children: ReactNode;
}) {
  return (
    <section className="orrery-card orrery-dash-card" aria-labelledby={id}>
      <h2 id={id} className="orrery-text-heading">
        {title}
      </h2>
      {children}
      {held && (
        <p className="orrery-text-caption orrery-muted">
          Not current: the daemon was busy. As of <Time at={held} />.
        </p>
      )}
    </section>
  );
}

/** One reading's words, or why there is none. An unsupported metric says "not measured". */
function reading<T>(
  host: HostView,
  capability: HostView["capabilities"][number],
  metric: ResourceMetric<T>,
  words: (v: T) => string,
) {
  if (!host.capabilities.includes(capability) || metric.status === "unsupported") return "Not measured";
  if (!("value" in metric)) return `Unknown (${metric.reason})`;
  return metric.status === "stale" ? `${words(metric.value)} (stale)` : words(metric.value);
}

const WARNING_METRIC: Record<ResourceWarning["metric"], string> = {
  cpu: "CPU",
  memory: "Memory",
  memoryLimit: "Memory limit",
  swapActivity: "Swap activity",
  store: "Store disk",
  workspace: "Workspace disk",
  temp: "Temp space",
  snapshot: "Readings",
};
/** Each reading a "partial data" warning can be about, as the page names it. */
function unread(host: HostView): string[] {
  const readings: [string, { status: string; reason?: string }][] = [
    ["CPU", host.cpu],
    ["CPU limit", host.cpuLimit],
    ["Memory", host.memory],
    ["Memory limit", host.memoryLimit],
    ["Swap", host.swap],
    ["Swap activity", host.swapActivity],
    ["Boot identity", host.bootId],
    ...host.storage.map((disk): [string, { status: string; reason?: string }] => [ROLE[disk.role], disk.measurement]),
  ];
  return readings
    .filter(([, m]) => m.status !== "available" && m.status !== "stale")
    .map(([name, m]) =>
      m.status === "unsupported" ? `${name} not measured here` : `${name} unknown${m.reason ? ` (${m.reason})` : ""}`,
    );
}
function warning(w: ResourceWarning, host: HostView): string {
  if (w.basis === "missing-observation") {
    const names = unread(host);
    return names.length > 0 ? `Partial data: ${names.join("; ")}.` : "Partial data: some readings are unknown.";
  }
  if (w.basis === "expired-observation") return "Stale data: the readings are old.";
  const at =
    w.threshold === null
      ? ""
      : w.basis === "swap-bytes-per-second"
        ? ` of ${bytes(w.threshold)}/s`
        : ` of ${percent(w.threshold)}`;
  return `${WARNING_METRIC[w.metric] ?? "A reading"} is past its advisory threshold${at}.`;
}

const ROLE: Record<HostView["storage"][number]["role"], string> = {
  store: "Store disk",
  workspace: "Workspace disk",
  temp: "Temp space",
};

function Host({ host }: { host: HostView }) {
  const lines: [string, string][] = [
    [
      "CPU",
      reading(host, "cpu", host.cpu, (v) => `${percent(v.utilizationRatio)} busy · ${counted(v.logicalCores, "core")}`),
    ],
    [
      "Memory",
      reading(host, "memory", host.memory, (v) => `${bytes(v.availableBytes)} available of ${bytes(v.totalBytes)}`),
    ],
    ["Swap", reading(host, "swap", host.swap, (v) => `${bytes(v.usedBytes)} used of ${bytes(v.totalBytes)}`)],
    ...host.storage.map((disk): [string, string] => [
      ROLE[disk.role],
      reading(
        host,
        "storage",
        disk.measurement,
        (v) => `${bytes(v.availableBytes)} available of ${bytes(v.totalBytes)}`,
      ),
    ]),
  ];
  return (
    <>
      <Pairs rows={lines} />
      {host.warnings.length > 0 && (
        <ul className="orrery-dash-warnings orrery-text-caption" aria-label="Warnings">
          {host.warnings.map((w, i) => (
            <li key={i}>{warning(w, host)}</li>
          ))}
        </ul>
      )}
      <p className="orrery-text-caption orrery-muted">
        The whole machine, read at <Time at={host.collectedAt} />.
      </p>
    </>
  );
}

export function Overview({ overview, children }: { overview: ShownOverview; children?: ReactNode }): JSX.Element {
  const { data, held, asOf } = overview;
  const { daemon } = data;
  const mode = [
    daemon.readOnly ? "read-only: drives no run" : "",
    daemon.draining ? "draining: admits no new work" : "",
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <>
      <ScreenTitle>Overview</ScreenTitle>
      <p className="orrery-text-caption orrery-muted">
        As of <Time at={asOf} />.
      </p>
      <div className="orrery-dash-grid">
        {children}
        <Card id="dash-daemon" title="Daemon">
          <Pairs
            rows={[
              ["Name", daemon.name === undefined ? "No name given" : plain(daemon.name)],
              ["Release", daemon.release],
              ["Protocol", `${daemon.protocol.major}.${daemon.protocol.minor}`],
              ["Up for", elapsed(daemon.startedAt, asOf)],
              ["Mode", mode || "serving"],
            ]}
          />
        </Card>
        <Card id="dash-runs" title="Runs" held={held.runs}>
          <Part part={data.runs} name="runs">
            {(runs) => (
              <>
                <ul className="orrery-dash-counts" aria-label="Runs by status">
                  {RUN_STATUSES.map((status) => (
                    <li key={status}>
                      <Link to={href({ screen: "runs", status })} className="orrery-dash-count">
                        <StatusChip status={status} aligned />
                        <span className="orrery-dash-count__n orrery-text-mono-strong">{runs.counts[status]}</span>
                      </Link>
                    </li>
                  ))}
                </ul>
                <p className="orrery-text-label">
                  <Link to={href({ screen: "runs" })}>{counted(runs.total, "run")} in all</Link>
                </p>
              </>
            )}
          </Part>
        </Card>
        <Card id="dash-attention" title="Waiting on a person" held={held.attention}>
          <Part part={data.attention} name="attention">
            {(attention) => (
              <p className="orrery-text-body">
                <Link to={href({ screen: "attention" })}>{counted(attention.waiting, "ask")} waiting</Link>
              </p>
            )}
          </Part>
        </Card>
        <Card id="dash-sessions" title="Agent sessions" held={held.sessions}>
          <Part part={data.sessions} name="sessions">
            {(slots) => (
              <p className="orrery-text-body">
                <Link to={href({ screen: "agents" })}>
                  {slots.cap === undefined ? `${slots.inUse} in use, no cap` : `${slots.inUse} of ${slots.cap} in use`}
                </Link>
                {" · "}
                {counted(slots.queued, "queued", "queued")}
              </p>
            )}
          </Part>
        </Card>
        <Card id="dash-agents" title="Agents" held={held.agents}>
          <Part part={data.agents} name="agents">
            {(agents) => (
              <>
                <ul className="orrery-dash-counts" aria-label="Agents by health">
                  {AGENT_HEALTH_STATES.map((health) => (
                    <li key={health}>
                      <Link to={href({ screen: "agents" })} className="orrery-dash-count">
                        <HealthChip health={health} />
                        <span className="orrery-dash-count__n orrery-text-mono-strong">{agents.health[health]}</span>
                      </Link>
                    </li>
                  ))}
                </ul>
                <p className="orrery-text-label">
                  <Link to={href({ screen: "agents" })}>{counted(agents.total, "agent")} configured</Link>
                </p>
              </>
            )}
          </Part>
        </Card>
        <Card id="dash-host" title="Host" held={held.host}>
          <Part part={data.host} name="host">
            {(host) => <Host host={host} />}
          </Part>
        </Card>
      </div>
    </>
  );
}
