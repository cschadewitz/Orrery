/**
 * The moves one note has made (#1407), read from the memory journal (ADR 0012).
 *
 * An entry says what it is now; the journal says how it came to be: written, admitted, held,
 * confirmed, marked stale, moved on the promotion ladder, replaced. `memoryMoves` picks out one
 * note's, oldest first, each with when and by whom.
 *
 * Only what is about that note is returned. A consolidation is one event over many notes, so its
 * key and the other notes in it are left out; a linked copy is the copy's own beginning, and is
 * not listed as a move of the original. Another note is named only by id, and only when it
 * replaced this one or was replaced by it, which the entry itself already says.
 *
 * Who may ask is the caller's to decide (the engine's `MemoryService`): nothing here checks it.
 */
import type { MemoryLevel, MemoryOrigin, MemoryStatus } from "../model/memory.js";
import type { MemoryEvent } from "../model/memory-events.js";

export type MemoryMove = { readonly at: string; readonly origin: MemoryOrigin } & (
  | {
      readonly kind: "written";
      readonly status: MemoryStatus;
      readonly level: MemoryLevel;
      /** The notes it replaced as it was written. */
      readonly replaced: readonly string[];
    }
  /** A `memory.admitting` gate left it for a person (#1941): the gate's id and fixed code only. */
  | { readonly kind: "held"; readonly gate: string; readonly failed: boolean; readonly failure?: string }
  /** A proposal was admitted, replacing the note it named, if it named one. */
  | { readonly kind: "activated"; readonly replaced: readonly string[] }
  | { readonly kind: "confirmed" }
  | { readonly kind: "stale"; readonly reason: string }
  | { readonly kind: "level"; readonly from: MemoryLevel; readonly to: MemoryLevel; readonly reason: string }
  | { readonly kind: "superseded"; readonly by: string }
  /** It took the place of a note that was already there. */
  | { readonly kind: "replaced"; readonly replaced: readonly string[] }
);

/** What of an add a move needs, which a purge keeps. */
interface Added {
  readonly id: string;
  readonly status: MemoryStatus;
  readonly level: MemoryLevel;
  readonly supersedes: readonly string[];
  readonly replaces?: string | undefined;
}

/**
 * Every move of `entryId` in `events` (one whole journal, in order), oldest first. None when the journal
 * holds no such note, or says it was forgotten: a tombstone counts from the moment it is there, whether or
 * not the purge that empties the events before it has run. A note that is there has at least one move.
 */
export function memoryMoves(events: Iterable<MemoryEvent>, entryId: string): MemoryMove[] {
  const moves: MemoryMove[] = [];
  /** The note each proposal would replace once it is admitted. */
  const replaces = new Map<string, string>();

  const added = (at: string, origin: MemoryOrigin, entry: Added): void => {
    if (entry.replaces !== undefined) replaces.set(entry.id, entry.replaces);
    if (entry.id === entryId)
      moves.push({ at, origin, kind: "written", status: entry.status, level: entry.level, replaced: entry.supersedes });
    else if (entry.supersedes.includes(entryId)) moves.push({ at, origin, kind: "superseded", by: entry.id });
  };
  const batch = (at: string, origin: MemoryOrigin, entries: readonly Added[], confirmed: readonly string[]): void => {
    for (const entry of entries) added(at, origin, entry);
    if (confirmed.includes(entryId)) moves.push({ at, origin, kind: "confirmed" });
  };

  for (const event of events) {
    const { at, origin } = event;
    switch (event.type) {
      case "memory.added":
        added(at, origin, event.payload.entry);
        break;
      case "memory.consolidated":
        batch(at, origin, event.payload.entries, event.payload.confirmed);
        break;
      case "memory.activated": {
        const id = event.payload.entryId;
        const target = replaces.get(id);
        if (id === entryId)
          moves.push({ at, origin, kind: "activated", replaced: target === undefined ? [] : [target] });
        else if (target === entryId) moves.push({ at, origin, kind: "superseded", by: id });
        break;
      }
      case "memory.confirmed":
        if (event.payload.entryId === entryId) moves.push({ at, origin, kind: "confirmed" });
        break;
      case "memory.marked-stale":
        if (event.payload.entryId === entryId) moves.push({ at, origin, kind: "stale", reason: event.payload.reason });
        break;
      case "memory.superseded":
        if (event.payload.entryId === entryId) moves.push({ at, origin, kind: "superseded", by: event.payload.by });
        else if (event.payload.by === entryId)
          moves.push({ at, origin, kind: "replaced", replaced: [event.payload.entryId] });
        break;
      case "memory.level-moved": {
        const { from, to, reason } = event.payload;
        if (event.payload.entryId === entryId) moves.push({ at, origin, kind: "level", from, to, reason });
        break;
      }
      case "memory.held": {
        const { gate, failed, failure } = event.payload;
        if (event.payload.entryId === entryId)
          moves.push({ at, origin, kind: "held", gate, failed, ...(failure === undefined ? {} : { failure }) });
        break;
      }
      /* A purge empties only what is about a forgotten note, but that note may have replaced this
         one, and a purged consolidation still confirms and proposes the others. */
      case "memory.redacted":
        if (event.payload.was === "memory.added") added(at, origin, event.payload.entry);
        else if (event.payload.was === "memory.consolidated")
          batch(at, origin, event.payload.entries, event.payload.confirmed);
        break;
      case "memory.forgotten":
        if (event.payload.entryId === entryId) return [];
        break;
    }
  }
  return moves;
}
