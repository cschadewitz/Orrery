// Which workflows may take a correction (an input revision), from packages/core/src/model/revision-input.ts.
import { WorkflowDefinitionSchema } from "../../../packages/core/src/model/workflow.js";
import { validateRevisionCapability } from "../../../packages/core/src/model/revision-input.js";

const declaration = {
  actionId: "changes",
  destinationNodeId: "build",
  payload: { kind: "text", maxBytes: 1024 },
  composition: "replace-revision-slot",
};
const graph = (gate = {}, edges = {}) =>
  WorkflowDefinitionSchema.parse({
    id: "review",
    name: "Review",
    start: "review",
    nodes: {
      review: { type: "gate", question: "Ready?", options: ["changes", "approve"], ...gate },
      build: { type: "agent", agent: "builder", prompt: "Build" },
      done: { type: "end" },
    },
    edges: [
      { from: "review", to: "build", when: "choice == 'changes'", ...edges },
      { from: "review", to: "done", when: "choice == 'approve'" },
    ],
  });
const decision = (source) => {
  const parsed = graph();
  parsed.nodes.review = { type: "decision", source, options: parsed.nodes.review.options };
  return parsed;
};
const on = (name, input = {}) => ({ name, input: { graph: graph(), node: "review", declaration, ...input } });

export default {
  capability: {
    run: ({ graph, node, declaration }) => validateRevisionCapability(graph, node, declaration).errors,
    *cases() {
      yield on("a direct branch to an agent");
      const gates = {
        "explicit revision option": { options: ["approve", "changes"], autoOption: "changes" },
        "implicit first revision option": { options: ["changes", "approve"] },
        "object option id rather than label": {
          options: [
            { id: "changes", label: "Request changes" },
            { id: "approve", label: "Approve" },
          ],
        },
        "explicit non-revision override": { options: ["changes", "approve"], autoOption: "approve" },
        "implicit first non-revision option": { options: ["approve", "changes"] },
      };
      for (const [name, gate] of Object.entries(gates))
        yield on(`automatic selection: ${name}`, { graph: graph({ ...gate, autoApproveWhen: "false" }) });
      yield on("an autoOption with no condition", { graph: graph({ autoOption: "changes" }) });
      const ambiguous = graph();
      ambiguous.edges.push({ from: "review", to: "done" });
      yield on("an ambiguous branch", { graph: ambiguous });
      yield on("not a gate", { node: "build" });
      yield on("no such node", { node: "nothing" });
      yield on("an invented action", { declaration: { ...declaration, actionId: "invented" } });
      yield on("an empty action", { declaration: { ...declaration, actionId: "" } });
      yield on("a node of a child", { declaration: { ...declaration, destinationNodeId: "child.build" } });
      yield on("too large", { declaration: { ...declaration, payload: { kind: "text", maxBytes: 65537 } } });
      yield on("a person's decision", { graph: decision({ kind: "human", question: "Ready?" }) });
      yield on("an expression's decision", { graph: decision({ kind: "expression", expr: "vars.x" }) });
      for (const when of [
        '\u00a0choice=="changes"\n',
        "choice == 'changes\"",
        "choice == changes",
        "'changes' == choice",
        "choice == 'changes' || true",
        "choices == 'changes'",
        "choice == 'chan ges'",
        "choice == ''",
        "choice == '",
        "choice === 'changes'",
      ])
        yield on(`when ${JSON.stringify(when)}`, { graph: graph({}, { when }) });
    },
  },
};
