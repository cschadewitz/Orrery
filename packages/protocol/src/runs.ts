/**
 * `runs.list`, `runs.get`, `runs.events` - the three methods the run list, the run tree and
 * the timeline read.
 *
 * The results are a read model for display, not `RunState` on the wire (ADR 0008): a run
 * carries the eight-value `DisplayStatus` rather than the engine's status plus outcome, a
 * name rather than the ids a name would have to be assembled from, and durations rather
 * than two timestamps a client would subtract. Everything a screen shows is a field here;
 * anything a screen only *might* show is a second call.
 */
import { RunProvenanceSchema } from "@orrery/core/schemas";

import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package, and the
// root would drag `node:crypto` and `node:fs` into that bundle. See packages/core/src/schemas.ts.
import {
  ActorViaSchema,
  EvalTrialSchema,
  RunOneOffSchema,
  RunOutcomeSchema,
  RunTurnLimitSchema,
  WorkspaceSchema,
  OrreryEventSchema,
} from "@orrery/core/schemas";
import { DisplayStatusSchema } from "./status.js";
import { ArtifactViewSchema, ViewErrorSchema, WorkItemViewSchema } from "./views.js";
import { ProtocolVersionSchema } from "./version.js";

export const RUNS_LIST_METHOD = "runs.list";
export const RUNS_GET_METHOD = "runs.get";
export const RUNS_EVENTS_METHOD = "runs.events";

/**
 * A facet the daemon can not answer for one run yet. It says so, with why, rather than
 * sending a zero a screen would draw as "idle" or "free" (#340).
 */
export const UnavailableFacetSchema = z.object({
  state: z.literal("unavailable"),
  /** `not-collected`: nothing in this daemon measures it per run today. */
  reason: z.enum(["not-collected"]),
});
export type UnavailableFacet = z.infer<typeof UnavailableFacetSchema>;

/**
 * Step attempts of one run by where they stand, counted from the log (#340). Honest counts,
 * never a percentage: a workflow can branch, loop and fan out, so how many steps are still to
 * come is not known until the run has taken them, and nothing here pretends otherwise.
 */
export const RunProgressViewSchema = z.object({
  /** Every step attempt the run has scheduled so far. */
  attempts: z.number().int().nonnegative(),
  completed: z.number().int().nonnegative(),
  /** Failed attempts, retried or not. */
  failed: z.number().int().nonnegative(),
  /** Scheduled or running. */
  active: z.number().int().nonnegative(),
  waiting: z.number().int().nonnegative(),
  /** Skipped or cancelled. */
  skipped: z.number().int().nonnegative(),
});
export type RunProgressView = z.infer<typeof RunProgressViewSchema>;

/**
 * The tokens a run's agents reported using (2.185, #345), summed over its own sessions. Models do not
 * count or price tokens alike, so a sum over different agents compares with nothing.
 */
export const RunTokensViewSchema = z.object({
  /** Every input token, cached ones included. */
  input: z.number().int().nonnegative(),
  /** The part of `input` read from a provider's cache. */
  cachedInput: z.number().int().nonnegative(),
  /** The part of `input` written to one, over the sessions whose agent says. Absent when none did. */
  cacheWrite: z.number().int().nonnegative().optional(),
  output: z.number().int().nonnegative(),
  /** How many of the run's `sessions` are in these sums, at least one. The rest did not report. */
  counted: z.number().int().positive(),
  /** How many of those said their own totals leave work out (a Codex session's subagents). */
  partial: z.number().int().nonnegative(),
});
export type RunTokensView = z.infer<typeof RunTokensViewSchema>;

/**
 * What a run's agents reported spending (2.165, #1820). Every figure is an agent's own estimate
 * for its session, never a bill, and only the run's own sessions are in it.
 */
export const RunUsageViewSchema = z.object({
  /** The reported costs summed per currency. Empty: none is known, which is not zero. */
  costs: z.array(z.object({ currency: z.string(), amount: z.number().nonnegative() })),
  /** Agent sessions of this run that took a turn. */
  sessions: z.number().int().nonnegative(),
  /**
   * How many of them are in `costs`. Fewer than `sessions`: `costs` is not the whole spend. A
   * session is left out when it reported nothing, or when it is a fork and how much of its total
   * its source had already spent is not known.
   */
  counted: z.number().int().nonnegative(),
  /** Child runs this run started. Their sessions are in their own logs, not in `costs`. */
  childRuns: z.number().int().nonnegative(),
  /** Absent when no session's tokens are known, and from a daemon before 2.185: not zero. */
  tokens: RunTokensViewSchema.optional(),
});
export type RunUsageView = z.infer<typeof RunUsageViewSchema>;

/**
 * What an operations view needs on top of a row (protocol 2.3, #340). Sent only when the
 * caller asks with `operations: true`, so a plain list costs what it always has.
 */
export const RunOperationsViewSchema = z.object({
  /** The highest sequence number in the run's log: the cursor this row is current as of. */
  lastSeq: z.number().int().nonnegative(),
  /** The timestamp of that last event, agent output included. */
  lastActivityAt: z.string(),
  progress: RunProgressViewSchema,
  /** Who holds the run's lease, when anyone does. Absent: no process has claimed it. */
  owner: z
    .object({
      holder: z.string(),
      host: z.string(),
      since: z.string(),
      /** The holder stopped heartbeating; the run's status says `stale` when it matters. */
      lapsed: z.boolean(),
    })
    .optional(),
  /**
   * `runs.get` only: what the run's agents reported spending, current as of `lastSeq` (2.165,
   * #1820). A row of `runs.list` leaves it out, because it is read from the agent output a list
   * never reads. Absent from an older daemon, and for a run with more reports than the daemon
   * reads: never a partial figure.
   */
  usage: RunUsageViewSchema.optional(),
  /**
   * Per-run host load and usage the daemon measures itself: none, so never a zero. `usage` here
   * keeps its one 2.3 value, which an older client parses closed; what agents report is `usage` above.
   */
  facets: z.object({ host: UnavailableFacetSchema, usage: UnavailableFacetSchema }),
});
export type RunOperationsView = z.infer<typeof RunOperationsViewSchema>;

/** One run as a row: the run list, the child rows of a run tree, an attention card's origin. */
export const RunSummaryViewSchema = z.object({
  id: z.string(),
  /**
   * What to call this run in a list. The work item's title when it has one, else the
   * request's title, else the workflow id - never an id alone when something better exists,
   * and never invented.
   */
  name: z.string(),
  workflowId: z.string(),
  workflowVersion: z.string(),
  /**
   * `runs.get` only: a version of the run's workflow is on disk and it is not the recorded
   * `workflowVersion`, so the run runs (and resumes) on the stored definition it started with
   * (#179). False when the workflow is not registered at all. Absent on `runs.list`.
   */
  workflowPinned: z.boolean().optional(),
  status: DisplayStatusSchema,
  /** Present once the run has finished; `status` already accounts for it. */
  outcome: RunOutcomeSchema.optional(),
  /** `step.waiting.on` of the step the run is parked on (`human-input`, `dependencies`, ...). */
  waitingOn: z.string().optional(),
  /** Free-text detail of that wait, when the engine recorded one. */
  waitingDetail: z.string().optional(),
  /** When the run entered the wait it is in now. */
  waitingSince: z.string().optional(),
  createdAt: z.string(),
  startedAt: z.string().optional(),
  finishedAt: z.string().optional(),
  /** Finished runs: start to finish. Live runs: start to `asOf` of the result carrying this. */
  durationMs: z.number().int().nonnegative().optional(),
  parentRunId: z.string().optional(),
  parentStepRunId: z.string().optional(),
  requestId: z.string().optional(),
  workItem: WorkItemViewSchema.optional(),
  /** The agent of the most recently opened session in this run. */
  agentId: z.string().optional(),
  error: ViewErrorSchema.optional(),
  /** Protocol 2.3: present only when `runs.list` or `runs.get` was asked for `operations`. */
  operations: RunOperationsViewSchema.optional(),
  /** A checkpoint attempt (#357, protocol 2.5): the failed run and the completed step it started after. */
  checkpoint: z.object({ runId: z.string(), stepRunId: z.string() }).optional(),
  /** A delegated run (#883, protocol 2.6): the parent workspace, run and step it was started for. */
  origin: z.object({ workspaceId: z.string(), runId: z.string(), stepRunId: z.string().optional() }).optional(),
  /**
   * Protocol 2.87 (#1893, flag `coordinator`): the coordinator workspace, thread and action this run
   * was admitted through, from its `run.created`, with how this daemon knows it. `verified`: this
   * daemon's own coordinator made the call for an approved action. `caller-reported`: the admitting
   * caller (a linked daemon's coordinator) stated it and nothing has verified it; a client shows it
   * as that caller's report, never as a run started through the coordinator. Never authority.
   */
  coordinator: z
    .object({
      workspaceId: z.string(),
      threadId: z.string(),
      actionId: z.string(),
      attribution: z.enum(["verified", "caller-reported"]),
    })
    .optional(),
  /**
   * A dry run (#183, protocol 2.8): simulated with fixtures, never work. The exact definition
   * and draft revision it simulated, so a client can tell when later edits made it stale.
   */
  dryRun: z.object({ definitionRevision: z.string(), draftRevision: z.number().int().optional() }).optional(),
  /**
   * Protocol 2.173 (#2465, incubating flag `evals`): the eval trial this run is, or runs under. A
   * real run, listed only when asked for (`runs.list` `evalTrials`).
   */
  evalTrial: EvalTrialSchema.optional(),
  /**
   * Protocol 2.179 (#2440, incubating flag `one-off-workflows`): the root run of a one-off workflow,
   * with the task it was written for and its graph's digest. Its `workflowId` names no saved
   * workflow, and nothing but a new approval starts it again.
   */
  oneOff: RunOneOffSchema.optional(),
  /** Protocol 2.179 (#2443): the most agent turns this run and the runs below it may take. */
  turnLimit: RunTurnLimitSchema.optional(),
  /**
   * Protocol 2.14 (#365): the verified principal that started this run, from its
   * `run.created`. Absent when nobody authenticated started it (a run the CLI ran in process,
   * a child run, a log from before 2.14) - never a guess. A principal id, never a credential.
   * Protocol 2.85 (#1885): `via` names the coordinator thread and action when the daemon made the
   * call for an approved coordinator action; the principal is the person who approved it.
   * Protocol 2.135 (#1943, experimental flag `hooks`): or `{ hook, delivery }`, an `orrery` hook's
   * call; the principal is the one that trusted the hook. Sent only to a client at 2.135 or later
   * (`actorViaFor`).
   */
  startedBy: z.object({ principalId: z.string(), via: ActorViaSchema.optional() }).optional(),
  /** Protocol 2.14 (#365): the verified principal that cancelled this run, likewise. */
  cancelledBy: z.object({ principalId: z.string(), via: ActorViaSchema.optional() }).optional(),
  /**
   * Protocol 2.81 (#1852, flag `feedback-triggers`): the feedback batch this run was admitted
   * for, from the dispatch intent that recorded its run id. Never read from the run's own vars or
   * its principal's name, so a run that merely looks like one carries none. Ids only.
   */
  trigger: z
    .object({
      bindingId: z.string().min(1),
      repositoryId: z.number().int().positive(),
      prNumber: z.number().int().positive(),
      batchId: z.string().min(1),
    })
    .strict()
    .optional(),
});
export type RunSummaryView = z.infer<typeof RunSummaryViewSchema>;

/** Whether a list shows the runs of eval trials (protocol 2.173, #2465). `only` shows nothing else. */
export const EvalTrialsFilterSchema = z.enum(["exclude", "include", "only"]);
export type EvalTrialsFilter = z.infer<typeof EvalTrialsFilterSchema>;

export const RunsListParamsSchema = z.object({
  /** Keep only these display statuses. Empty or absent means all of them. */
  status: z.array(DisplayStatusSchema).optional(),
  requestId: z.string().optional(),
  workItemId: z.string().optional(),
  /** Only the children of this run. */
  parentRunId: z.string().optional(),
  /** Only runs with no parent - the top level of the run list. */
  roots: z.boolean().optional(),
  /** Protocol 2.3: keep only finished runs with one of these outcomes. */
  outcome: z.array(RunOutcomeSchema).optional(),
  /** Protocol 2.3: only runs of this workflow, and of this version of it when given. */
  workflowId: z.string().min(1).optional(),
  workflowVersion: z.string().min(1).optional(),
  /** Protocol 2.3: only runs created at or after this instant (ISO 8601). */
  createdFrom: z.iso.datetime({ offset: true }).optional(),
  /** Protocol 2.3: only runs created before this instant (ISO 8601). */
  createdTo: z.iso.datetime({ offset: true }).optional(),
  /** Protocol 2.3: add `operations` to every returned row (#340). */
  operations: z.boolean().optional(),
  /**
   * Protocol 2.3: only these runs. A page over a known set - the rows a client already decided
   * to show - rather than a search; ids that match nothing are simply absent.
   */
  runIds: z.array(z.string().min(1)).max(500).optional(),
  /**
   * Protocol 2.8: continue after this row (#340). The `nextCursor` of the page before, or
   * `runsListCursor(row)` of the last row a client holds. Unlike `offset` it names a place in
   * the order rather than a count, so runs created while a person pages back through history
   * do not shift the next page onto rows already shown. `offset` still applies after it.
   */
  cursor: z
    .string()
    .min(1)
    .max(400)
    .refine((c) => parseRunsListCursor(c) !== undefined, "not a runs.list cursor")
    .optional(),
  /**
   * Protocol 2.9 (#183): whether dry runs are listed. `exclude` unless the call names its runs
   * (`runIds`) or a parent (`parentRunId`), where it is `include`; `only` lists nothing else.
   */
  dryRuns: z.enum(["exclude", "include", "only"]).optional(),
  /**
   * Protocol 2.173 (#2465): whether the runs of eval trials are listed, with the same defaults as
   * `dryRuns`: `exclude`, or `include` when the call names its runs or a parent.
   */
  evalTrials: EvalTrialsFilterSchema.optional(),
  /** Newest first, from `offset`. */
  limit: z.number().int().positive().max(500).default(100),
  offset: z.number().int().nonnegative().default(0),
});
export type RunsListParams = z.infer<typeof RunsListParamsSchema>;

/**
 * Where a row sits in `runs.list`'s order: creation time, then id, both descending. The
 * cursor is that pair as text; a client treats it as opaque and only hands it back.
 */
export function runsListCursor(row: { createdAt: string; id: string }): string {
  return `${row.createdAt}|${row.id}`;
}

/** The pair a cursor names, or `undefined` for text no daemon handed out. */
export function parseRunsListCursor(cursor: string): { createdAt: string; id: string } | undefined {
  const bar = cursor.indexOf("|");
  if (bar <= 0 || bar === cursor.length - 1) return undefined;
  const createdAt = cursor.slice(0, bar);
  if (Number.isNaN(Date.parse(createdAt))) return undefined;
  return { createdAt, id: cursor.slice(bar + 1) };
}

/** `runs.list`'s order as a comparator: negative when `a` comes first (is newer). */
export function compareRunsListOrder(
  a: { createdAt: string; id: string },
  b: { createdAt: string; id: string },
): number {
  return b.createdAt.localeCompare(a.createdAt) || b.id.localeCompare(a.id);
}

/** Whether `row` comes strictly after the place `cursor` names, in `runs.list`'s order. */
export function isAfterRunsListCursor(row: { createdAt: string; id: string }, cursor: string): boolean {
  const at = parseRunsListCursor(cursor);
  return at !== undefined && compareRunsListOrder(at, row) < 0;
}

export const RunsListResultSchema = z.object({
  /** Newest first (by creation), the `limit` runs after `offset`. */
  runs: z.array(RunSummaryViewSchema),
  /** How many runs match the filter, so a client can page without asking again. */
  total: z.number().int().nonnegative(),
  /**
   * Protocol 2.8: the `cursor` for the next page, present when more rows follow this one. A
   * cursor counts nothing, so `total` stays the whole filter's count, before and after it.
   */
  nextCursor: z.string().optional(),
  /** The daemon's clock when it answered; the base for every elapsed time in the result. */
  asOf: z.string(),
});
export type RunsListResult = z.infer<typeof RunsListResultSchema>;

/** A child run hanging off a container step, with enough to draw its row without a second call. */
export const ChildRunViewSchema = z.object({
  runId: z.string(),
  name: z.string(),
  status: DisplayStatusSchema,
  outcome: RunOutcomeSchema.optional(),
  /** Loop index, branch name or work-item slug - the key the container fanned out on. */
  branch: z.string().optional(),
  workItemId: z.string().optional(),
  /** True when a resumed attempt re-attached to a child an interrupted attempt had spawned. */
  resumed: z.boolean().optional(),
});
export type ChildRunView = z.infer<typeof ChildRunViewSchema>;

/** A fan-out branch that never became a child run. Part of the tree: the whole fan-out is shown, not just the part that ran. */
export const SkippedBranchViewSchema = z.object({
  branch: z.string(),
  reason: z.enum(["dependency", "failFast", "claimed"]),
  workItemId: z.string().optional(),
});
export type SkippedBranchView = z.infer<typeof SkippedBranchViewSchema>;

/**
 * One step run - that is, one *attempt* at one node. A re-attempted node has one of these
 * per attempt, all with the same `nodeId` and ascending `attempt`; the tree groups them by
 * `nodeId` (and `iteration`, inside a loop) and shows the highest attempt by default.
 */
export const StepViewSchema = z.object({
  id: z.string(),
  runId: z.string(),
  nodeId: z.string(),
  nodeType: z.string(),
  attempt: z.number().int().positive(),
  iteration: z.number().int().nonnegative().optional(),
  status: DisplayStatusSchema,
  waitingOn: z.string().optional(),
  scheduledAt: z.string(),
  startedAt: z.string().optional(),
  finishedAt: z.string().optional(),
  /** Start to finish, or start to `asOf` while the step is still going.  */
  durationMs: z.number().int().nonnegative().optional(),
  agentId: z.string().optional(),
  /** The model the step's session was opened on, when the log records one (v0.6.0 on). */
  model: z.string().optional(),
  agentSessionId: z.string().optional(),
  inputArtifactIds: z.array(z.string()),
  outputArtifactIds: z.array(z.string()),
  /** What a decision or gate settled on. */
  choice: z.string().optional(),
  /** Closing message of a terminal step. */
  message: z.string().optional(),
  error: ViewErrorSchema.optional(),
  children: z.array(ChildRunViewSchema),
  skippedBranches: z.array(SkippedBranchViewSchema),
  /**
   * Protocol 2.5 (#357): this step was reused by a checkpoint attempt from that attempt of
   * another run. It did not run here; its result is the one recorded there.
   */
  reusedFrom: z.object({ runId: z.string(), stepRunId: z.string() }).optional(),
  /**
   * Protocol 2.66 (#1140): this attempt's agent session is a fork of the session of an earlier
   * step run of the same run, kept up to that step's `start` or `end` (absent when the log did
   * not record which). `empty`: that step began with no history, so this one started fresh.
   * The app shows such a step as a sibling attempt of the step it forked.
   */
  forkedFrom: z
    .object({
      stepRunId: z.string(),
      point: z.enum(["start", "end"]).optional(),
      empty: z.literal(true).optional(),
    })
    .optional(),
  /** The children the reused step had where it ran. History only: this run owns none of them. */
  reusedChildren: z.array(ChildRunViewSchema).optional(),
  /** Protocol 2.5 (#357): an operator's review of this attempt's possible effects outside Orrery. */
  effectReview: z
    .object({ decision: z.enum(["run-again", "abandon"]), at: z.string(), note: z.string().optional() })
    .optional(),
});
export type StepView = z.infer<typeof StepViewSchema>;

/**
 * One node of the workflow as this run actually took it - the overlay the workflow viewer
 * draws over the graph (#177), in the order the run visited the nodes.
 *
 * It is a projection of `steps` and not a second source: one entry per step run, so a node
 * retried three times is three entries with the same `nodeId` and ascending `attempt`, and a
 * node the run never reached has no entry at all (which is what lets the viewer grey the
 * untaken nodes). Its reason for existing beside `steps` is `viaEdge`: which edge of the
 * *definition* the run came in on, which no step run records and which a client could only
 * recover by holding the workflow and the run side by side and re-deriving it.
 */
export const RunTraversalViewSchema = z.object({
  nodeId: z.string(),
  /** The step run this visit is - the id `runs.events({ stepRunId })` pages the output of. */
  stepRunId: z.string(),
  attempt: z.number().int().positive(),
  status: DisplayStatusSchema,
  startedAt: z.string().optional(),
  endedAt: z.string().optional(),
  /**
   * The definition's edge the run arrived on: the edge from the previously visited node to
   * this one. Absent for the first node, for a visit no edge explains (a retry of the same
   * node, a run resumed into the middle of a graph), and for a run whose workflow this
   * daemon no longer has - the edge is read off the definition, and a definition that is not
   * registered yields no edge rather than an invented one.
   */
  viaEdge: z.object({ from: z.string(), to: z.string() }).optional(),
  /**
   * The child runs this visit spawned, when it is a container node (`loop`, `parallel`,
   * `subworkflow`): `child.spawned` records them, so expanding a subworkflow on the canvas
   * is a link and not a search. Absent when the visit spawned none.
   */
  childRunIds: z.array(z.string()).optional(),
});
export type RunTraversalView = z.infer<typeof RunTraversalViewSchema>;

export const RunsGetParamsSchema = z.object({
  runId: z.string().min(1),
  /** Protocol 2.3: add `operations` to `run` (#340). */
  operations: z.boolean().optional(),
});
export type RunsGetParams = z.infer<typeof RunsGetParamsSchema>;

/** Evidence about an admitted first execution, never a promise of current attachment. */
export const AdmissionExecutionViewSchema = z.strictObject({
  state: z.enum(["pending", "started", "uncertain"]),
  reason: z.enum(["legacy-evidence", "evidence-unavailable"]).optional(),
});
export type AdmissionExecutionView = z.infer<typeof AdmissionExecutionViewSchema>;

export const RunsGetResultSchema = z.object({
  admissionExecution: AdmissionExecutionViewSchema.optional(),
  /** Opaque server-issued CAS guard for a supported durable boundary; never an authorization grant. */
  continuation: z.object({ expectedBoundary: z.string().min(1).max(512) }).optional(),
  provenance: RunProvenanceSchema.optional(),
  run: RunSummaryViewSchema,
  workspace: WorkspaceSchema,
  /** The run's variables, as the run detail panel shows them. */
  vars: z.record(z.string(), z.unknown()),
  /** Every step run, in scheduling order. */
  steps: z.array(StepViewSchema),
  /**
   * The path this run took through its workflow, in node order (protocol 1.7, #174).
   * Optional on the wire: a daemon older than 1.7 does not send it, and a viewer that has
   * not got it draws the graph without an overlay rather than failing.
   */
  traversal: z.array(RunTraversalViewSchema).optional(),
  /** Every artifact the run recorded, newest last. */
  artifacts: z.array(ArtifactViewSchema),
  /** The sequence number this projection is current as of - the timeline's cursor. */
  lastSeq: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type RunsGetResult = z.infer<typeof RunsGetResultSchema>;

/**
 * One page of a run's event log, by sequence number, in either direction: `after` walks
 * forward (the live timeline tailing a run), `before` walks backward (scrolling up through
 * a long history). Giving both is an error - a page has one anchor.
 *
 * `stepRunId` is how a step's output pane reads: a step's output is its `agent.update`
 * events, so it is a filter on this log rather than a method of its own. One method means
 * one cursor semantics, which is what lets "load earlier output" and "tail the run" be the
 * same paging code (#158).
 */
export const RunsEventsParamsSchema = z
  .object({
    runId: z.string().min(1),
    /** Events with `seq` greater than this, oldest first. */
    after: z.number().int().nonnegative().optional(),
    /** Events with `seq` less than this: the `limit` events *immediately* before it, still oldest first. */
    before: z.number().int().nonnegative().optional(),
    /** Only these event types. An unknown type matches nothing rather than failing. */
    types: z.array(z.string().min(1)).optional(),
    /**
     * Only events about this step run - which is what a step's output *is*: the
     * `agent.update` events it appended, in the run's own sequence. Run-level events
     * (`run.*`, `vars.set`) are about no step and so match nothing. Composes with `types`
     * as an AND, and an unknown step run matches nothing rather than failing.
     */
    stepRunId: z.string().min(1).optional(),
    /**
     * Protocol 2.5: the protocol this client reads events in. Event types added after it are
     * withheld (`EVENT_TYPES_SINCE`); absent means 2.0. Cursors are unaffected.
     */
    protocol: ProtocolVersionSchema.optional(),
    limit: z.number().int().positive().max(500).default(200),
  })
  .refine((p) => p.after === undefined || p.before === undefined, {
    message: "give either 'after' or 'before', not both",
  });
export type RunsEventsParams = z.infer<typeof RunsEventsParamsSchema>;

export const RunsEventsResultSchema = z.object({
  /** Oldest first, whichever direction the page was taken in. */
  events: z.array(OrreryEventSchema),
  /** Pass as `after` for the next page forward; absent when the page is empty. */
  nextCursor: z.number().int().nonnegative().optional(),
  /** Pass as `before` for the next page backward; absent when the page is empty. */
  prevCursor: z.number().int().nonnegative().optional(),
  /** Whether the log continues past this page, in the direction it was taken. */
  hasMore: z.boolean(),
  /** The highest sequence number in the run, filter or no filter: the timeline's cursor. */
  lastSeq: z.number().int().nonnegative(),
  asOf: z.string(),
});
export type RunsEventsResult = z.infer<typeof RunsEventsResultSchema>;
