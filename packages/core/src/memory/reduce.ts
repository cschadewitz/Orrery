/**
 * Folding the memory journal into the current entries (ADR 0012).
 *
 * Pure and copy-on-write: `applyMemoryEvent` never changes the state it is given, so a reader
 * may keep a state, fold further events onto it later, and get exactly what a replay of the whole
 * journal gives. An event that does not apply to the state it follows throws `MEMORY_INVALID`;
 * the store checks an event this way before appending it, so a journal on disk replays cleanly.
 *
 * A purged journal (#1394) replays to the same state as before its purge. Between a forgotten
 * entry's redacted add and its forget, the entry is held as a placeholder: the content-free
 * shape the events about it are checked against. A placeholder is never one of the entries a
 * reader gets, and the forget removes it.
 */
import { OrcaError } from "../errors.js";
import { moreOrEquallyPrivate, type MemoryEntry, type MemoryLevel, type MemoryOrigin } from "../model/memory.js";
import type { MemoryEvent, RedactedMemoryEntry } from "../model/memory-events.js";

/** What remains of a forgotten entry: its id, when, and who. Never its text. */
export interface MemoryTombstone {
  readonly id: string;
  readonly at: string;
  readonly origin: MemoryOrigin;
}

/** A forgotten entry between its redacted add and its forget, while a purged journal replays. */
export type MemoryPlaceholder = RedactedMemoryEntry & Pick<MemoryEntry, "copies" | "supersededBy">;

export interface MemoryState {
  /** The `seq` the next event must carry. */
  readonly nextSeq: number;
  readonly entries: Readonly<Record<string, MemoryEntry>>;
  readonly forgotten: Readonly<Record<string, MemoryTombstone>>;
  /** Placeholders of purged entries not yet forgotten in the replay; empty once a journal is whole. */
  readonly placeholders: Readonly<Record<string, MemoryPlaceholder>>;
}

export const EMPTY_MEMORY_STATE: MemoryState = Object.freeze({
  nextSeq: 0,
  entries: Object.freeze({}),
  forgotten: Object.freeze({}),
  placeholders: Object.freeze({}),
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

/** What every event about an entry checks, which an entry and a placeholder both have. */
type Held = MemoryPlaceholder & Partial<MemoryEntry>;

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
  const placeholders: Record<string, MemoryPlaceholder> = { ...state.placeholders };
  let forgotten = state.forgotten;
  const at = event.at;
  const existing = (id: string): Held => {
    const entry = entries[id] ?? placeholders[id];
    if (!entry) return refuse(state.forgotten[id] ? `entry ${id} was forgotten` : `no entry ${id}`, id);
    return entry;
  };
  const live = (id: string): Held => {
    const entry = existing(id);
    if (entry.status === "superseded") refuse(`entry ${id} is superseded`, id);
    return entry;
  };
  const put = (entry: Held, changes: Partial<MemoryEntry>) => {
    const placeholder = placeholders[entry.id];
    if (placeholder) {
      const { status, level, supersededBy, supersedes, copies } = changes;
      placeholders[entry.id] = {
        ...placeholder,
        ...(status ? { status } : {}),
        ...(level ? { level } : {}),
        ...(supersededBy ? { supersededBy } : {}),
        ...(supersedes ? { supersedes } : {}),
        ...(copies ? { copies } : {}),
      };
    } else entries[entry.id] = { ...entries[entry.id]!, ...changes, updatedAt: at };
  };
  const checkPin = (level: MemoryLevel, id: string) => {
    if (level === "L3" && !mayPin(event.origin))
      refuse("only a person or a named policy may move an entry to L3 (the pinned core)", id);
  };
  /** An add, whole or redacted: every check that does not need the entry's content. */
  const add = (entry: RedactedMemoryEntry & Partial<MemoryEntry>, ownerApprovedBy: string | undefined) => {
    const id = entry.id;
    if (entries[id] || placeholders[id] || state.forgotten[id])
      refuse(`entry ${id} already exists or was forgotten`, id);
    if (entry.status !== "proposed" && entry.status !== "active") refuse("a new entry is proposed or active", id);
    if (entry.supersededBy !== undefined || (entry.copies?.length ?? 0) > 0)
      refuse("supersededBy and copies are kept by the journal, not written", id);
    checkPin(entry.level, id);
    if (new Set(entry.supersedes).size !== entry.supersedes.length) refuse("supersedes lists an entry twice", id);
    for (const target of entry.supersedes) {
      if (target === id) refuse("an entry cannot supersede itself", id);
      put(live(target), { status: "superseded", supersededBy: id });
    }
    if (entry.replaces !== undefined) {
      if (entry.status !== "proposed") refuse("only a proposal names an entry it would replace", id);
      if (entry.replaces === id) refuse("an entry cannot replace itself", id);
      live(entry.replaces);
    }
    if (entry.copyOf !== undefined) {
      const original = existing(entry.copyOf);
      if (!moreOrEquallyPrivate(entry.visibility, original.visibility))
        refuse(`a copy cannot be less private than its original ${original.id}`, id);
      if (original.owner.kind === "user") {
        const principal = original.owner.principal;
        if (entry.owner.kind === "user" && entry.owner.principal !== principal)
          refuse("a user's entry cannot be copied to another user", id);
        if (entry.owner.kind === "shared" && ownerApprovedBy !== principal)
          refuse(`making ${principal}'s entry shared needs ${principal}'s OK`, id);
      }
      put(original, { copies: [...original.copies, id] });
    }
  };
  const markStale = (entryId: string) => {
    const entry = existing(entryId);
    if (entry.status !== "active") refuse(`entry is ${entry.status}, not active`, entry.id);
    put(entry, { status: "stale" });
  };
  const moveLevel = (entryId: string, from: MemoryLevel, to: MemoryLevel) => {
    const entry = live(entryId);
    if (entry.level !== from) refuse(`entry is at ${entry.level}, not ${from}`, entryId);
    if (from === to) refuse("a level move changes the level", entryId);
    checkPin(to, entryId);
    put(entry, { level: to });
  };

  switch (event.type) {
    case "memory.added": {
      const entry = event.payload.entry;
      add(entry, event.payload.ownerApprovedBy);
      entries[entry.id] = entry;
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
    case "memory.marked-stale":
      markStale(event.payload.entryId);
      break;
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
      moveLevel(entryId, from, to);
      break;
    }
    case "memory.forgotten": {
      const entry = existing(event.payload.entryId);
      delete entries[entry.id];
      delete placeholders[entry.id];
      forgotten = { ...forgotten, [entry.id]: { id: entry.id, at, origin: event.origin } };
      break;
    }
    case "memory.redacted": {
      const payload = event.payload;
      switch (payload.was) {
        case "memory.added":
          add(payload.entry, payload.ownerApprovedBy);
          placeholders[payload.entry.id] = { ...payload.entry, copies: [] };
          break;
        case "memory.marked-stale":
          markStale(payload.entryId);
          break;
        case "memory.level-moved":
          moveLevel(payload.entryId, payload.from, payload.to);
          break;
      }
      break;
    }
  }
  return { nextSeq: state.nextSeq + 1, entries, forgotten, placeholders };
}

/**
 * The purged form of `event` for the forgotten entry `entryId` (#1394), or `undefined` when the
 * event says nothing of that entry's content: its add (text, why, topic, kind, place, sources)
 * and the reasons of its stale marks and level moves. Ids, times, levels and the actor stay, so
 * the purged journal replays to the same state. An event already redacted is left as it is.
 */
export function redactMemoryEvent(event: MemoryEvent, entryId: string, purgedAt: string): MemoryEvent | undefined {
  const { id, seq, at, origin } = event;
  const redacted = (payload: Extract<MemoryEvent, { type: "memory.redacted" }>["payload"]): MemoryEvent => ({
    id,
    seq,
    at,
    type: "memory.redacted",
    origin,
    payload,
  });
  switch (event.type) {
    case "memory.added": {
      const { entry, ownerApprovedBy } = event.payload;
      if (entry.id !== entryId) return undefined;
      const { owner, visibility, level, status, supersedes, copyOf, replaces } = entry;
      return redacted({
        was: "memory.added",
        entry: {
          id: entry.id,
          owner,
          visibility,
          level,
          status,
          supersedes,
          ...(copyOf ? { copyOf } : {}),
          ...(replaces ? { replaces } : {}),
        },
        ...(ownerApprovedBy ? { ownerApprovedBy } : {}),
        purgedAt,
      });
    }
    case "memory.marked-stale":
      return event.payload.entryId === entryId
        ? redacted({ was: "memory.marked-stale", entryId, purgedAt })
        : undefined;
    case "memory.level-moved": {
      const { from, to } = event.payload;
      return event.payload.entryId === entryId
        ? redacted({ was: "memory.level-moved", entryId, from, to, purgedAt })
        : undefined;
    }
    default:
      return undefined;
  }
}
