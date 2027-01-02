/**
 * The six tasks a model writes a one-off graph for (#2441), and a graph written by hand for each:
 * what the scripted stand-ins answer with, and the proof that the format can express the task.
 */
import {
  outgoing,
  reachable,
  WorkflowDefinitionSchema,
  type OneOffCheckContext,
  type WorkflowGraph,
} from "@orrery/core";
import { bodiesOf, graphsIn } from "./one-off-graph-check.js";

const AGENTS = ["claude-build", "claude-review", "claude-write"];
const ROLES = ["builder", "reviewer", "writer"];
/** The one published workflow. Its steps do not matter here, only that a graph may run it. */
const RELEASE_NOTES = WorkflowDefinitionSchema.parse({
  id: "release-notes",
  name: "Release notes",
  start: "start",
  nodes: {
    start: { type: "start" },
    write: { type: "agent", agent: { role: "writer" }, prompt: "Write the notes for the next release." },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "write" },
    { from: "write", to: "done" },
  ],
});

/** What the tasks may name. */
export const TASK_CONTEXT: OneOffCheckContext = {
  hasTemplate: () => false,
  hasAgent: (selector) => {
    if (typeof selector === "string") return AGENTS.includes(selector) || ROLES.includes(selector);
    return "id" in selector ? AGENTS.includes(selector.id) : ROLES.includes(selector.role);
  },
  workflow: (id) => (id === RELEASE_NOTES.id ? RELEASE_NOTES : undefined),
};

export const TASK_CONTEXT_TEXT = `Agents: claude-build (role builder), claude-review (role reviewer), claude-write (role writer).
Published workflows: release-notes (writes the notes for the next release).`;

export interface OneOffTask {
  id: "straight" | "review-loop" | "parallel" | "gate" | "decision" | "published";
  /** What the person asks for. It names no step type, so choosing one is the model's work. */
  ask: string;
  /**
   * Whether the graph has the core structure the task asks for, in steps the run can reach. A valid
   * graph without it does not count as a pass. Whether it is otherwise a good plan is not judged.
   */
  shaped: (graph: WorkflowGraph) => boolean;
  /** A valid graph for it, as a model would send it. */
  example: Record<string, unknown>;
}

/** Every step a run can reach, nested graphs' own included, with the edges out of it. */
const steps = (w: WorkflowGraph) =>
  graphsIn(w).flatMap(({ graph }) =>
    [...reachable(graph)].flatMap((id) => {
      const node = graph.nodes[id];
      return node ? [{ node, edges: outgoing(graph, id) }] : [];
    }),
  );
const nodes = (w: WorkflowGraph) => steps(w).map((s) => s.node);
/** Whether the edges out of a step lead to different steps depending on a condition. */
const branches = (edges: { to: string; when?: string }[]) =>
  edges.some((e) => e.when !== undefined) && new Set(edges.map((e) => e.to)).size > 1;

/** Whether an edge leads back to a step that leads to it. */
function hasCycle(w: WorkflowGraph): boolean {
  return graphsIn(w).some(({ graph }) =>
    [...reachable(graph)].some((id) => {
      const seen = new Set<string>();
      const next = [id];
      while (next.length > 0) {
        const from = next.pop()!;
        for (const e of graph.edges.filter((edge) => edge.from === from)) {
          if (e.to === id) return true;
          if (!seen.has(e.to)) next.push(e.to);
          seen.add(e.to);
        }
      }
      return false;
    }),
  );
}

const start = { type: "start" };
const done = { type: "end" };
const agent = (role: string, prompt: string, more: Record<string, unknown> = {}) => ({
  type: "agent",
  agent: { role },
  prompt,
  ...more,
});
const file = (kind: string, name: string, field?: string, values?: string[]) => ({
  kind,
  name,
  path: `.orrery/work/${name}.md`,
  ...(field ? { validate: { requiredFields: [field], fieldValues: { [field]: values } } } : {}),
});
const edge = (from: string, to: string, when?: string) => ({ from, to, ...(when ? { when } : {}) });

export const ONE_OFF_TASKS: readonly OneOffTask[] = [
  {
    id: "straight",
    ask: "Have the builder update the install section of README.md for Node 24. Then have the reviewer proofread it and write down anything that is wrong.",
    shaped: (w) => nodes(w).filter((n) => n.type === "agent").length >= 2,
    example: {
      start: "start",
      nodes: {
        start,
        update: agent("builder", "Update the install section of README.md for Node 24."),
        proofread: agent("reviewer", "Proofread the install section of README.md. Write down anything wrong.", {
          produces: [file("review", "proofread")],
        }),
        done,
      },
      edges: [edge("start", "update"), edge("update", "proofread"), edge("proofread", "done")],
    },
  },
  {
    id: "review-loop",
    ask: "Have the builder add a --json flag to our export script. The reviewer checks it and the builder fixes what the reviewer finds, until the reviewer approves. Give up after four rounds.",
    shaped: (w) => nodes(w).some((n) => n.type === "loop") || hasCycle(w),
    example: {
      start: "start",
      nodes: {
        start,
        rounds: {
          type: "loop",
          mode: "until",
          condition: "artifacts.review.data.verdict == 'approve'",
          maxIterations: 4,
          body: {
            graph: {
              start: "start",
              nodes: {
                start,
                build: agent(
                  "builder",
                  "Add a --json flag to the export script. Fix what the review found, if any:\n{{ inputs.review.content }}",
                  { inputs: [{ name: "review", required: false }] },
                ),
                check: agent("reviewer", "Review the --json flag. Set verdict in the front matter.", {
                  produces: [file("review", "review", "verdict", ["approve", "changes-requested"])],
                }),
                done,
              },
              edges: [edge("start", "build"), edge("build", "check"), edge("check", "done")],
            },
          },
        },
        done,
        "gave-up": { type: "end", outcome: "failure", message: "Not approved after four rounds." },
      },
      edges: [
        edge("start", "rounds"),
        edge("rounds", "done", "artifacts.review.data.verdict == 'approve'"),
        edge("rounds", "gave-up"),
      ],
    },
  },
  {
    id: "parallel",
    ask: "At the same time, have the builder write unit tests for the date parser and the writer update its docs page. When both have finished, the reviewer reads both and writes a short summary.",
    shaped: (w) => nodes(w).some((n) => n.type === "parallel" && (n.forEach !== undefined || bodiesOf(n).length >= 2)),
    example: {
      start: "start",
      nodes: {
        start,
        both: {
          type: "parallel",
          branches: {
            tests: {
              graph: {
                start: "start",
                nodes: { start, write: agent("builder", "Write unit tests for the date parser."), done },
                edges: [edge("start", "write"), edge("write", "done")],
              },
            },
            docs: {
              graph: {
                start: "start",
                nodes: { start, write: agent("writer", "Update the date parser's docs page."), done },
                edges: [edge("start", "write"), edge("write", "done")],
              },
            },
          },
        },
        summary: agent("reviewer", "Read the new tests and the docs page, and write a short summary.", {
          produces: [file("generic", "summary")],
        }),
        done,
      },
      edges: [edge("start", "both"), edge("both", "summary"), edge("summary", "done")],
    },
  },
  {
    id: "gate",
    ask: "Have the builder write a plan for renaming our config file. Show it to me and wait for my yes before the builder does the rename. If I say no, stop there.",
    shaped: (w) =>
      steps(w).some(
        ({ node: n, edges }) =>
          (n.type === "gate" || (n.type === "decision" && n.source.kind === "human")) && branches(edges),
      ),
    example: {
      start: "start",
      nodes: {
        start,
        plan: agent("builder", "Write a plan for renaming the config file. Change nothing yet.", {
          produces: [file("plan", "plan")],
        }),
        ask: { type: "gate", question: "Go ahead with this plan?\n\n{{ artifacts.plan.content }}" },
        rename: agent("builder", "Rename the config file as planned:\n{{ inputs.plan.content }}", {
          inputs: [{ name: "plan" }],
        }),
        done,
        stopped: { type: "end", outcome: "cancelled" },
      },
      edges: [
        edge("start", "plan"),
        edge("plan", "ask"),
        edge("ask", "rename", "choice == 'approve'"),
        edge("ask", "stopped", "choice == 'reject'"),
        edge("rename", "done"),
      ],
    },
  },
  {
    id: "decision",
    ask: "The login test fails. Have the reviewer work out whether the test or the code is wrong. If it is the test, the builder fixes the test. If it is the code, the writer writes a bug report and nobody touches the code.",
    shaped: (w) => steps(w).some(({ edges }) => branches(edges)),
    example: {
      start: "start",
      nodes: {
        start,
        look: agent("reviewer", "Is the login test wrong, or the code? Set cause in the front matter.", {
          produces: [file("decision", "finding", "cause", ["test", "code"])],
        }),
        cause: {
          type: "decision",
          source: { kind: "artifact", artifact: "finding", field: "cause" },
          options: ["test", "code"],
        },
        fix: agent("builder", "Fix the login test. Leave the code alone.\n{{ inputs.finding.content }}", {
          inputs: [{ name: "finding" }],
        }),
        report: agent("writer", "Write a bug report. Change no code.\n{{ inputs.finding.content }}", {
          inputs: [{ name: "finding" }],
          produces: [file("generic", "bug-report")],
        }),
        done,
      },
      edges: [
        edge("start", "look"),
        edge("look", "cause"),
        edge("cause", "fix", "choice == 'test'"),
        edge("cause", "report", "choice == 'code'"),
        edge("fix", "done"),
        edge("report", "done"),
      ],
    },
  },
  {
    id: "published",
    ask: "Have the builder fix the typos in CHANGELOG.md, then run our release-notes workflow.",
    shaped: (w) =>
      nodes(w).some(
        (n) =>
          (n.type === "subworkflow" && n.workflow === "release-notes") ||
          bodiesOf(n).some(({ ref }) => "workflow" in ref && ref.workflow === "release-notes"),
      ),
    example: {
      start: "start",
      nodes: {
        start,
        typos: agent("builder", "Fix the typos in CHANGELOG.md."),
        notes: { type: "subworkflow", workflow: "release-notes" },
        done,
      },
      edges: [edge("start", "typos"), edge("typos", "notes"), edge("notes", "done")],
    },
  },
];
