/**
 * The dashboard's primitives (#2009), drawn with `@orrery/design`'s component classes the way the
 * desktop renderer's `ui/` draws them (the dashboard may not import the app). A status is always
 * its glyph and its word from `STATUS_PRESENTATION`; colour is the third channel. Every string is
 * rendered as text: nothing here takes HTML, and no href is built from daemon data but by
 * `route.ts` and `file-bytes.ts`.
 */
import { createContext, useContext, type JSX, type MouseEvent, type ReactNode } from "react";
import {
  AGENT_HEALTH_PRESENTATION,
  CONNECTION_PRESENTATION,
  OBJECT_KIND_PRESENTATION,
  STATUS_PRESENTATION,
  type AgentHealth,
  type ObjectKind,
  type RunStatus,
} from "@orrery/design";
import type { DashboardSection } from "@orrery/protocol";
import { SECTION_GRANTS } from "./contract.js";
import type { Link as LinkState } from "./controller.js";
import { href, navigate } from "./route.js";
import { clock, plain } from "./words.js";

/** The one status chip: glyph and word, sized by `components.css` alone. */
export function StatusChip({ status, aligned = false }: { status: RunStatus; aligned?: boolean }): JSX.Element {
  const { word, glyph } = STATUS_PRESENTATION[status];
  return (
    <span className={`orrery-chip orrery-text-caption orrery-chip--${status}${aligned ? " orrery-chip--aligned" : ""}`}>
      <span className="orrery-chip__glyph" aria-hidden="true">
        {glyph}
      </span>
      <span className="orrery-chip__label">{word}</span>
    </span>
  );
}

/** An agent's handshake health: glyph and word. */
export function HealthChip({ health }: { health: AgentHealth }): JSX.Element {
  const { word, glyph } = AGENT_HEALTH_PRESENTATION[health];
  return (
    <span className={`orrery-agent__health orrery-agent__health--${health} orrery-text-caption`}>
      <span aria-hidden="true">{glyph}</span>
      <span>{word}</span>
    </span>
  );
}

/** A link inside the page: a plain click moves without a reload, anything else is the browser's. */
export function Link({
  to,
  children,
  className,
  current = false,
}: {
  /** `undefined`: there is no page to go to (a run whose id cannot be a path); plain text. */
  to: string | undefined;
  children: ReactNode;
  className?: string;
  current?: boolean;
}): JSX.Element {
  if (to === undefined) return <span className={className}>{children}</span>;
  const go = (event: MouseEvent<HTMLAnchorElement>) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    navigate(to);
  };
  return (
    <a href={to} onClick={go} className={className} {...(current ? { "aria-current": "page" as const } : {})}>
      {children}
    </a>
  );
}

/** An instant, in the reader's time zone, with the daemon's own UTC value in `title`. */
export function Time({ at }: { at: string | number }): JSX.Element {
  const iso = new Date(at).toISOString();
  return (
    <time dateTime={iso} title={iso}>
      {clock(at)}
    </time>
  );
}

/** The connection, as glyph, word and, when not live, when the daemon was last heard. */
export function Connection({ link, lastHeard }: { link: LinkState; lastHeard: number }): JSX.Element {
  const { word, glyph } = CONNECTION_PRESENTATION[link];
  return (
    <span className={`orrery-conn orrery-conn--${link} orrery-text-mono-id`}>
      <span aria-hidden="true">{glyph}</span>
      <span>{word}</span>
      {link !== "live" && (
        <span>
          · last heard <Time at={lastHeard} />
        </span>
      )}
    </span>
  );
}

const UNAVAILABLE: Record<"no-source" | "busy" | "failed", string> = {
  "no-source": "Nothing on this daemon supplies it.",
  busy: "The daemon was busy.",
  failed: "The read failed.",
};

/**
 * One part of a packet: its value when it is `ok`, otherwise what stands in for it. Never a zero
 * in its place: "No access", "Unavailable" or "Not measured", and why. `name` is an overview
 * part; a row packet's part names its `grant` (`PART_GRANTS`) instead.
 */
export function Part<T>({
  part,
  name,
  grant: partGrant,
  children,
}: {
  part: DashboardSection<T>;
  name?: keyof typeof SECTION_GRANTS;
  grant?: string | null;
  children: (value: T) => ReactNode;
}): JSX.Element {
  if (part.state === "ok") return <>{children(part.value)}</>;
  const grant = name === undefined ? partGrant : SECTION_GRANTS[name];
  const [title, body] =
    part.state === "forbidden"
      ? ["No access", `Needs the ${grant ?? "read"} grant.`]
      : part.state === "unavailable"
        ? ["Unavailable", UNAVAILABLE[part.reason]]
        : ["Not measured", "Nothing on this daemon measures it."];
  return (
    <div className="orrery-dash-absent">
      <p className="orrery-text-label-strong">{title}</p>
      <p className="orrery-text-caption orrery-muted">{body}</p>
    </div>
  );
}

/** A screen's title, the first thing in `main`. */
export function ScreenTitle({ children }: { children: ReactNode }): JSX.Element {
  return <h1 className="orrery-dash-screen-title orrery-text-title">{children}</h1>;
}

/** A list of names and values (`.orrery-kv`), one pair a row. */
export function Pairs({ rows }: { rows: readonly (readonly [string, ReactNode])[] }): JSX.Element {
  return (
    <dl className="orrery-kv">
      {rows.map(([name, value]) => (
        <div key={name} className="orrery-kv__item">
          <dt className="orrery-kv__name orrery-text-label">{name}</dt>
          <dd className="orrery-kv__value orrery-text-label">{value}</dd>
        </div>
      ))}
    </dl>
  );
}

/** Characters of an id's tail a row shows, and the longest id in no known format drawn whole. */
const TAIL = 6;
const WHOLE = 12;

/**
 * An id on screen (AGENTS.md, "Ids"): the name leads, the id follows as a faint token, the
 * kind's glyph and the last six characters, with the whole id in `title`. A short id in no known
 * format is drawn whole. The id is text, never a link target.
 */
export function ObjectId({ id, kind, name }: { id: string; kind?: ObjectKind; name?: ReactNode }): JSX.Element {
  const prefix = /^([a-z]+)_(.+)$/.exec(id);
  const body = prefix?.[2] ?? id;
  const tail = body.length <= WHOLE ? body : body.slice(-TAIL);
  const presentation = kind === undefined ? undefined : OBJECT_KIND_PRESENTATION[kind];
  const token = (
    <span className={`orrery-objid${name === undefined ? "" : " orrery-objid--faint"} orrery-text-mono-id`} title={id}>
      {presentation && (
        <>
          <span className="orrery-objid__kind" aria-hidden="true">
            {presentation.glyph}
          </span>
          <span className="orrery-visually-hidden">{`${presentation.word} `}</span>
        </>
      )}
      <span className="orrery-objid__tail">{tail}</span>
    </span>
  );
  if (name === undefined) return token;
  return (
    <span className="orrery-objid-named">
      <span className="orrery-objid-named__name">{typeof name === "string" ? plain(name) : name}</span>
      {token}
    </span>
  );
}

/**
 * Newer and older pages of a list read by cursor. Both buttons stay in place, `aria-disabled`
 * at an end, so focus is never dropped when one has nowhere to go.
 */
export function Pager({
  label,
  page,
  onNewer,
  onOlder,
}: {
  label: string;
  /** 0 for the first page. */
  page: number;
  onNewer: (() => void) | undefined;
  onOlder: (() => void) | undefined;
}): JSX.Element | null {
  if (!onNewer && !onOlder) return null;
  const button = (word: string, go: (() => void) | undefined) => (
    <button
      type="button"
      className="orrery-btn orrery-btn--sm orrery-text-label"
      aria-disabled={go ? undefined : "true"}
      onClick={() => go?.()}
    >
      {word}
    </button>
  );
  return (
    <nav className="orrery-dash-pager" aria-label={label}>
      {button("Newer", onNewer)}
      <span className="orrery-text-caption orrery-muted">{`Page ${page + 1}`}</span>
      {button("Older", onOlder)}
    </nav>
  );
}

/** A read that has nothing to show yet, or whose packet was refused. Never an empty list. */
export function Pending({ problem, what }: { problem?: string | undefined; what: string }): JSX.Element {
  return (
    <p className="orrery-text-body">
      {problem === undefined
        ? `Reading ${what}.`
        : problem === "RUN_NOT_FOUND"
          ? "This run is not on this daemon, or this session cannot see it."
          : `Nothing is shown: the daemon's answer was refused (${problem}).`}
    </p>
  );
}

/** When a packet was read, and, if the daemon was too busy for a part, when that part was. */
export function AsOf({ at, held }: { at: string; held?: string | undefined }): JSX.Element {
  return (
    <p className="orrery-text-caption orrery-muted">
      As of <Time at={at} />.
      {held && (
        <>
          {" "}
          Not current: the daemon was busy. Last read <Time at={held} />.
        </>
      )}
    </p>
  );
}

/**
 * The hub's member whose rows a screen shows (#2013), or `undefined` for the daemon the page is
 * on. Every link a row screen builds to another of its rows stays on that daemon.
 */
export const OnDaemon = createContext<string | undefined>(undefined);

/** The path of a run's page on the daemon the screen shows, or `undefined` when it has none. */
export function useRunHref(): (runId: string) => string | undefined {
  const daemon = useContext(OnDaemon);
  return (runId) => href(daemon === undefined ? { screen: "run", runId } : { screen: "run", runId, daemon });
}
