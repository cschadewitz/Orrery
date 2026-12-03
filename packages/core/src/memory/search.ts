/**
 * Memory search (#1398, incubating flag `project-memory`; ADR 0012): what an agent step finds
 * when it asks project memory a question mid-turn, through ORCA's `memory_search` tool.
 *
 * It searches only what the brief could draw on: the entries the scope filter (`selectMemory`)
 * let through for the step's reader and place, active ones only, and private ones only when the
 * workspace allows them in a brief. Each line is shown as the brief shows it (`briefLine`).
 *
 * Ranking is lexical: an entry scores for each distinct query term found in its text, why or
 * topic (a topic match counts double), and ties are broken as the brief breaks them (place, kind,
 * trust, recency). Entries matching no term are not returned. Bounded: at most `limit` results,
 * and at most `maxChars` characters of text, footer included.
 */
import type { MemoryEntry, MemoryKind, MemoryTrust } from "../model/memory.js";
import { MEMORY_PLACE_PRECEDENCE } from "../model/memory.js";
import { briefLine } from "./brief.js";

/** The default and largest number of results one search returns. */
export const MEMORY_SEARCH_LIMIT = 8;
export const MEMORY_SEARCH_MAX_LIMIT = 20;
/** The most text one search returns, header included. */
export const MEMORY_SEARCH_MAX_CHARS = 4000;
/** The longest query that is read; the rest is ignored. */
export const MEMORY_SEARCH_MAX_QUERY_CHARS = 500;
/** At most this many distinct terms of a query count. */
const MAX_TERMS = 32;

const KIND_ORDER: readonly MemoryKind[] = ["convention", "preference", "lesson", "rationale", "context", "person"];
const TRUST_ORDER: readonly MemoryTrust[] = ["stated", "confirmed", "inferred"];

export interface MemorySearchOptions {
  readonly query: string;
  /** Now (ISO), for ages. */
  readonly now: string;
  /** Whether the workspace allows private entries in a brief, and so in a search. Default: not. */
  readonly allowPrivate?: boolean;
  /** Clamped to 1..`MEMORY_SEARCH_MAX_LIMIT`; default `MEMORY_SEARCH_LIMIT`. */
  readonly limit?: number;
  /** At most `MEMORY_SEARCH_MAX_CHARS`. */
  readonly maxChars?: number;
}

export interface MemorySearchResult {
  /** What the agent is answered. */
  readonly text: string;
  /** What it was shown: ids and revisions, never text. */
  readonly entries: readonly { readonly id: string; readonly revision: string }[];
  /** Matching entries left out: over the limit or the size cap. */
  readonly omitted: number;
}

/** Lower-case words of two or more letters or digits. */
export function searchTerms(text: string): string[] {
  const words =
    text
      .slice(0, MEMORY_SEARCH_MAX_QUERY_CHARS)
      .toLowerCase()
      .match(/[\p{L}\p{N}]{2,}/gu) ?? [];
  return [...new Set(words)].slice(0, MAX_TERMS);
}

/** Search `entries` (what `selectMemory` returned for the step's reader) for `options.query`. */
export function searchMemory(entries: readonly MemoryEntry[], options: MemorySearchOptions): MemorySearchResult {
  const terms = searchTerms(options.query);
  const limit = Math.max(1, Math.min(Math.floor(options.limit ?? MEMORY_SEARCH_LIMIT), MEMORY_SEARCH_MAX_LIMIT));
  const maxChars = Math.min(options.maxChars ?? MEMORY_SEARCH_MAX_CHARS, MEMORY_SEARCH_MAX_CHARS);
  const visible = entries.filter(
    (entry) => entry.status === "active" && (options.allowPrivate === true || entry.visibility === "shareable"),
  );
  const scored = terms.length
    ? visible
        .map((entry) => ({ entry, score: score(entry, terms) }))
        .filter((hit) => hit.score > 0)
        .sort((a, b) => b.score - a.score || byRank(a.entry, b.entry))
    : [];
  const header = scored.length
    ? `Project memory notes matching "${clip(options.query)}", best first. Weigh an inferred or old note accordingly.`
    : `No project memory notes match "${clip(options.query)}".`;
  const lines: string[] = [];
  const shown: MemoryEntry[] = [];
  let size = header.length;
  for (const { entry } of scored) {
    if (shown.length >= limit) break;
    const line = briefLine(entry, options.now);
    if (size + 1 + line.length > maxChars) break;
    size += 1 + line.length;
    lines.push(line);
    shown.push(entry);
  }
  // The cap holds for the whole answer, footer included: drop the last line kept until it fits.
  const render = () => {
    const omitted = scored.length - shown.length;
    const footer = omitted ? `\n(${omitted} more matching note${omitted === 1 ? "" : "s"} left out.)` : "";
    return { text: [header, ...lines].join("\n") + footer, omitted };
  };
  let rendered = render();
  while (shown.length && rendered.text.length > maxChars) {
    shown.pop();
    lines.pop();
    rendered = render();
  }
  const { text, omitted } = rendered;
  return {
    text,
    entries: shown.map((entry) => ({ id: entry.id, revision: entry.updatedAt })),
    omitted,
  };
}

function score(entry: MemoryEntry, terms: readonly string[]): number {
  const body = new Set(searchTerms(`${entry.text} ${entry.why ?? ""}`.slice(0, 20_000)));
  const topic = new Set(entry.topic ? searchTerms(entry.topic) : []);
  let total = 0;
  for (const term of terms) total += (body.has(term) ? 1 : 0) + (topic.has(term) ? 2 : 0);
  return total;
}

/** The query as the answer repeats it: one line, at most 100 characters, no quotes. */
function clip(query: string): string {
  const one = query.replace(/\s+/g, " ").replace(/"/g, "'").trim();
  return one.length > 100 ? `${one.slice(0, 100)}…` : one;
}

const recency = (entry: MemoryEntry) => entry.lastConfirmed ?? entry.updatedAt;
const byRank = (a: MemoryEntry, b: MemoryEntry) =>
  MEMORY_PLACE_PRECEDENCE.indexOf(a.place.kind) - MEMORY_PLACE_PRECEDENCE.indexOf(b.place.kind) ||
  KIND_ORDER.indexOf(a.kind) - KIND_ORDER.indexOf(b.kind) ||
  TRUST_ORDER.indexOf(a.trust) - TRUST_ORDER.indexOf(b.trust) ||
  (recency(a) < recency(b) ? 1 : recency(a) > recency(b) ? -1 : a.id < b.id ? -1 : 1);
