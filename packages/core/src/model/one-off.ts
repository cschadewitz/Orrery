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
 * What a model is told a one-off graph is: the format, and nothing a one-off graph may not use. It is
 * the description of `check_one_off_workflow`, and what a real model's graphs were tested with (#2441,
 * `docs/one-off-graphs.md`), so run that test again after changing it.
 */
export const ONE_OFF_GRAPH_FORMAT = `The whole graph, as one JSON object: { "start", "nodes", "edges", "vars"? }. A field not listed here is refused.

"nodes" maps a step id (letters, digits, - and _) to a step. Every step has "type", and may have "name" and "description". The types:
- start: exactly one in each graph, named by "start". No edge leads to it.
- end: "outcome" is success (the default), failure or cancelled; "message"?. No edge leaves it. Each graph needs at least one.
- agent: an agent does a piece of work. "agent": {"id": "..."} or {"role": "..."}; "prompt": the full instructions. "produces"?: files it must hand on to later steps, each {"kind", "name", "path", "validate"?: {"requiredFields"?: [...], "fieldValues"?: {"field": ["allowed", ...]}}}. Orrery keeps these files with the run, not at "path" in the workspace: when the person wants a file in the workspace, say where in the prompt and leave it out of "produces". "inputs"?: files earlier steps produce, each {"name", "required"?}, with exactly the "name" that step's "produces" gives; use "required": false when it may not exist yet. Listing a file does not show it to the agent: put {{ inputs['NAME'].content }} in the prompt, and never the file's "path". Agents share the workspace but not their conversations, so pass findings on as files. A field to route on goes in the file's YAML front matter: list it in "validate" and ask for it in the prompt. "kind" is one of plan, implementation, test-report, review, decision, generic.
- decision: picks a branch. "options": [ids]; "defaultOption"?; "source": {"kind": "artifact", "artifact": file name, "field"}, or {"kind": "expression", "expr"}, or {"kind": "human", "question"}.
- gate: waits for the person's answer. "question"; "options"? (default ["approve", "reject"]).
- set: "vars": {"round": "=vars.round + 1"}. A text value starting with = is an expression. First values go in the graph's "vars".
- loop: repeats "body". "mode": "until" or "while" with "condition", or "forEach" with "items" (an expression giving a list; the body reads vars.item). "maxIterations" (default 10). Reaching it is not a failure: check the result after the loop.
- parallel: runs every one of "branches": {"name": body, ...} at the same time and waits for all, or runs "forEach": {"items", "body"} once per item. "concurrency"? (default 4).
- subworkflow: runs a published workflow. "workflow": its id; "vars"?.
A body is {"graph": {"start", "nodes", "edges"}}, a complete graph with its own start and end, or {"workflow": published id}.

"edges" is a list of {"from", "to", "when"?, "label"?}. Every step except end needs an edge out. A step's edges are tried in order: the first whose "when" is true is taken, else the one without "when", and a step has at most one without. After a decision or gate, test its answer: "choice == 'approve'". An edge may lead back to an earlier step; bound that with a set step and a variable.

Expressions read vars.x and artifacts.NAME.data.FIELD (a file's front matter; write artifacts['test-report'].data.passed when a name has a hyphen), with == != < <= > >= + - && || ! and 'single quoted' text. A prompt, question or path may hold {{ expression }}. {{ artifacts.NAME.content }} puts a file's whole text there: use it when a question should show the person a file and not only name it.

Not allowed: custom or plugin steps, command or review steps, hooks, secrets.

Example:
{"start": "start", "nodes": {"start": {"type": "start"}, "tidy": {"type": "agent", "agent": {"role": "builder"}, "prompt": "Sort CHANGELOG.md by date and list what you moved.", "produces": [{"kind": "generic", "name": "moved", "path": ".orrery/work/moved.md"}]}, "check": {"type": "agent", "agent": {"role": "reviewer"}, "prompt": "Check that CHANGELOG.md is in order and fix what is not. What was moved:\\n\\n{{ inputs['moved'].content }}", "inputs": [{"name": "moved"}]}, "done": {"type": "end"}}, "edges": [{"from": "start", "to": "tidy"}, {"from": "tidy", "to": "check"}, {"from": "check", "to": "done"}]}`;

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
