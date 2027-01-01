/**
 * Project memory over the daemon (#1397, protocol 2.15; experimental flag `project-memory`, ADR 0012).
 *
 * A person tells Orrery to remember something, sees what it holds and removes it. Every method is
 * answered by the daemon's one memory writer (the engine's `MemoryService`), which decides who
 * the caller is from the exact credential that authenticated the call, never from the params:
 *
 * - `memory.list`, `memory.get` (`memory.read`): the entries the caller may see. Shared entries,
 *   and the caller's person's own; another person's entry is not found. A caller that is nobody
 *   (a bounded client, an operator) sees shared entries only.
 * - `memory.add`, `memory.supersede`, `memory.pin`, `memory.unpin`, `memory.forget`
 *   (`memory.write`): a person's entries are active at once with trust `stated`; anyone else may
 *   only propose a shared entry, and may not change one.
 * - 2.17 (#1403): `memory.digest` (`memory.read`): what the admission policy made active in a
 *   period, with whether each can still be undone, and the proposals waiting for a person.
 *   `memory.accept`, `memory.reject`, `memory.undo` (`memory.write`, a person only): accept a
 *   proposal (active, trust `confirmed`, the person recorded; optionally in their own words),
 *   reject one (forgotten), or undo an admission the policy made (forgotten).
 * - 2.20 (#1404 part 2): `memory.digest` also lists the notes the promotion policy suggests a
 *   person pin (`suggestions`, with why and the counts), or why it cannot say
 *   (`suggestionsUnknown`); a person pins one with `memory.pin`. `memory.declinePin`
 *   (`memory.write`, a person only) says no: the note is not suggested, or pinned by the policy,
 *   again until later work confirms it once more.
 * - 2.190 (#1407): `memory.history` (`memory.read`): the moves one entry has made, oldest first,
 *   from the journal. Answered for exactly the entries `memory.get` answers for.
 *
 * A place is named by kind only: the daemon fills in its workspace identity, and the repository
 * only as the workspace's configuration names it (`memory.repo`), never a string a caller sends.
 *
 * The methods are in `hello.methods` only while the flag is on: with it off they answer as an
 * unknown method does, so a 2.14 client and a newer daemon with the flag off see nothing new, and
 * a 2.15 client offers memory only to a daemon that lists the methods. A `--read-only` daemon
 * lists the reads only. `memory.changed` (subscriptions.ts) tells a store-wide subscriber
 * holding `memory.read` to re-read, and only of a change that can alter what they see; it names
 * no entry.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import {
  MemoryEntrySchema,
  MemoryKindSchema,
  MemoryLevelSchema,
  MemoryOriginSchema,
  MemoryStatusSchema,
  MemoryTopicSchema,
  MemoryVisibilitySchema,
} from "@orrery/core/schemas";

export const MEMORY_LIST_METHOD = "memory.list";
export const MEMORY_GET_METHOD = "memory.get";
export const MEMORY_ADD_METHOD = "memory.add";
export const MEMORY_SUPERSEDE_METHOD = "memory.supersede";
export const MEMORY_PIN_METHOD = "memory.pin";
export const MEMORY_UNPIN_METHOD = "memory.unpin";
export const MEMORY_FORGET_METHOD = "memory.forget";
export const MEMORY_DIGEST_METHOD = "memory.digest";
export const MEMORY_ACCEPT_METHOD = "memory.accept";
export const MEMORY_REJECT_METHOD = "memory.reject";
export const MEMORY_UNDO_METHOD = "memory.undo";
export const MEMORY_DECLINE_PIN_METHOD = "memory.declinePin";
export const MEMORY_HISTORY_METHOD = "memory.history";

export const MEMORY_READ_METHODS = [
  MEMORY_LIST_METHOD,
  MEMORY_GET_METHOD,
  MEMORY_DIGEST_METHOD,
  MEMORY_HISTORY_METHOD,
] as const;
export const MEMORY_WRITE_METHODS = [
  MEMORY_ADD_METHOD,
  MEMORY_SUPERSEDE_METHOD,
  MEMORY_PIN_METHOD,
  MEMORY_UNPIN_METHOD,
  MEMORY_FORGET_METHOD,
  MEMORY_ACCEPT_METHOD,
  MEMORY_REJECT_METHOD,
  MEMORY_UNDO_METHOD,
  MEMORY_DECLINE_PIN_METHOD,
] as const;
export const MEMORY_METHODS = [...MEMORY_READ_METHODS, ...MEMORY_WRITE_METHODS] as const;

/** An entry as the daemon holds it: sources, scope (owner and place), trust, level and status. */
export const MemoryEntryViewSchema = MemoryEntrySchema;
export type MemoryEntryView = z.infer<typeof MemoryEntryViewSchema>;

const EntryId = z.string().trim().min(1).max(200);

export const MemoryListParamsSchema = z
  .object({
    /** Only entries with one of these statuses. Absent: every status. */
    status: z.array(MemoryStatusSchema).min(1).optional(),
  })
  .strict();
export type MemoryListParams = z.infer<typeof MemoryListParamsSchema>;

export const MemoryListResultSchema = z.object({
  entries: z.array(MemoryEntryViewSchema),
  asOf: z.string(),
});
export type MemoryListResult = z.infer<typeof MemoryListResultSchema>;

export const MemoryGetParamsSchema = z.object({ id: EntryId }).strict();
export type MemoryGetParams = z.infer<typeof MemoryGetParamsSchema>;

export const MemoryEntryResultSchema = z.object({ entry: MemoryEntryViewSchema, asOf: z.string() });
export type MemoryEntryResult = z.infer<typeof MemoryEntryResultSchema>;
export type MemoryGetResult = MemoryEntryResult;

export const MemoryHistoryParamsSchema = z.object({ id: EntryId }).strict();
export type MemoryHistoryParams = z.infer<typeof MemoryHistoryParamsSchema>;

/** The most moves one answer carries: the newest are kept, and `earlier` counts the rest. */
export const MEMORY_HISTORY_MAX = 200;

/**
 * One move of an entry (2.190, #1407). `kind` is what happened: `written` (with the `status` and
 * `level` it began at), `held`, `activated`, `confirmed`, `stale`, `level`, `superseded` or
 * `replaced`. It is open, so a client shows a kind it does not know by name rather than refuse the
 * history. The fields after it are present only for the kinds that have them.
 */
export const MemoryMoveViewSchema = z.object({
  at: z.string(),
  origin: MemoryOriginSchema,
  kind: z.string(),
  status: MemoryStatusSchema.optional(),
  level: MemoryLevelSchema.optional(),
  /** The entries it took the place of in this move. */
  replaced: z.array(z.string()).optional(),
  from: MemoryLevelSchema.optional(),
  to: MemoryLevelSchema.optional(),
  /** Why, for `stale` and `level`, as the journal holds it (redacted when it was written). */
  reason: z.string().optional(),
  /** The entry that took its place, for `superseded`. */
  by: z.string().optional(),
  /** The gate that held it, for `held`: its id, whether it failed, and its fixed code. Never its words. */
  gate: z.string().optional(),
  failed: z.boolean().optional(),
  failure: z.string().optional(),
});
export type MemoryMoveView = z.infer<typeof MemoryMoveViewSchema>;

export const MemoryHistoryResultSchema = z.object({
  id: z.string(),
  /** Oldest first; the newest `MEMORY_HISTORY_MAX`. */
  moves: z.array(MemoryMoveViewSchema).max(MEMORY_HISTORY_MAX),
  /** How many older moves were left out. */
  earlier: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type MemoryHistoryResult = z.infer<typeof MemoryHistoryResultSchema>;

/** Where a new entry applies, by kind: the daemon fills in the workspace and the configured repository. */
export const MemoryPlaceKindParamSchema = z.enum(["everywhere", "project", "repo"]);
export type MemoryPlaceKindParam = z.infer<typeof MemoryPlaceKindParamSchema>;

const WriteShape = {
  kind: MemoryKindSchema,
  text: z.string().trim().min(1).max(4000),
  why: z.string().trim().min(1).max(2000).optional(),
  topic: MemoryTopicSchema.optional(),
  /** `user`: the caller's own entry, which needs the caller to be a person. Default `shared`. */
  owner: z.enum(["shared", "user"]).optional(),
  /** Default `project`. */
  place: MemoryPlaceKindParamSchema.optional(),
  /** Default `private`: never written outside Orrery. */
  visibility: MemoryVisibilitySchema.optional(),
};

export const MemoryAddParamsSchema = z.object(WriteShape).strict();
export type MemoryAddParams = z.infer<typeof MemoryAddParamsSchema>;
export type MemoryAddResult = MemoryEntryResult;

export const MemorySupersedeParamsSchema = z
  .object({
    /** The entry the new one replaces; it keeps its owner and place kind. */
    id: EntryId,
    ...WriteShape,
  })
  .strict();
export type MemorySupersedeParams = z.infer<typeof MemorySupersedeParamsSchema>;
export type MemorySupersedeResult = MemoryEntryResult;

export const MemoryLevelParamsSchema = z
  .object({
    id: EntryId,
    /** Why, for the journal. Redacted like an entry's text. */
    reason: z.string().trim().min(1).max(500).optional(),
  })
  .strict();
export type MemoryLevelParams = z.infer<typeof MemoryLevelParamsSchema>;
export type MemoryPinParams = MemoryLevelParams;
export type MemoryUnpinParams = MemoryLevelParams;
export type MemoryPinResult = MemoryEntryResult;
export type MemoryUnpinResult = MemoryEntryResult;

export const MemoryForgetParamsSchema = z.object({ id: EntryId }).strict();
export type MemoryForgetParams = z.infer<typeof MemoryForgetParamsSchema>;

export const MemoryForgetResultSchema = z.object({
  /** Whether this call forgot the entry; `false` when it was already forgotten. */
  forgotten: z.boolean(),
  /** Journal events whose copy of the entry's content was purged by this call. */
  purged: z.number().int().nonnegative(),
  /** Where copies of the entry may remain, which Orrery cannot purge: plain sentences. */
  remains: z.array(z.string()),
  asOf: z.string(),
});
export type MemoryForgetResult = z.infer<typeof MemoryForgetResultSchema>;

const IsoTime = z.string().datetime({ offset: true });

export const MemoryDigestParamsSchema = z
  .object({
    /** The period's start; default a week before `until`. */
    since: IsoTime.optional(),
    /** The period's end; default now. */
    until: IsoTime.optional(),
  })
  .strict();
export type MemoryDigestParams = z.infer<typeof MemoryDigestParamsSchema>;

export const MemoryDigestResultSchema = z.object({
  since: z.string(),
  until: z.string(),
  /** Notes the admission policy made active in the period; `entry` is absent once forgotten. */
  admitted: z.array(
    z.object({ entryId: z.string(), at: z.string(), entry: MemoryEntryViewSchema.optional(), undoable: z.boolean() }),
  ),
  /** Proposals waiting for a person. */
  waiting: z.array(MemoryEntryViewSchema),
  /**
   * 2.20 (#1404 part 2): notes that qualify for the pinned core but are a person's to pin, with
   * why and the counts behind it. Only for a person; absent from an older daemon.
   */
  suggestions: z
    .array(
      z.object({
        entry: MemoryEntryViewSchema,
        reason: z.string(),
        reads: z.number().int().nonnegative(),
        confirmations: z.number().int().nonnegative(),
      }),
    )
    .optional(),
  /** 2.20: why there are no suggestions to show when the counters could not be read. */
  suggestionsUnknown: z.string().optional(),
  /**
   * Hooks (#1941, the hooks branch's block, carried with 2.134; experimental flag `hooks`): which of
   * `waiting` a `memory.admitting` gate held for a person, by the gate's id (a hook's or a plugin
   * gate's, or `hooks` when they could not be asked), whether it failed and its fixed failure code.
   * Never a reason or anything a gate wrote. Absent when none was; an older client strips it.
   */
  held: z
    .array(
      z.object({
        entryId: z.string(),
        at: z.string(),
        gate: z.string().max(64),
        failed: z.boolean(),
        failure: z.string().max(64).optional(),
      }),
    )
    .optional(),
  asOf: z.string(),
});
export type MemoryDigestResult = z.infer<typeof MemoryDigestResultSchema>;

export const MemoryAcceptParamsSchema = z
  .object({
    id: EntryId,
    /** The person's own wording: the accepted note is then replaced by it (trust `stated`). */
    text: z.string().trim().min(1).max(4000).optional(),
  })
  .strict();
export type MemoryAcceptParams = z.infer<typeof MemoryAcceptParamsSchema>;
export type MemoryAcceptResult = MemoryEntryResult;

export const MemoryRejectParamsSchema = z.object({ id: EntryId }).strict();
export type MemoryRejectParams = z.infer<typeof MemoryRejectParamsSchema>;
export type MemoryRejectResult = MemoryForgetResult;

export const MemoryUndoParamsSchema = z.object({ id: EntryId }).strict();
export type MemoryUndoParams = z.infer<typeof MemoryUndoParamsSchema>;
export type MemoryUndoResult = MemoryForgetResult;

export const MemoryDeclinePinParamsSchema = z.object({ id: EntryId }).strict();
export type MemoryDeclinePinParams = z.infer<typeof MemoryDeclinePinParamsSchema>;
export const MemoryDeclinePinResultSchema = z.object({ declined: z.literal(true), asOf: z.string() });
export type MemoryDeclinePinResult = z.infer<typeof MemoryDeclinePinResultSchema>;
