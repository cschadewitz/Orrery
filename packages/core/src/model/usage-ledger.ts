/**
 * The usage ledger's record (#345, incubating flag `usage-ledger`): what one agent turn used, where
 * each figure came from, and what is not known.
 *
 * - **One turn, one entry.** `id` is the run and the sequence number of the turn's
 *   `agent.turn.started`, so reading a log again, or an event delivered twice, names the same entry.
 * - **A correction replaces.** A later figure for a turn is the same entry with the next `revision`.
 *   The journal keeps every revision, so an adjustment can be traced, and a sum counts only the last.
 *   A record at the revision before it says only that the same figures were read further on.
 * - **Reported, estimated and unknown are different states**, never a number that has to be guessed at.
 *
 * An entry holds ids, names, times and numbers: no prompt, no agent output, no credential, and no
 * payload a provider sent.
 */
import { z } from "zod";

export const USAGE_LEDGER_FLAG = "usage-ledger";

const Count = z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER);
const Id = z.string().min(1).max(512);
const Costs = z
  .array(z.strictObject({ currency: z.string().min(1).max(16), amount: z.number().nonnegative().finite() }))
  .min(1);

/** Why a turn has no figure. */
export const UsageUnknownReasonSchema = z.enum([
  /** The agent reported nothing for it: it was interrupted, or this agent never reports. */
  "not-reported",
  /** The session is a fork, and how much of its first total its source had spent is not settled. */
  "fork-unsettled",
]);

const Unknown = z.strictObject({ state: z.literal("unknown"), reason: UsageUnknownReasonSchema });
/** Unreported when the turn ended, and in the figure of the session's next turn that reported. */
const Carried = z.strictObject({ state: z.literal("carried"), to: Id });

export const UsageTokensSchema = z.discriminatedUnion("state", [
  z.strictObject({
    state: z.literal("reported"),
    /** Cached input included. */
    input: Count,
    cachedInput: Count,
    cacheWrite: Count.optional(),
    output: Count,
    /** The agent did work these leave out: a lower bound. */
    partial: z.literal(true).optional(),
  }),
  Carried,
  Unknown,
]);
export type UsageTokens = z.infer<typeof UsageTokensSchema>;

export const UsageCostSchema = z.discriminatedUnion("state", [
  /** What the provider says it charged. */
  z.strictObject({ state: z.literal("actual"), costs: Costs }),
  z.strictObject({
    state: z.literal("estimated"),
    costs: Costs,
    /** Who worked it out: the agent, or Orrery from token counts and a price list. */
    method: z.enum(["agent", "price-list"]),
    /** The price list used. Always there for `price-list`; an agent does not name its own. */
    pricing: z.string().min(1).max(200).optional(),
  }),
  Carried,
  Unknown,
]);
export type UsageCost = z.infer<typeof UsageCostSchema>;

export const UsageEntrySchema = z
  .strictObject({
    id: Id,
    /** When the turn started: the time that decides an entry's window, and never changes. */
    at: z.iso.datetime(),
    /** When the figures were last reported; the turn's start when nothing was. */
    observedAt: z.iso.datetime(),
    /** The last event these figures account for. An older reading never replaces a newer. */
    throughSeq: Count,
    runId: Id,
    /** The operation: the workflow's step. */
    workflowId: Id,
    stepRunId: Id,
    nodeId: Id.optional(),
    sessionId: Id,
    agentId: Id,
    hostId: Id,
    /** The model the session opened on. Absent when the agent did not say, or it was switched since. */
    model: Id.optional(),
    /** The workspace's repository, or its directory when it names none. */
    project: z.string().min(1).max(4096),
    /** The provider account, when the agent's route says whose it is. None does yet. */
    account: Id.optional(),
    tokens: UsageTokensSchema,
    cost: UsageCostSchema,
  })
  .superRefine((e, ctx) => {
    if (e.cost.state === "estimated" && e.cost.method === "price-list" && e.cost.pricing === undefined)
      ctx.addIssue({
        code: "custom",
        path: ["cost", "pricing"],
        message: "a price-list estimate names its price list",
      });
  });
export type UsageEntry = z.infer<typeof UsageEntrySchema>;

/** One line of the ledger's journal. */
export const UsageRecordSchema = z.strictObject({
  v: z.literal(1),
  revision: z.number().int().positive(),
  recordedAt: z.iso.datetime(),
  entry: UsageEntrySchema,
});
export type UsageRecord = z.infer<typeof UsageRecordSchema>;

/**
 * That all a run had used up to an event of its log is in the ledger, written once it is. Without one the
 * entries of a run may be of a part of its log: recorded while it went on, or cut short by a crash.
 */
export const UsageReceiptSchema = z.strictObject({
  v: z.literal(1),
  runId: Id,
  /** The last event read of those that entries are made from. Its `id` tells this log from one that replaced it. */
  seq: Count,
  eventId: Id,
  /** SHA-256 of the lines of the run's records, in the order of the months: with any other lines it does not hold. */
  digest: z.string().regex(/^[0-9a-f]{64}$/),
  recordedAt: z.iso.datetime(),
});
export type UsageReceipt = z.infer<typeof UsageReceiptSchema>;
