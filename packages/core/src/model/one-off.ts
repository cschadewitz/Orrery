/**
 * One-off workflows (#2440, incubating flag `one-off-workflows`, which also needs `coordinator`):
 * the coordinator writes a graph for one task, a person approves it once, and it runs without being
 * saved as a workflow.
 *
 * This file is the contract the parts share: what the two coordinator tools take, and what a run
 * records. Everything in it is data (zod schemas) and node-free, so `@orrery/core/schemas`
 * re-exports it. What a graph may hold is decided by `workflow/one-off.ts`.
 */
import { z } from "zod";
import { featureEnabled, type FeatureContext } from "../features.js";

export const ONE_OFF_WORKFLOWS_FLAG = "one-off-workflows";

/** Whether one-off workflows are on: the flag, and the coordinator it needs. */
export const oneOffWorkflowsEnabled = (context: FeatureContext = {}): boolean =>
  featureEnabled(ONE_OFF_WORKFLOWS_FLAG, context) && featureEnabled("coordinator", context);

/** The coordinator-only read that says what is wrong with a graph (#2442). Stores nothing. */
export const CHECK_ONE_OFF_WORKFLOW_TOOL = "check_one_off_workflow";
/** The coordinator-only action that proposes a graph and its start (#2445). Always a card. */
export const RUN_ONE_OFF_WORKFLOW_TOOL = "run_one_off_workflow";

/** The turn limit when nothing names one: a starting guess, to adjust after real runs. */
export const ONE_OFF_DEFAULT_MAX_TURNS = 30;
/** The most agent turns any run's limit may allow. */
export const RUN_TURN_LIMIT_MAX = 1000;
/** The most issues one check lists. */
export const ONE_OFF_MAX_ISSUES = 50;

/**
 * What a one-off graph is for, in one line: the card's heading, the definition's name and the run's
 * name. The agent's words, shown inert.
 */
export const OneOffTaskSchema = z
  .string()
  .trim()
  .min(1)
  .max(200)
  .regex(/^[^\p{Cc}\p{Cf}\p{Zl}\p{Zp}]+$/u, "one line, no control or invisible formatting characters");

/**
 * The two fields that say what would run. `graph` is only an object here, so that a mistake inside
 * it is answered by `checkOneOffWorkflow` with its place in the graph, never as a refused call.
 */
const GRAPH_FIELDS = {
  /** `{ start, nodes, edges, vars?, inputSchema? }`: a workflow without the fields Orrery sets. */
  graph: z.record(z.string(), z.unknown()),
  /** The launch inputs, by name. */
  inputs: z.record(z.string(), z.unknown()).default({}),
};

export const CheckOneOffWorkflowArgsSchema = z.strictObject(GRAPH_FIELDS);
export type CheckOneOffWorkflowArgs = z.infer<typeof CheckOneOffWorkflowArgsSchema>;

export const RunOneOffWorkflowArgsSchema = z.strictObject({
  task: OneOffTaskSchema,
  ...GRAPH_FIELDS,
  /** The turn limit to propose. Absent: the configured one, else `ONE_OFF_DEFAULT_MAX_TURNS`. */
  maxTurns: z.number().int().min(1).max(RUN_TURN_LIMIT_MAX).optional(),
});
export type RunOneOffWorkflowArgs = z.infer<typeof RunOneOffWorkflowArgsSchema>;

/** `oneOffRevision` of a graph: the digest of the graph as Orrery reads it. */
export const OneOffRevisionSchema = z.string().regex(/^sha256:[0-9a-f]{64}$/, "not a sha256 digest");

/**
 * What marks a run as one-off (#2444), on the root run's `run.created` only. Set by the daemon's own
 * start path for an approved action, never taken from a caller. Which thread and action it was is
 * the run's `coordinator` record.
 */
export const RunOneOffSchema = z.object({ task: OneOffTaskSchema, graphRevision: OneOffRevisionSchema });
export type RunOneOff = z.infer<typeof RunOneOffSchema>;

/**
 * The most agent turns a run may take, counted over it and every run below it (#2443). Recorded on
 * the root run's `run.created` only; absent means no limit. Every prompt sent to an agent is a turn.
 */
export const RunTurnLimitSchema = z.object({ max: z.number().int().min(1).max(RUN_TURN_LIMIT_MAX) });
export type RunTurnLimit = z.infer<typeof RunTurnLimitSchema>;
