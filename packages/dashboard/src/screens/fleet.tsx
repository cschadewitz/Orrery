/**
 * Fleet (#2013): on a hub, every daemon at once. One card for the hub itself, then one for each
 * member in the hub's configured order, each with its key counts, its link kind and how current
 * it is, and links into that daemon's runs, attention and agents. Above them, totals that say how
 * many daemons they cover: only the hub (while the page hears it) and members that are `current`
 * count. A member that is stale, not read yet, refused, not the daemon that was enrolled, or
 * without a dashboard is left out and says why in words, never as a zero.
 *
 * A stale member keeps the numbers it last gave, dimmed and marked with when it was last heard;
 * nothing about it is styled as live. A session that may not see members (a restricted scope)
 * sees the hub's own card and "No access" for each of the others.
 *
 * The totals add counts from several daemons, so no single list holds what they count: they are
 * the one place on the dashboard where a number is not a link. Each card's own numbers are.
 */
import type { JSX, ReactNode } from "react";
import { CONNECTION_PRESENTATION, type ConnectionState } from "@orrery/design";
import type { DashboardMemberReason, DashboardSection } from "@orrery/protocol";
import type { Link as LinkState, ReadState, ShownOverview } from "../controller.js";
import type { FleetData, FleetMember, OverviewData } from "../read-packet.js";
import { href } from "../route.js";
import { AsOf, Link, Part, Pending, ScreenTitle, Time } from "../ui.js";
import { counted, plain } from "../words.js";

/** Why a member is not current, in words. A fixed word from the hub, never its error text. */
export const REASON_WORDS: Readonly<Record<DashboardMemberReason, string>> = {
  "not-read-yet": "Not read yet.",
  unreachable: "Unreachable.",
  "tunnel-refused": "The link to it was refused.",
  "timed-out": "It did not answer in time.",
  busy: "It asked to be read less often.",
  late: "No answer for a while.",
  "invalid-answer": "It answered something this hub cannot read.",
  failed: "The read failed.",
  enrolling: "It is being enrolled.",
  "not-enrolled": "It is not enrolled for the dashboard.",
  expired: "Its credential has expired.",
  "credential-refused": "It refused the hub's credential.",
  "scope-changed": "Its credential now holds more than reads.",
  "workspace-changed": "Another workspace answers on its link.",
  "principal-changed": "It answers for another principal.",
  "no-dashboard": "It runs an earlier release, or its daemon-dashboard flag is off.",
  protocol: "It speaks a protocol this hub cannot read.",
  "scope-restricted": "This session's scope is restricted, so it sees no other daemon.",
};

const LINK_WORDS: Readonly<Record<FleetMember["link"], string>> = {
  ssh: "Linked over ssh",
  tailnet: "Linked over the tailnet",
};

/** How a daemon stands, as a glyph and a word, and the sentence that says why. */
interface Standing {
  readonly look: ConnectionState | undefined;
  readonly word: ReactNode;
  readonly why?: string | undefined;
}

/** A member's standing in words (design: "When a member is not current"). */
export function memberStanding(member: FleetMember): Standing {
  const why = member.reason === undefined ? undefined : REASON_WORDS[member.reason];
  switch (member.state) {
    case "current":
      return { look: "live", word: "Current" };
    case "stale":
      return {
        look: "disconnected",
        word: (
          <>
            Last heard <Time at={member.lastHeardAt!} />
          </>
        ),
        why,
      };
    case "never":
      return { look: "reconnecting", word: "Not read yet" };
    case "refused":
      return { look: "mismatch", word: "Sign-in refused. Enroll again.", why };
    case "identity-changed":
      return { look: "mismatch", word: "This is not the daemon that was enrolled.", why };
    case "unsupported":
      return {
        look: "mismatch",
        word: "This daemon does not serve a dashboard yet",
        why: member.release ? `It runs ${plain(member.release)}.` : why,
      };
    case "forbidden":
      return { look: undefined, word: "No access", why };
  }
}

/** A standing's glyph and word, colour third: the connection's own presentation. */
function StandingLine({ standing }: { standing: Standing }): JSX.Element {
  const presentation = standing.look === undefined ? undefined : CONNECTION_PRESENTATION[standing.look];
  return (
    <>
      <p className="orrery-text-label-strong">
        <span className={standing.look === undefined ? undefined : `orrery-conn orrery-conn--${standing.look}`}>
          {presentation && (
            <span className="orrery-dash-glyph" aria-hidden="true">
              {presentation.glyph}
            </span>
          )}
          <span>{standing.word}</span>
        </span>
      </p>
      {standing.why && <p className="orrery-text-caption orrery-muted">{standing.why}</p>}
    </>
  );
}

/** A part's count as a link to its rows, or what stands in for it. */
function Count<T>({
  part,
  name,
  to,
  words,
}: {
  part: DashboardSection<T>;
  name: "runs" | "attention" | "sessions";
  to: string | undefined;
  words: (value: T) => string;
}): JSX.Element {
  return (
    <li>
      <Part part={part} name={name}>
        {(value) => <Link to={to}>{words(value)}</Link>}
      </Part>
    </li>
  );
}

/** One daemon's key counts, each a link to that daemon's rows. */
function Counts({ data, daemon }: { data: OverviewData; daemon: string | undefined }): JSX.Element {
  const on = daemon === undefined ? {} : { daemon };
  return (
    <ul className="orrery-dash-facts orrery-text-body" aria-label="Key counts">
      <Count
        part={data.runs}
        name="runs"
        to={href({ screen: "runs", ...on })}
        words={(runs) => counted(runs.total, "run")}
      />
      <Count
        part={data.attention}
        name="attention"
        to={href({ screen: "attention", ...on })}
        words={(attention) => `${counted(attention.waiting, "ask")} waiting`}
      />
      <Count
        part={data.sessions}
        name="sessions"
        to={href({ screen: "agents", ...on })}
        words={(slots) =>
          slots.cap === undefined ? `${slots.inUse} sessions in use` : `${slots.inUse} of ${slots.cap} sessions in use`
        }
      />
    </ul>
  );
}

/** A card: the daemon's name as its heading, its id beside a name, then its body. */
function DaemonCard({
  id,
  name,
  daemonId,
  children,
}: {
  id: string;
  name: string;
  daemonId?: string;
  children: ReactNode;
}): JSX.Element {
  // A daemon's name and id are shown without bidirectional or zero-width characters (#2016);
  // links and lookups keep the id as the daemon sent it.
  const shownName = plain(name);
  const shownId = daemonId === undefined ? undefined : plain(daemonId);
  return (
    <li className="orrery-card orrery-dash-card">
      <section aria-labelledby={id}>
        <h2 id={id} className="orrery-text-heading">
          {shownName}
          {shownId !== undefined && shownId !== shownName && (
            <span className="orrery-dash-member-id orrery-text-mono-id orrery-muted"> {shownId}</span>
          )}
        </h2>
        {children}
      </section>
    </li>
  );
}

/** The hub's own card, from its overview. */
function HubCard({ overview, link }: { overview: ReadState<OverviewData>; link: LinkState }): JSX.Element {
  const shown = overview.shown as ShownOverview | undefined;
  const name = shown?.data.daemon.name ?? "This hub";
  return (
    <DaemonCard id="dash-fleet-hub" name={name}>
      <p className="orrery-text-caption orrery-muted">This hub, the daemon this page is on.</p>
      {!shown ? (
        <Pending problem={overview.problem} what="this hub" />
      ) : (
        <div className={link === "live" ? undefined : "orrery-stale-value"}>
          <StandingLine
            standing={
              link === "live"
                ? { look: "live", word: "Current" }
                : { look: link, word: "Not current", why: "This page is not hearing the hub." }
            }
          />
          <Counts data={shown.data} daemon={undefined} />
          <AsOf at={shown.asOf} />
        </div>
      )}
    </DaemonCard>
  );
}

/** A member's card: how it stands, its link, and its last counts where it gave any. */
function MemberCard({ member, index }: { member: FleetMember; index: number }): JSX.Element {
  const standing = memberStanding(member);
  const overview = member.overview;
  const links = member.state === "current" || member.state === "stale";
  return (
    <DaemonCard id={`dash-fleet-member-${index}`} name={member.name ?? member.id} daemonId={member.id}>
      <StandingLine standing={standing} />
      {member.state !== "forbidden" && (
        <p className="orrery-text-caption orrery-muted">
          {LINK_WORDS[member.link]}
          {member.release && member.state !== "unsupported" ? ` · runs ${plain(member.release)}` : ""}
        </p>
      )}
      {overview && (
        <div className={member.state === "current" ? undefined : "orrery-stale-value"}>
          {member.state !== "current" && <p className="orrery-text-caption">Not current: this is what it said then.</p>}
          <Counts data={overview.data} daemon={member.id} />
          <p className="orrery-text-caption orrery-muted">
            As of <Time at={overview.asOf} />.
          </p>
        </div>
      )}
      {links && (
        <nav aria-label={`${plain(member.name ?? member.id)}: its rows`}>
          <ul className="orrery-dash-facts orrery-text-label">
            <li>
              <Link to={href({ screen: "runs", daemon: member.id })}>Runs</Link>
            </li>
            <li>
              <Link to={href({ screen: "attention", daemon: member.id })}>Attention</Link>
            </li>
            <li>
              <Link to={href({ screen: "agents", daemon: member.id })}>Agents</Link>
            </li>
          </ul>
        </nav>
      )}
    </DaemonCard>
  );
}

/** One total over the daemons that can supply it, and how many of all of them that is. */
interface Total {
  readonly sum: number;
  readonly covered: number;
}

/**
 * The totals: what the hub (while live) and each `current` member say, part by part. A daemon
 * whose part is not `ok` adds nothing and is not counted as covered for that total.
 */
export function fleetTotals(
  hub: OverviewData | undefined,
  members: readonly FleetMember[],
): { daemons: number; current: number; runs: Total; waiting: Total; sessions: Total } {
  const sources = [
    ...(hub ? [hub] : []),
    ...members.filter((m) => m.state === "current" && m.overview).map((m) => m.overview!.data),
  ];
  const total = (pick: (data: OverviewData) => number | undefined): Total => {
    let sum = 0;
    let covered = 0;
    for (const data of sources) {
      const value = pick(data);
      if (value === undefined) continue;
      sum += value;
      covered += 1;
    }
    return { sum, covered };
  };
  return {
    daemons: 1 + members.length,
    current: sources.length,
    runs: total((d) => (d.runs.state === "ok" ? d.runs.value.total : undefined)),
    waiting: total((d) => (d.attention.state === "ok" ? d.attention.value.waiting : undefined)),
    sessions: total((d) => (d.sessions.state === "ok" ? d.sessions.value.inUse : undefined)),
  };
}

function Totals({ hub, fleet }: { hub: OverviewData | undefined; fleet: FleetData }): JSX.Element {
  const t = fleetTotals(hub, fleet.members);
  const of = (covered: number) => `${covered} of ${counted(t.daemons, "daemon")}`;
  const left = t.daemons - t.current;
  return (
    <section className="orrery-dash-section" aria-labelledby="dash-fleet-totals">
      <h2 id="dash-fleet-totals" className="orrery-text-heading">
        Totals
      </h2>
      <p className="orrery-text-body">{`Over ${of(t.current)}.`}</p>
      <ul className="orrery-dash-facts orrery-text-body" aria-label="Totals">
        <li>{`${counted(t.runs.sum, "run")} (${of(t.runs.covered)})`}</li>
        <li>{`${counted(t.waiting.sum, "ask")} waiting (${of(t.waiting.covered)})`}</li>
        <li>{`${t.sessions.sum} agent sessions in use (${of(t.sessions.covered)})`}</li>
      </ul>
      {left > 0 && (
        <p className="orrery-text-caption orrery-muted">
          {`Left out: ${counted(left, "daemon")} not current or not visible to this session. Each says why below.`}
        </p>
      )}
    </section>
  );
}

/** That the hub's saved member list is not the one it reads, and what a restart would change (#2331). */
function RestartPending({ fleet }: { fleet: FleetData }): JSX.Element | null {
  const saved = fleet.configuredMembers;
  if (!saved) return null;
  const running = fleet.members.map((member) => member.id);
  const only = (ids: readonly string[], others: readonly string[]) =>
    ids.filter((id) => !others.includes(id)).map(plain);
  const added = only(saved, running);
  const removed = only(running, saved);
  const changes = [
    ...(added.length ? [`adds ${added.join(", ")}`] : []),
    ...(removed.length ? [`removes ${removed.join(", ")}`] : []),
  ];
  return (
    <p className="orrery-text-body" data-fleet-restart="">
      {`Restart pending: this hub's saved list of members has changed, and it reads the list only when it starts. A restart ${changes.join(" and ") || "changes their order"}.`}
    </p>
  );
}

export function Fleet({
  hub,
  overview,
  fleet,
  link,
}: {
  /** Whether the daemon this page is on reads members. */
  hub: boolean;
  overview: ReadState<OverviewData>;
  fleet: ReadState<FleetData>;
  link: LinkState;
}): JSX.Element {
  if (!hub)
    return (
      <>
        <ScreenTitle>Fleet</ScreenTitle>
        <p className="orrery-text-body">This daemon reads no other daemons, so it has no fleet.</p>
      </>
    );
  const shown = fleet.shown;
  const hubData = link === "live" ? overview.shown?.data : undefined;
  return (
    <>
      <ScreenTitle>Fleet</ScreenTitle>
      {!shown ? (
        <Pending problem={fleet.problem} what="the fleet" />
      ) : (
        <>
          <AsOf at={shown.asOf} />
          <RestartPending fleet={shown.data} />
          <Totals hub={hubData} fleet={shown.data} />
          <ul
            className="orrery-dash-grid orrery-dash-cards"
            aria-label={counted(1 + shown.data.members.length, "daemon")}
          >
            <HubCard overview={overview} link={link} />
            {shown.data.members.map((member, i) => (
              <MemberCard key={member.id} member={member} index={i} />
            ))}
          </ul>
        </>
      )}
    </>
  );
}
