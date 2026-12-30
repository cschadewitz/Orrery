/**
 * Make an eval case from a finished run (#2470): the launch inputs it was given, where its checkout
 * started, and checks suggested by what it recorded. Pure: the result is a case and the text to add
 * to a suite, and nothing is written.
 *
 * It reads the run's public log, in which protected values are already replaced. Whatever that
 * replaced is named as missing and never guessed.
 */
import { isDeepStrictEqual } from "node:util";
import { Document, isMap, isScalar, isSeq } from "yaml";
import { z } from "zod";
import { OrreryError } from "../errors.js";
import type { OrreryEvent } from "../events/events.js";
import { reduceRun } from "../events/reduce.js";
import {
  EVAL_LIMITS,
  EvalCaseSchema,
  EvalGraderSchema,
  type EvalCase,
  type EvalGrader,
  type EvalSuite,
} from "../model/evals.js";
import type { Artifact } from "../model/artifact.js";
import type { RunState } from "../model/run.js";
import { sensitiveInputNames, type WorkflowDefinition } from "../model/workflow.js";
import { slugify } from "../plan/signals.js";
import { unlistedWorkflowKind } from "../workflow/unlisted.js";
import { EVAL_GIVEN_VAR } from "./prompt.js";
import { pathGet } from "../util/path-get.js";

/** What the public log holds in place of a protected value. */
const REDACTED = "[REDACTED]";

const GivenArtifacts = z.record(z.string(), z.string());

/** On every suggested grader, so it stays marked after the text is pasted. */
const SUGGESTED = "Suggested from what a run did, which may have been wrong. Check it.";

/** An input the run was given that the case does not hold. */
export interface EvalCaseMissingInput {
  name: string;
  /** `protected`: the workflow declares it so. `redacted`: its value held a protected value. */
  why: "protected" | "redacted";
  /** Whether a person may write it into the suite. A protected value may not be: only a secret's id. */
  writable: boolean;
  message: string;
}

export interface EvalCaseFromRun {
  case: EvalCase;
  missing: EvalCaseMissingInput[];
  /** What else a person should know before using the case. */
  notes: string[];
  /** The commit the run's own checkout started from, when it had one. A case can only name a branch or tag. */
  commit?: string;
  /** The case as an item to add under a suite's `cases:`, with `missing` and `notes` as comments. */
  text: string;
}

export interface EvalCaseFromRunInput {
  /** The run's whole public log. */
  events: readonly OrreryEvent[];
  /** The definition the run ran, at its version. */
  definition: WorkflowDefinition;
  /** The suite it is for: ids are kept apart from its own, and a check it already makes is not suggested. */
  suite?: Pick<EvalSuite, "cases" | "graders" | "workspace">;
}

/** Throws `RUN_STATE`, with `details.reason`, for a run no case can be made from. */
export function evalCaseFromRun({ events, definition, suite }: EvalCaseFromRunInput): EvalCaseFromRun {
  const { run, ...state } = reduceRun(events);
  const refuse = (reason: string, message: string) =>
    new OrreryError("RUN_STATE", `no eval case can be made from run ${run.id}: ${message}`, { runId: run.id, reason });
  if (run.dryRun) throw refuse("dry-run", "it is a dry run, so no agent did any work");
  if (run.origin) throw refuse("child-run", "another daemon delegated it as one step of a run. Use that run");
  if (run.parentRunId) throw refuse("child-run", `it is one step of run ${run.parentRunId}. Use that run`);
  if (run.status !== "completed" && run.status !== "failed" && run.status !== "cancelled")
    throw refuse("unfinished", `it has not finished (${run.status})`);
  if (definition.id !== run.workflowId || definition.version !== run.workflowVersion)
    throw refuse("definition", `it ran ${run.workflowId} version ${run.workflowVersion}, not the definition given`);

  const created = events[0] as Extract<OrreryEvent, { type: "run.created" }>;
  const { given, launched } = givenArtifacts(run.workflowId, created.payload.vars);
  const { vars, missing } = launchInputs(launched, run.provenance?.inputs, definition, refuse);
  const artifacts: [string, string][] = [];
  for (const [name, text] of Object.entries(given))
    // The log has the mark in names as in values, and a name with one is no artifact's.
    if (!redacted(name) && !redacted(text)) artifacts.push([name, text]);
    else
      missing.push({
        name: `artifacts.${name}`,
        why: "redacted",
        writable: true,
        message: `Not copied: the artifact ${JSON.stringify(name)} held a protected value. Fill it in without that value.`,
      });
  const notes: string[] = [];
  const { gitRef, commit } = startOf(run.workspace.rootProvisioning, suite, notes);
  if (run.requestId || run.workItemId)
    notes.push("The run worked on a request or work item, which a case does not hold. Its trials start without one.");
  if (run.overrides)
    notes.push("The run was started with its own model, agents, item workflow or templates. Put those in a variant.");
  if (run.status !== "completed")
    notes.push(
      `The run ${run.status === "failed" ? "failed" : "was cancelled"}, so no check of its outcome is suggested.`,
    );

  const graders = suggestedGraders({ run, ...state }, events, definition, suite?.graders ?? []);
  if (![...(suite?.graders ?? []), ...graders].some((g) => g.required))
    notes.push("No check could be suggested. Add a required grader to this case or its suite before it can run.");

  const suffix = run.id.slice(-6).toLowerCase();
  const evalCase = EvalCaseSchema.parse({
    id: unusedId(`run-${suffix}`, new Set(suite?.cases.map((c) => c.id))),
    vars,
    ...(artifacts.length ? { artifacts: Object.fromEntries(artifacts) } : {}),
    graders,
    ...(gitRef === undefined ? {} : { gitRef }),
  });
  const heading = `Made from run ${run.id} of ${run.workflowId} version ${run.workflowVersion}.`;
  return {
    case: evalCase,
    missing,
    notes,
    ...(commit === undefined ? {} : { commit }),
    text: caseText(evalCase, [heading, ...missing.map((m) => m.message), ...notes]),
  };
}

/** The artifacts a prompt's trial was given (#2472), apart from its other launch vars, which carried them. */
function givenArtifacts(workflowId: string, vars: Record<string, unknown>) {
  const { [EVAL_GIVEN_VAR]: given, ...launched } = vars;
  const own = unlistedWorkflowKind(workflowId) === "eval-prompt" ? GivenArtifacts.safeParse(given) : undefined;
  return own?.success ? { given: own.data, launched } : { given: {}, launched: vars };
}

/** Whether redaction left its mark anywhere in a value, object keys included. */
function redacted(value: unknown): boolean {
  if (typeof value === "string") return value.includes(REDACTED);
  if (Array.isArray(value)) return value.some(redacted);
  if (value && typeof value === "object") return Object.entries(value).some(([k, v]) => redacted(k) || redacted(v));
  return false;
}

/**
 * The inputs the launch supplied. One the workflow supplied itself is left out: copied into the
 * case, it would override the very value another version of the workflow changes.
 */
function launchInputs(
  launched: Record<string, unknown>,
  recorded: readonly { name: string; source: "caller" | "workflow" }[] | undefined,
  definition: WorkflowDefinition,
  refuse: (reason: string, message: string) => OrreryError,
): { vars: Record<string, unknown>; missing: EvalCaseMissingInput[] } {
  const fields = definition.inputSchema?.fields ?? {};
  const sensitive = new Set(sensitiveInputNames(definition.inputSchema));
  const sources = recorded && new Map(recorded.map((i) => [i.name, i.source]));
  const supplied: Record<string, unknown> = Object.fromEntries(
    Object.entries(fields).flatMap(([name, d]) => (d.default === undefined ? [] : [[name, d.default]])),
  );
  Object.assign(supplied, definition.vars);
  const vars: [string, unknown][] = [];
  const missing: EvalCaseMissingInput[] = [];
  for (const [name, value] of Object.entries(launched)) {
    // Public logs hold exactly this for every protected input. Anything else is a private log.
    if (sensitive.has(name) && value !== REDACTED)
      throw refuse("private-log", "its log still holds protected values. Read the public one");
    const own = Object.hasOwn(supplied, name);
    if (sources ? sources.get(name) === "workflow" : own && isDeepStrictEqual(supplied[name], value)) continue;
    const label = JSON.stringify(name);
    if (sensitive.has(name)) {
      const writable = fields[name]?.type === "secret";
      const then = writable
        ? "Fill in the id of a configured secret."
        : own
          ? "A suite cannot hold its value, so trials use the workflow's own."
          : fields[name]?.required
            ? "The workflow requires it and a suite cannot hold its value, so no trial can start until the workflow supplies it."
            : "A suite cannot hold its value, so trials start without it.";
      missing.push({ name, why: "protected", writable, message: `Not copied: ${label} is a protected input. ${then}` });
    } else if (redacted(name) || redacted(value))
      missing.push({
        name,
        why: "redacted",
        writable: true,
        message: `Not copied: ${label} held a protected value. Fill it in without that value.`,
      });
    else vars.push([name, structuredClone(value)]);
  }
  return { vars: Object.fromEntries(vars), missing };
}

function startOf(
  root: { baseCommit: string; ref?: string | undefined } | undefined,
  suite: EvalCaseFromRunInput["suite"],
  notes: string[],
): { gitRef?: string; commit?: string } {
  if (!root || !/^[0-9a-f]{40,64}$/.test(root.baseCommit)) {
    notes.push("The run did not record the commit it started from. Trials start from the workspace's current one.");
    return {};
  }
  const commit = root.baseCommit;
  const ref = root.ref !== undefined && !redacted(root.ref) ? root.ref : undefined;
  if (suite?.workspace === "shared") {
    notes.push(`The run started from commit ${commit}. This suite's trials run in the workspace as it is.`);
    return { commit };
  }
  // The log says what the ref named then. Only git can say what it names now.
  notes.push(
    `The run started from commit ${commit}. ` +
      (ref
        ? `Check that ${ref} still names it: a branch moves, and a tag can be moved. If not, tag that commit and set gitRef to the tag.`
        : "To start every trial there, tag that commit and set gitRef to the tag; without one, trials start from the workspace's current commit."),
  );
  return { commit, ...(ref ? { gitRef: ref } : {}) };
}

function unusedId(wanted: string, taken: Set<string>): string {
  let id = wanted;
  for (let n = 2; taken.has(id); n++) id = `${wanted}-${n}`;
  taken.add(id);
  return id;
}

/** The outcome the run reached, and each artifact field a decision in it was made on. */
function suggestedGraders(
  state: RunState,
  events: readonly OrreryEvent[],
  definition: WorkflowDefinition,
  existing: readonly EvalGrader[],
): EvalGrader[] {
  const ids = new Set(existing.map((g) => g.id));
  const suggested: EvalGrader[] = [];
  const suggest = (id: string, check: Record<string, unknown>) => {
    if (suggested.length >= EVAL_LIMITS.graders) return;
    const parsed = EvalGraderSchema.safeParse({ id, description: SUGGESTED, ...check });
    if (parsed.success) suggested.push({ ...parsed.data, id: unusedId(id, ids) });
  };

  if (state.run.status === "completed" && !existing.some((g) => g.type === "outcome"))
    suggest("outcome", { type: "outcome", expect: state.run.outcome });

  // By what was read, so a loop's last decision is the one that counts.
  const read = new Map<string, { nodeId: string; artifact: string; field: string; value: unknown; choice: string }>();
  for (const event of events) {
    if (event.type !== "decision.resolved") continue;
    const nodeId = state.steps[event.payload.stepRunId]?.nodeId;
    const node = nodeId !== undefined && Object.hasOwn(definition.nodes, nodeId) ? definition.nodes[nodeId] : undefined;
    if (nodeId === undefined || node?.type !== "decision") continue;
    const { source } = node;
    if (source.kind !== "artifact" && source.kind !== "agent") continue;
    const artifact =
      source.kind === "artifact" ? source.artifact : (source.produces?.name ?? source.produces?.kind ?? "decision");
    const { raw: value, choice } = event.payload;
    read.set(JSON.stringify([artifact, source.field]), { nodeId, artifact, field: source.field, value, choice });
  }
  for (const { nodeId, artifact, field, value, choice } of read.values()) {
    // A value that was not the choice was no option at all: the decision fell back to its default.
    if (typeof value !== "string" && typeof value !== "number" && typeof value !== "boolean") continue;
    if (String(value) !== choice || redacted(value)) continue;
    if (existing.some((g) => g.type === "field" && g.artifact === artifact && g.field === field)) continue;
    // A grader reads the artifact as the run left it, which may be after the last decision on it.
    const last = finalArtifact(state, artifact);
    if (last && !isDeepStrictEqual(fieldOf(last.data, field), value)) continue;
    suggest(`decision-${slugify(nodeId)}`, { type: "field", artifact, field, equals: value });
  }
  return suggested;
}

/** The newest artifact of that name, else of that kind, that this run itself recorded. */
function finalArtifact(state: RunState, name: string): Artifact | undefined {
  const all = Object.values(state.artifacts);
  const named = all.filter((a) => a.name === name);
  return (named.length ? named : all.filter((a) => a.kind === name)).reduce<Artifact | undefined>(
    (best, a) =>
      !best || a.createdAt > best.createdAt || (a.createdAt === best.createdAt && a.version > best.version) ? a : best,
    undefined,
  );
}

/** As a decision reads it: an exact key first, then a dotted path. */
const fieldOf = (data: Record<string, unknown>, field: string): unknown =>
  Object.hasOwn(data, field) ? data[field] : pathGet(data, field);

/** A comment is one line, whatever is in the ids it names. */
const comment = (line: string): string => ` ${line.replace(/[\p{Cc}\u2028\u2029]+/gu, " ")}`;

function caseText(evalCase: EvalCase, remarks: readonly string[]): string {
  const { answers: _answers, vars, graders, ...rest } = evalCase;
  const doc = new Document(
    [{ ...rest, ...(Object.keys(vars).length ? { vars } : {}), ...(graders.length ? { graders } : {}) }],
    { aliasDuplicateObjects: false },
  );
  doc.commentBefore = remarks.map(comment).join("\n");
  const item = isSeq(doc.contents) ? doc.contents.items[0] : undefined;
  const key = isMap(item) ? item.items.find((p) => isScalar(p.key) && p.key.value === "graders")?.key : undefined;
  if (isScalar(key)) key.commentBefore = comment(SUGGESTED);
  return doc.toString({ lineWidth: 0 });
}
