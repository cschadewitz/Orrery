/**
 * Asks a session to write a one-off graph for each task, and records what it wrote (#2441). The
 * session has one tool, `check_one_off_workflow` (#2442), here over the check alone, with no daemon: it
 * takes the whole graph and answers with its problems. A task gets two tries. Nothing is
 * stored or started.
 */
import type { AgentSession, LocalMcpServer } from "@orrery/agents";
import { CHECK_ONE_OFF_WORKFLOW_TOOL, type ValidationIssue } from "@orrery/core";
import { checkOneOffGraph, ONE_OFF_GRAPH_FORMAT } from "./one-off-graph-check.js";
import { ONE_OFF_TASKS, TASK_CONTEXT, TASK_CONTEXT_TEXT, type OneOffTask } from "./one-off-graph-tasks.js";

export const CHECK_SERVER = "orrery-coordinator";
export const CHECK_TOOL = CHECK_ONE_OFF_WORKFLOW_TOOL;
export const MAX_TRIES = 2;
/** At least this many of the six must pass by the second try, or the format is changed (#2441). */
export const KEEP_AT = 5;

export interface GraphTry {
  /** The graph as the model sent it. */
  graph: unknown;
  problems: ValidationIssue[];
  warnings: ValidationIssue[];
  /** Whether it has the core structure the task asks for; the model is not told. */
  shaped: boolean;
}

export interface TaskResult {
  task: OneOffTask["id"];
  ask: string;
  /** The try that passed (valid, with the structure the task asks for), or why none did. */
  outcome: "first" | "second" | "wrong-shape" | "invalid" | "no-graph";
  tries: GraphTry[];
  /** How the turn ended, or its error. */
  turn: string;
}

export function taskPrompt(task: OneOffTask): string {
  return [
    "You are the Orrery coordinator. The person you work for asks for the task below. Write one workflow graph",
    `that does it, and check it with ${CHECK_TOOL}, whose "graph" argument describes the format.`,
    "Send the whole graph in one call. If the check finds problems, correct them and send the whole graph once",
    "more: you have two tries. Then say in one sentence how it went. Nothing is started. Ask no questions.",
    "",
    TASK_CONTEXT_TEXT,
    "",
    `Task: ${task.ask}`,
  ].join("\n");
}

/** The check as the session's one tool; each graph it is sent is kept in `tries`. */
export function checkServer(task: OneOffTask, tries: GraphTry[]): LocalMcpServer {
  const say = (answer: unknown, isError = false) => ({
    ...(isError ? { isError } : {}),
    content: [{ type: "text" as const, text: JSON.stringify(answer) }],
  });
  return {
    name: CHECK_SERVER,
    serverInfo: { name: CHECK_SERVER, version: "0.1.0" },
    tools: [
      {
        name: CHECK_TOOL,
        description:
          "Check a complete workflow graph for one task. Returns every problem with its place in the graph. It stores nothing and starts nothing.",
        inputSchema: {
          type: "object",
          properties: {
            graph: {
              type: "object",
              description: ONE_OFF_GRAPH_FORMAT,
              properties: {
                vars: { type: "object" },
                start: { type: "string" },
                nodes: { type: "object", additionalProperties: { type: "object" } },
                edges: { type: "array", items: { type: "object" } },
              },
              required: ["start", "nodes", "edges"],
            },
          },
          required: ["graph"],
          additionalProperties: false,
        },
      },
    ],
    async call(_tool, args) {
      if (tries.at(-1)?.problems.length === 0) return say({ error: "this graph already passed; stop here" }, true);
      if (tries.length >= MAX_TRIES) return say({ error: "both tries are used; stop here" }, true);
      const sent = (args as { graph?: unknown } | undefined)?.graph;
      const { problems, warnings, graph } = checkOneOffGraph(sent, TASK_CONTEXT);
      tries.push({ graph: sent, problems, warnings, shaped: graph !== undefined && task.shaped(graph) });
      return say({
        valid: problems.length === 0,
        problems,
        ...(warnings.length > 0 ? { warnings } : {}),
        triesLeft: problems.length === 0 ? 0 : MAX_TRIES - tries.length,
      });
    },
  };
}

/** One fresh session for each task, one after another. A turn that fails is a result, not the end of the run. */
export async function authorGraphs(
  open: (task: OneOffTask, server: LocalMcpServer) => Promise<AgentSession>,
): Promise<TaskResult[]> {
  const results: TaskResult[] = [];
  for (const task of ONE_OFF_TASKS) {
    const tries: GraphTry[] = [];
    let turn: string;
    try {
      const session = await open(task, checkServer(task, tries));
      try {
        turn = (await session.prompt(taskPrompt(task), { signal: AbortSignal.timeout(3 * 60_000) })).stopReason;
      } finally {
        await session.close();
      }
    } catch (error) {
      turn = `failed: ${(error as { code?: string }).code ?? "error"}`;
      console.warn(`${task.id}: ${String(error)}`);
    }
    const valid = tries.findIndex((t) => t.problems.length === 0);
    results.push({ task: task.id, ask: task.ask, outcome: outcomeOf(tries, valid), tries, turn });
  }
  return results;
}

function outcomeOf(tries: readonly GraphTry[], valid: number): TaskResult["outcome"] {
  if (tries.length === 0) return "no-graph";
  if (valid < 0) return "invalid";
  // The check cannot know what the person asked for, so a valid graph of the wrong shape ends the task.
  if (!tries[valid]!.shaped) return "wrong-shape";
  return valid === 0 ? "first" : "second";
}

/**
 * The counts the decision in #2441 rests on. `valid` is the schema and validator alone, its own
 * measure; `passed` also needs the structure the task asks for, and only it keeps the format.
 */
export function tally(results: readonly TaskResult[]) {
  const first = results.filter((r) => r.outcome === "first").length;
  const second = results.filter((r) => r.outcome === "second").length;
  const passed = first + second;
  const valid = results.filter((r) => r.tries.some((t) => t.problems.length === 0)).length;
  return { tasks: results.length, first, second, passed, valid, keepFormat: passed >= KEEP_AT };
}

/** The results as a Markdown table, for the job summary and the result note. */
export function summaryTable(results: readonly TaskResult[]): string {
  const cell = (text: string) => text.replaceAll("|", "\\|").replaceAll("\n", " ");
  const wrong = (r: TaskResult) =>
    r.tries.flatMap((t, i) => t.problems.map((p) => `try ${i + 1}: \`${p.path}\` ${p.message}`)).join("; ") ||
    "nothing";
  const words = {
    first: "yes",
    second: "on the second try",
    "wrong-shape": "no: valid, but not what was asked",
    invalid: "no",
    "no-graph": "no graph sent",
  } as const;
  const yes = (v: boolean | undefined) => (v ? "yes" : "no");
  const { first, passed, valid, tasks, keepFormat } = tally(results);
  return [
    "| Task | Passed | Last graph valid | Has the structure asked for | Problems found |",
    "| --- | --- | --- | --- | --- |",
    ...results.map((r) => {
      const last = r.tries.at(-1);
      return `| ${r.task} | ${words[r.outcome]} | ${yes(last?.problems.length === 0)} | ${yes(last?.shaped)} | ${cell(wrong(r))} |`;
    }),
    "",
    `Passed on the first try: ${first} of ${tasks}. By the second: ${passed} of ${tasks}. ` +
      `Valid whatever the structure: ${valid} of ${tasks}. ` +
      (keepFormat ? "The format is kept." : `Fewer than ${KEEP_AT}: the format changes and is tested again.`),
    "",
  ].join("\n");
}
