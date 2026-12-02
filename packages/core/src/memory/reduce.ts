/**
 * Folding the memory journal into the current entries (ADR 0012).
 *
 * Pure and copy-on-write: `applyMemoryEvent` never changes the state it is given, so a reader
 * may keep a state, fold further events onto it later, and get exactly what a replay of the whole
 * journal gives. An event that does not apply to the state it follows throws `MEMORY_INVALID`;
 * the store checks an event this way before appending it, so a journal on disk replays cleanly.
 */
import { OrcaError } from "../errors.js";
import { moreOrEquallyPrivate, type MemoryEntry, type MemoryLevel, type MemoryOrigin } from "../model/memory.js";
import type { MemoryEvent } from "../model/memory-events.js";

/** What remains of a forgotten entry: its id, when, and who. Never its text. */
export interface MemoryTombstone {
  readonly id: string;
  readonly at: string;
  readonly origin: MemoryOrigin;
}

export interface MemoryState {
  /** The `seq` the next event must carry. */
  readonly nextSeq: number;
  readonly entries: Readonly<Record<string, MemoryEntry>>;
  readonly forgotten: Readonly<Record<string, MemoryTombstone>>;
}

export const EMPTY_MEMORY_STATE: MemoryState = Object.freeze({
  nextSeq: 0,
  entries: Object.freeze({}),
  forgotten: Object.freeze({}),
});

/** Only a person or a policy that names itself may put an entry in the pinned core. */
const mayPin = (origin: MemoryOrigin): boolean =>
  origin.kind === "person" || (origin.kind === "policy" && !!origin.policy);

/** Fold `events` onto `state` (the empty state by default). */
export function reduceMemory(events: Iterable<MemoryEvent>, state: MemoryState = EMPTY_MEMORY_STATE): MemoryState {
  let next = state;
  for (const event of events) next = applyMemoryEvent(next, event);
  return next;
}

/** The current entries, oldest first (by `createdAt`, then id). */
export function memoryEntries(state: MemoryState): MemoryEntry[] {
  return Object.values(state.entries).sort((a, b) =>
    a.createdAt === b.createdAt ? (a.id < b.id ? -1 : a.id > b.id ? 1 : 0) : a.createdAt < b.createdAt ? -1 : 1,
  );
}

export function applyMemoryEvent(state: MemoryState, event: MemoryEvent): MemoryState {
  const refuse = (message: string, entryId?: string): never => {
    throw new OrcaError("MEMORY_INVALID", `memory journal #${event.seq} (${event.type}): ${message}`, {
      seq: event.seq,
      type: event.type,
      ...(entryId ? { entryId } : {}),
    });
  };
  if (event.seq !== state.nextSeq) refuse(`expected sequence number ${state.nextSeq}`);

  const entries: Record<string, MemoryEntry> = { ...state.entries };
  let forgotten = state.forgotten;
  const at = event.at;
  const existing = (id: string): MemoryEntry => {
    const entry = entries[id];
    if (!entry) return refuse(state.forgotten[id] ? `entry ${id} was forgotten` : `no entry ${id}`, id);
    return entry;
  };
  const live = (id: string): MemoryEntry => {
    const entry = existing(id);
    if (entry.status === "superseded") refuse(`entry ${id} is superseded`, id);
    return entry;
  };
  const put = (entry: MemoryEntry, changes: Partial<MemoryEntry>) => {
    entries[entry.id] = { ...entry, ...changes, updatedAt: at };
  };
  const checkPin = (level: MemoryLevel, id: string) => {
    if (level === "L3" && !mayPin(event.origin))
      refuse("only a person or a named policy may move an entry to L3 (the pinned core)", id);
  };

  switch (event.type) {
    case "memory.added": {
      const entry = event.payload.entry;
      const id = entry.id;
      if (entries[id] || state.forgotten[id]) refuse(`entry ${id} already exists or was forgotten`, id);
      if (entry.status !== "proposed" && entry.status !== "active") refuse("a new entry is proposed or active", id);
      if (entry.supersededBy !== undefined || entry.copies.length > 0)
        refuse("supersededBy and copies are kept by the journal, not written", id);
      checkPin(entry.level, id);
      if (new Set(entry.supersedes).size !== entry.supersedes.length) refuse("supersedes lists an entry twice", id);
      for (const target of entry.supersedes) {
        if (target === id) refuse("an entry cannot supersede itself", id);
        put(live(target), { status: "superseded", supersededBy: id });
      }
      if (entry.copyOf !== undefined) {
        const original = existing(entry.copyOf);
        if (!moreOrEquallyPrivate(entry.visibility, original.visibility))
          refuse(`a copy cannot be less private than its original ${original.id}`, id);
        if (original.owner.kind === "user") {
          const principal = original.owner.principal;
          if (entry.owner.kind === "user" && entry.owner.principal !== principal)
            refuse("a user's entry cannot be copied to another user", id);
          if (entry.owner.kind === "shared" && event.payload.ownerApprovedBy !== principal)
            refuse(`making ${principal}'s entry shared needs ${principal}'s OK`, id);
        }
        put(original, { copies: [...original.copies, id] });
      }
      entries[id] = entry;
      break;
    }
    case "memory.activated": {
      const entry = existing(event.payload.entryId);
      if (entry.status !== "proposed") refuse(`entry is ${entry.status}, not proposed`, entry.id);
      put(entry, { status: "active" });
      break;
    }
    case "memory.confirmed": {
      const entry = existing(event.payload.entryId);
      if (entry.status !== "active" && entry.status !== "stale")
        refuse(`entry is ${entry.status}; only an active or stale entry is confirmed`, entry.id);
      put(entry, {
        status: "active",
        lastConfirmed: at,
        ...(event.origin.kind === "person" && entry.trust === "inferred" ? { trust: "confirmed" as const } : {}),
      });
      break;
    }
    case "memory.marked-stale": {
      const entry = existing(event.payload.entryId);
      if (entry.status !== "active") refuse(`entry is ${entry.status}, not active`, entry.id);
      put(entry, { status: "stale" });
      break;
    }
    case "memory.superseded": {
      const { entryId, by } = event.payload;
      if (entryId === by) refuse("an entry cannot supersede itself", entryId);
      const old = live(entryId);
      const replacement = live(by);
      put(old, { status: "superseded", supersededBy: by });
      put(replacement, { supersedes: [...replacement.supersedes, entryId] });
      break;
    }
    case "memory.level-moved": {
      const { entryId, from, to } = event.payload;
      const entry = live(entryId);
      if (entry.level !== from) refuse(`entry is at ${entry.level}, not ${from}`, entryId);
      if (from === to) refuse("a level move changes the level", entryId);
      checkPin(to, entryId);
      put(entry, { level: to });
      break;
    }
    case "memory.forgotten": {
      const entry = existing(event.payload.entryId);
      delete entries[entry.id];
      forgotten = { ...forgotten, [entry.id]: { id: entry.id, at, origin: event.origin } };
      break;
    }
  }
  return { nextSeq: state.nextSeq + 1, entries, forgotten };
}
