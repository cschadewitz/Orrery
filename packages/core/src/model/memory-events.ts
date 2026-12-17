/**
 * The memory journal: an append-only log of every change to project memory (ADR 0012).
 *
 * Like the plan journal (plan-events.ts) it is the audit trail, and unlike the plan it is also
 * the source of truth: `reduceMemory` (memory/reduce.ts) folds it into the current entries, and
 * replaying any valid journal gives the same entries however it is batched. An entry's text never
 * changes; a correction is a new entry that supersedes the old one.
 */
import { z } from "zod";
import { MemoryEntrySchema, MemoryLevelSchema, MemoryOriginSchema } from "./memory.js";

/**
 * What a purge keeps of a forgotten entry's add: the fields replaying the journal checks the
 * events after it against (who owns it, how private it is, its level and status, what it
 * replaced and what it copies). Never what it said: no text, why, topic, kind, place or sources.
 */
export const RedactedMemoryEntrySchema = MemoryEntrySchema.pick({
  id: true,
  owner: true,
  visibility: true,
  level: true,
  status: true,
  supersedes: true,
  copyOf: true,
  replaces: true,
});
export type RedactedMemoryEntry = z.infer<typeof RedactedMemoryEntrySchema>;

/** The most proposals, and the most confirmations, one consolidation writes. */
export const MEMORY_CONSOLIDATED_MAX = 50;

const base = <T extends string, P extends z.ZodTypeAny>(type: T, payload: P) =>
  z.object({
    /** `mev_…`. */
    id: z.string(),
    /** Per-journal sequence number, gap-free from 0, assigned by the journal. */
    seq: z.number().int().nonnegative(),
    at: z.string(),
    type: z.literal(type),
    origin: MemoryOriginSchema,
    payload,
  });

export const MemoryEventSchema = z.discriminatedUnion("type", [
  /**
   * A new entry, `proposed` or `active`. With `entry.supersedes` it replaces those entries in the
   * same step; with `entry.copyOf` it is a linked copy (a scope change). A copy of a user's entry
   * made shared carries that user's OK in `ownerApprovedBy`.
   */
  base("memory.added", z.object({ entry: MemoryEntrySchema, ownerApprovedBy: z.string().optional() })),
  /** A proposed entry was admitted. */
  base("memory.activated", z.object({ entryId: z.string() })),
  /** A person or a check confirmed an active or stale entry still holds. */
  base("memory.confirmed", z.object({ entryId: z.string() })),
  /** An active entry may no longer hold (its sources changed, it was contradicted). */
  base("memory.marked-stale", z.object({ entryId: z.string(), reason: z.string().min(1) })),
  /** An existing entry replaced another existing one. */
  base("memory.superseded", z.object({ entryId: z.string(), by: z.string() })),
  /**
   * A move on the promotion ladder, with the reason. A pin is a move to L3, which only a person
   * or a named policy may make.
   */
  base(
    "memory.level-moved",
    z.object({ entryId: z.string(), from: MemoryLevelSchema, to: MemoryLevelSchema, reason: z.string().min(1) }),
  ),
  /**
   * One consolidation's whole write (#1402), as one event so it lands entirely or not at all:
   * its proposals (each `proposed`) and the active entries it confirmed. `key` names the request
   * and the evidence it was made from; a journal takes each key once, so a consolidation replayed
   * after a crash or a retry changes nothing.
   */
  base(
    "memory.consolidated",
    z.object({
      key: z.string().min(1).max(256),
      entries: z.array(MemoryEntrySchema).max(MEMORY_CONSOLIDATED_MAX),
      confirmed: z.array(z.string().min(1)).max(MEMORY_CONSOLIDATED_MAX),
    }),
  ),
  /**
   * A `memory.admitting` gate held a proposal for a person (#1941, experimental flag `hooks`): from
   * this record on only a person admits it (`memory.activated` with `origin.kind: person`), whatever
   * an admission method says and whether or not a gate is wired. The gate's id (a hook's, a plugin
   * gate's, or `hooks` when they could not be asked), whether it failed and its fixed failure code:
   * never a reason or anything a gate wrote. Only a proposal is held, and once.
   *
   * A reader from before this record (a daemon before #1941) does not know it and refuses the
   * whole journal rather than skip it, so it can never admit a held note (the fence; see
   * docs/contracts/store-contracts-v1.md, the memory journal).
   */
  base(
    "memory.held",
    z.object({
      entryId: z.string(),
      gate: z.string().min(1).max(64),
      failed: z.boolean(),
      failure: z.string().min(1).max(64).optional(),
    }),
  ),
  /**
   * Forget: the entry is gone from the read model. The event is a tombstone that holds the id
   * only; the time and actor are the event's own. (Removing the text from the stored log is
   * the purge below.)
   */
  base("memory.forgotten", z.object({ entryId: z.string() })),
  /**
   * An event a purge emptied (#1394), in the place of the event it was: same `id`, `seq`, `at`
   * and `origin`, so the journal stays gap-free and every other entry replays as before. `was`
   * names the event, and what is left is what replaying it needs: the content-free shape of a
   * forgotten entry's add, or the id and levels of its stale mark or level move, without the
   * reason. Only a purge writes one, and only for an entry the journal has forgotten; an append
   * never does.
   */
  base(
    "memory.redacted",
    z.discriminatedUnion("was", [
      z.object({
        was: z.literal("memory.added"),
        entry: RedactedMemoryEntrySchema,
        ownerApprovedBy: z.string().optional(),
        purgedAt: z.string(),
      }),
      z.object({
        was: z.literal("memory.consolidated"),
        key: z.string().min(1).max(256),
        /** Each forgotten entry content-free, the others whole. */
        entries: z.array(z.union([MemoryEntrySchema, RedactedMemoryEntrySchema])).max(MEMORY_CONSOLIDATED_MAX),
        confirmed: z.array(z.string().min(1)).max(MEMORY_CONSOLIDATED_MAX),
        purgedAt: z.string(),
      }),
      z.object({ was: z.literal("memory.marked-stale"), entryId: z.string(), purgedAt: z.string() }),
      z.object({
        was: z.literal("memory.level-moved"),
        entryId: z.string(),
        from: MemoryLevelSchema,
        to: MemoryLevelSchema,
        purgedAt: z.string(),
      }),
    ]),
  ),
]);

export type MemoryEvent = z.infer<typeof MemoryEventSchema>;
export type MemoryEventType = MemoryEvent["type"];
export type MemoryEventOf<T extends MemoryEventType> = Extract<MemoryEvent, { type: T }>;

/** The events a purge writes and an append never does. */
export type MemoryPurgeEventType = "memory.redacted";

/** A journal entry before the store assigns id/seq/at. A purge's redacted event is not one. */
export type MemoryEventInput = {
  [T in Exclude<MemoryEventType, MemoryPurgeEventType>]: {
    type: T;
    origin: MemoryEventOf<T>["origin"];
    payload: MemoryEventOf<T>["payload"];
  };
}[Exclude<MemoryEventType, MemoryPurgeEventType>];
