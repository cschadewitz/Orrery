/**
 * The dashboard's primitives (#2009), drawn with `@orrery/design`'s component classes the way the
 * desktop renderer's `ui/` draws them (the dashboard may not import the app). A status is always
 * its glyph and its word from `STATUS_PRESENTATION`; colour is the third channel. Every string is
 * rendered as text: nothing here takes HTML, and no href is built from daemon data.
 */
import type { JSX, MouseEvent, ReactNode } from "react";
import {
  AGENT_HEALTH_PRESENTATION,
  CONNECTION_PRESENTATION,
  STATUS_PRESENTATION,
  type AgentHealth,
  type RunStatus,
} from "@orrery/design";
import type { DashboardSection } from "@orrery/protocol";
import { SECTION_GRANTS } from "./contract.js";
import type { Link as LinkState } from "./controller.js";
import { navigate } from "./route.js";
import { clock } from "./words.js";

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
  to: string;
  children: ReactNode;
  className?: string;
  current?: boolean;
}): JSX.Element {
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
 * in its place: "No access", "Unavailable" or "Not measured", and why.
 */
export function Part<T>({
  part,
  name,
  children,
}: {
  part: DashboardSection<T>;
  name: keyof typeof SECTION_GRANTS;
  children: (value: T) => ReactNode;
}): JSX.Element {
  if (part.state === "ok") return <>{children(part.value)}</>;
  const grant = SECTION_GRANTS[name];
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
