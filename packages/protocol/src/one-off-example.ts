/**
 * One proposed one-off workflow (#2440) for tests and the renderer's preview: it has every step
 * type a graph may hold, so a card that draws this whole draws any of them.
 */
import type { CoordinatorOneOffActionArgs } from "./one-off.js";

const DIGEST = `sha256:${"0".repeat(64)}`;

export const ONE_OFF_ACTION_EXAMPLE: CoordinatorOneOffActionArgs = {
  task: "Add a CSV export to the runs page",
  inputs: { area: "packages/app/renderer/src/runs" },
  maxTurns: 20,
  graph: {
    start: "start",
    inputSchema: { fields: { area: { type: "string", required: true } } },
    nodes: {
      start: { type: "start" },
      setup: { type: "set", vars: { tries: 0 } },
      build: {
        type: "loop",
        name: "Build until the tests pass",
        mode: "until",
        condition: "vars.passed",
        maxIterations: 3,
        body: {
          graph: {
            start: "start",
            nodes: {
              start: { type: "start" },
              code: {
                type: "agent",
                name: "Write the export",
                agent: { role: "implementer" },
                prompt: "Add a CSV export of the listed runs under {{ vars.area }}, with tests.",
                produces: [{ kind: "implementation", path: ".orrery/artifacts/export.md" }],
              },
              passed: { type: "set", vars: { passed: "=true" } },
              end: { type: "end" },
            },
            edges: [
              { from: "start", to: "code" },
              { from: "code", to: "passed" },
              { from: "passed", to: "end" },
            ],
          },
        },
      },
      checks: {
        type: "parallel",
        name: "Check it two ways",
        branches: {
          review: {
            graph: {
              start: "start",
              nodes: {
                start: { type: "start" },
                read: { type: "agent", name: "Review the change", agent: "reviewer", template: "sdlc/review" },
                end: { type: "end" },
              },
              edges: [
                { from: "start", to: "read" },
                { from: "read", to: "end" },
              ],
            },
          },
          suite: { workflow: "test-suite" },
        },
      },
      verdict: {
        type: "decision",
        name: "Is it ready?",
        source: { kind: "agent", agent: "reviewer", prompt: "Read the two checks. Is the change ready to keep?" },
        options: ["ready", "not-ready"],
        defaultOption: "not-ready",
      },
      keep: { type: "gate", name: "Keep it?", question: "Keep the CSV export?" },
      docs: { type: "subworkflow", name: "Update the docs", workflow: "update-docs" },
      done: { type: "end" },
      dropped: { type: "end", outcome: "failure", message: "The export was not kept" },
    },
    edges: [
      { from: "start", to: "setup" },
      { from: "setup", to: "build" },
      { from: "build", to: "checks" },
      { from: "checks", to: "verdict" },
      { from: "verdict", to: "keep", when: "choice == 'ready'" },
      { from: "verdict", to: "dropped" },
      { from: "keep", to: "docs", when: "choice == 'approve'" },
      { from: "keep", to: "dropped" },
      { from: "docs", to: "done" },
    ],
  },
  checked: {
    graphRevision: DIGEST,
    configGeneration: "generation-1",
    turnLimit: { max: 20 },
    agents: [
      { path: "graph.nodes.build.body.graph.nodes.code", agentId: "claude", hostId: "local", shell: "some" },
      {
        path: "graph.nodes.checks.branches.review.graph.nodes.read",
        agentId: "reviewer",
        hostId: "local",
        shell: "none",
        template: { id: "sdlc/review", text: "Review the change against the request.\n\n{{ request.body }}" },
      },
      { path: "graph.nodes.verdict.source", agentId: "reviewer", hostId: "local", shell: "none" },
    ],
    workflows: [
      {
        path: "graph.nodes.checks.branches.suite",
        id: "test-suite",
        name: "Test suite",
        version: "3",
        revision: DIGEST,
      },
      { path: "graph.nodes.docs.workflow", id: "update-docs", name: "Update docs", version: "1", revision: DIGEST },
    ],
  },
};
