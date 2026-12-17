/**
 * Words for numbers, sizes and times (#2008, #2009). A count agrees with its noun and never splits
 * from it (RULES.md rule 15). Nothing here estimates: a figure is the daemon's, formatted.
 */
const NBSP = " ";

/**
 * Characters that reorder or hide text without showing themselves: the bidirectional embeddings,
 * overrides and isolates, and the zero-width characters and marks. A run title, a workflow, agent
 * or daemon name comes from whoever configured or started it, and one of these can make it read as
 * something it is not (#2016; the design's "Rendering" rule). They are removed before such text is
 * shown; nothing else is changed, and the text is still a text node.
 */
const DECEPTIVE = /[\u061C\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u2069\uFEFF]/g;

/** `text` as a screen shows a name the daemon sent: without `DECEPTIVE` characters. */
export function plain(text: string): string {
  return text.replace(DECEPTIVE, "");
}

/** A count that agrees with its noun: `1 fixture packet`, `3 fixture packets`. */
export function counted(n: number, noun: string, plural = `${noun}s`): string {
  return `${n}${NBSP}${n === 1 ? noun : plural}`;
}

const decimal = (n: number): string => new Intl.NumberFormat("en", { maximumFractionDigits: 1 }).format(n);

/** A measured ratio as a percentage: CPU busy, never progress. */
export const percent = (ratio: number): string => `${decimal(ratio * 100)}${NBSP}%`;

export function bytes(value: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  const index = value < 1 ? 0 : Math.min(Math.floor(Math.log(value) / Math.log(1024)), units.length - 1);
  return `${decimal(value / 1024 ** index)}${NBSP}${units[index]}`;
}

/** How long between two instants, to the minute: `3 h 5 min`, `2 d 4 h`, `under a minute`. */
export function elapsed(fromIso: string, toIso: string): string {
  const minutes = Math.floor(Math.max(0, Date.parse(toIso) - Date.parse(fromIso)) / 60_000);
  if (minutes < 1) return "under a minute";
  const d = Math.floor(minutes / 1440);
  const h = Math.floor(minutes / 60) % 24;
  return d ? `${d}${NBSP}d ${h}${NBSP}h` : `${Math.floor(minutes / 60)}${NBSP}h ${minutes % 60}${NBSP}min`;
}

/** An instant in the reader's own time zone: `4 Oct 2026, 12:00:05`. */
export function clock(iso: string | number): string {
  return new Date(iso).toLocaleString("en-GB", { dateStyle: "medium", timeStyle: "medium" });
}

const WAITS: Readonly<Record<string, string>> = {
  "human-input": "a person",
  dependencies: "earlier steps",
  plan: "a plan",
  "agent-slot": "a free agent session",
  "child-run": "a child run",
  "agent-turn": "an agent's turn",
};
/** What a parked run or step waits on, from the engine's word. A word this build does not know is shown as sent. */
export const waitWord = (on: string): string => WAITS[on] ?? on;
