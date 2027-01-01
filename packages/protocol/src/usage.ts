/**
 * `usage.summary` (#345, protocol 2.186; incubating flag `usage-ledger`): what the agent turns that
 * started in a window used, from the usage ledger, in total and for each agent, model, project,
 * account, workflow or step.
 *
 * Needs `runs.read`, and a caller limited to some runs gets the sums of those runs alone. Reported,
 * estimated, charged and unknown figures are apart, as in the ledger: a client shows an unknown as
 * unknown, never as zero, and never adds two currencies. In `hello.methods` only while the flag is
 * on. A `--read-only` daemon answers from what is recorded and says how many runs are not.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import { USAGE_GROUPS, UsageSourceSchema } from "@orrery/core/schemas";

export const USAGE_SUMMARY_METHOD = "usage.summary";

export const UsageSummaryParamsSchema = z
  .strictObject({
    /** Turns that started at or after this time. */
    from: z.iso.datetime({ offset: true }).optional(),
    /** And before this one. */
    to: z.iso.datetime({ offset: true }).optional(),
    by: z.enum(USAGE_GROUPS).optional(),
  })
  .refine(({ from, to }) => from === undefined || to === undefined || Date.parse(from) < Date.parse(to), {
    path: ["to"],
    message: "the window ends before it starts",
  });
export type UsageSummaryParams = z.infer<typeof UsageSummaryParamsSchema>;

const Count = z.number().int().nonnegative();
const Costs = z.array(z.object({ currency: z.string(), amount: z.number().nonnegative() }));

export const UsageTotalsViewSchema = z.object({
  turns: Count,
  tokens: z.object({
    /** Cached input included. */
    input: Count,
    cachedInput: Count,
    /** Of the turns that said. Absent when none did. */
    cacheWrite: Count.optional(),
    output: Count,
    /** Turns whose tokens are in the sums, and those of them that are a lower bound. */
    reported: Count,
    partial: Count,
    /** Turns whose tokens are in a later turn's figure, which another window or group may hold. */
    carried: Count,
    unknown: Count,
  }),
  cost: z.object({
    /** What providers said they charged. */
    actual: Costs,
    /** What was only worked out from token counts and list prices. */
    estimated: Costs,
    actualTurns: Count,
    estimatedTurns: Count,
    /** As for tokens. */
    carried: Count,
    unknown: Count,
  }),
});
export type UsageTotalsView = z.infer<typeof UsageTotalsViewSchema>;

export const UsageSummaryResultSchema = z.object({
  asOf: z.string(),
  total: UsageTotalsViewSchema,
  /** With `by` only. A group without a `key` is of the turns that do not say. */
  groups: z.array(UsageTotalsViewSchema.extend({ key: z.string().optional() })),
  /** What each configured agent that has a turn here can say about its use. */
  sources: z.array(UsageSourceSchema.extend({ agentId: z.string() })),
  /**
   * Runs that may have used more than the sums say: not recorded yet, or their log cannot be read or is not
   * the one they were recorded from. A caller limited to some runs gets nothing of these in the sums.
   */
  missingRuns: Count,
});
export type UsageSummaryResult = z.infer<typeof UsageSummaryResultSchema>;
