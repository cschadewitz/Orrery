/**
 * The lifecycle bus (#1932, experimental flag `hooks`; docs/hooks.md): a memory journal record,
 * mapped to its `memory.changed` events.
 *
 * A fold, like a run's (`run-events.ts`): most records name an entry by id only, and the payload
 * carries the entry's owner and place kinds, which only the record that added the entry holds.
 * `MemoryLifecycleFold` keeps those two kinds per entry and nothing of what an entry says. Feed it
 * every record of one journal, in `seq` order, from 0.
 *
 * | Record | `change`, one event per entry it names |
 * | --- | --- |
 * | `memory.added` | `proposed` for a proposal, `added` for an entry added active |
 * | `memory.consolidated` | `proposed` per proposal, then `confirmed` per entry it confirmed |
 * | `memory.activated`, `memory.confirmed`, `memory.marked-stale`, `memory.superseded`, `memory.level-moved`, `memory.forgotten` | the type without its `memory.` prefix |
 * | `memory.held` | `held` (#1941: a `memory.admitting` gate held the proposal for a person) |
 * | `memory.redacted` | none: a purge rewrote an earlier record; it is no new change |
 *
 * A purge removes the place of a forgotten entry's add from the journal. Replaying a purged
 * journal therefore knows that entry's owner but not its place, and its records yield nothing:
 * the payload needs a place and none is invented. The live stream reported them before the purge.
 */
import type { HookPayload, LifecycleEvent, MemoryEntry, MemoryEvent } from "@orrery/core";
import { lifecycleEvent } from "./event.js";

type Scope = Pick<HookPayload<"memory.changed">, "owner" | "place">;

/** What a memory journal's earlier records tell its later ones. */
export class MemoryLifecycleFold {
  /** The `seq` of the last record folded; -1 before the first. */
  seq = -1;
  /** Each entry's owner and place kinds; absent for an entry whose place a purge removed. */
  readonly scopes = new Map<string, Scope | undefined>();

  constructor(readonly journalId: string) {}
}

/** The lifecycle events `event` yields, after folding it into `fold`. Throws out of sequence. */
export function mapMemoryEvent(fold: MemoryLifecycleFold, event: MemoryEvent): LifecycleEvent[] {
  if (event.seq !== fold.seq + 1)
    throw new Error(`memory journal ${fold.journalId}: record ${event.seq} folded after record ${fold.seq}`);
  fold.seq = event.seq;
  const changed = (entryId: string, change: string): LifecycleEvent[] => {
    const scope = fold.scopes.get(entryId);
    return scope ? [lifecycleEvent("memory.changed", event.at, {}, { noteId: entryId, change, ...scope })] : [];
  };
  const added = (entry: MemoryEntry): LifecycleEvent[] => {
    fold.scopes.set(entry.id, { owner: entry.owner.kind, place: entry.place.kind });
    return changed(entry.id, entry.status === "proposed" ? "proposed" : "added");
  };
  switch (event.type) {
    case "memory.added":
      return added(event.payload.entry);
    case "memory.consolidated":
      return [
        ...event.payload.entries.flatMap(added),
        ...event.payload.confirmed.flatMap((entryId) => changed(entryId, "confirmed")),
      ];
    case "memory.activated":
    case "memory.confirmed":
    case "memory.marked-stale":
    case "memory.superseded":
    case "memory.level-moved":
    case "memory.forgotten":
    case "memory.held":
      return changed(event.payload.entryId, event.type.slice("memory.".length));
    case "memory.redacted": {
      const payload = event.payload;
      if (payload.was === "memory.added") fold.scopes.set(payload.entry.id, undefined);
      if (payload.was === "memory.consolidated")
        for (const entry of payload.entries)
          fold.scopes.set(
            entry.id,
            "place" in entry ? { owner: entry.owner.kind, place: entry.place.kind } : undefined,
          );
      return [];
    }
  }
}
