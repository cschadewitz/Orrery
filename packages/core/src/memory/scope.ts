/**
 * The scope filter (ADR 0012): which entries a session may be told, and how entries on one topic
 * rank against each other. This is the guarantee that a user's entries never reach another
 * user's runs and that a project's or repo's entries never reach a session elsewhere; the brief
 * composer (#1396) reads memory through it and nothing else.
 */
import { MEMORY_PLACE_PRECEDENCE, type MemoryEntry, type MemoryStatus } from "../model/memory.js";
import { placeContains, type MemorySessionPlace } from "./place.js";

/** Who is reading memory, and where. */
export interface MemoryReader {
  /**
   * The principal the run works for (#1395). `undefined` for a run that works for nobody (a
   * triggered run): it reads shared entries only.
   */
  readonly person?: string | undefined;
  readonly place: MemorySessionPlace;
}

/**
 * Whether `entry` may reach `reader`: its owner is shared or the reader's person, and its place
 * contains the reader's place. Status is not considered here; `selectMemory` does that.
 */
export function memoryInScope(entry: MemoryEntry, reader: MemoryReader): boolean {
  const owned =
    entry.owner.kind === "shared" || (reader.person !== undefined && entry.owner.principal === reader.person);
  return owned && placeContains(entry.place, reader.place);
}

export interface MemoryConflict {
  readonly topic: string;
  /**
   * `personal-vs-shared`: the reader's own entries and shared ones on one topic. Both are kept;
   * the shared ones come first and the personal ones never override them.
   * `same-precedence`: more than one entry of one owner at the same place on one topic.
   */
  readonly kind: "personal-vs-shared" | "same-precedence";
  readonly entryIds: readonly string[];
}

export interface ScopedMemory {
  /** What the reader may be told: shared before personal, narrowest place first, then oldest. */
  readonly entries: readonly MemoryEntry[];
  /** In scope but replaced by a narrower entry of the same owner on the same topic. */
  readonly overridden: readonly { readonly entry: MemoryEntry; readonly by: string }[];
  readonly conflicts: readonly MemoryConflict[];
}

const rank = (entry: MemoryEntry) => MEMORY_PLACE_PRECEDENCE.indexOf(entry.place.kind);
const order = (a: MemoryEntry, b: MemoryEntry) =>
  (a.owner.kind === b.owner.kind ? 0 : a.owner.kind === "shared" ? -1 : 1) ||
  rank(a) - rank(b) ||
  (a.createdAt < b.createdAt ? -1 : a.createdAt > b.createdAt ? 1 : 0) ||
  (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);

/**
 * The entries `reader` may be told, from `entries` (the current entries, e.g. `memoryEntries`).
 * Only entries in `statuses` (`active` by default) and in scope count. On one topic, within one
 * owner (shared, or the reader's own), the narrowest place wins (repo, then project, then
 * everywhere) and the wider entries are `overridden`. A personal entry never overrides a shared
 * one: both stay, labelled as a conflict.
 */
export function selectMemory(
  entries: Iterable<MemoryEntry>,
  reader: MemoryReader,
  options: { statuses?: readonly MemoryStatus[] } = {},
): ScopedMemory {
  const statuses = options.statuses ?? ["active"];
  const kept: MemoryEntry[] = [];
  const overridden: { entry: MemoryEntry; by: string }[] = [];
  const conflicts: MemoryConflict[] = [];
  const byTopic = new Map<string, MemoryEntry[]>();
  for (const entry of entries) {
    if (!statuses.includes(entry.status) || !memoryInScope(entry, reader)) continue;
    if (entry.topic === undefined) kept.push(entry);
    else byTopic.set(entry.topic, [...(byTopic.get(entry.topic) ?? []), entry]);
  }
  for (const topic of [...byTopic.keys()].sort()) {
    const sides = { shared: [] as MemoryEntry[], user: [] as MemoryEntry[] };
    for (const entry of byTopic.get(topic)!) sides[entry.owner.kind].push(entry);
    const winners: Record<"shared" | "user", MemoryEntry[]> = { shared: [], user: [] };
    for (const side of ["shared", "user"] as const) {
      const group = sides[side].sort(order);
      if (group.length === 0) continue;
      const best = rank(group[0]!);
      winners[side] = group.filter((entry) => rank(entry) === best);
      for (const entry of group) if (rank(entry) !== best) overridden.push({ entry, by: winners[side][0]!.id });
      if (winners[side].length > 1)
        conflicts.push({ topic, kind: "same-precedence", entryIds: winners[side].map((entry) => entry.id) });
      kept.push(...winners[side]);
    }
    if (winners.shared.length > 0 && winners.user.length > 0)
      conflicts.push({
        topic,
        kind: "personal-vs-shared",
        entryIds: [...winners.shared, ...winners.user].map((entry) => entry.id),
      });
  }
  return { entries: kept.sort(order), overridden, conflicts };
}
