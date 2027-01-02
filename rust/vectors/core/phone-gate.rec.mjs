// Phone gates (#476): what the check says of a gate marked for a phone, from its options and its edges,
// and what the whole workflow is refused for.
import { phoneGateOf, validateWorkflow, WorkflowDefinitionSchema } from "@orrery/core";

const NODES = {
  start: { type: "start" },
  ship: { type: "set", vars: { shipped: true } },
  stopped: { type: "end", outcome: "cancelled" },
  failed: { type: "end", outcome: "failure" },
  done: { type: "end" },
};
const TARGETS = ["ship", "ship", "stopped", "stopped", "failed", "done", "nowhere", "gate"];
const IDS = ["go", "halt", "it's", 'say "no"', "é 😀", "back\\slash", "a\nb"];
const quoted = (id, quote) => `choice == ${quote}${id}${quote}`;

/** A `when`: mostly one that selects `id`, written in one of the ways that count or nearly do. */
const whenOf = (id, random, pick) =>
  random() < 0.55
    ? pick([quoted(id, "'"), quoted(id, '"')])
    : pick([
        undefined,
        undefined,
        "",
        `choice=='${id}'`,
        `\t choice \n==\u00a0"${id}" \ufeff`,
        `\u0085choice == '${id}'`,
        `choice == '${id}`,
        `choice == '`,
        `choice == ''`,
        `choice == '${id}' || vars.force`,
        `'${id}' == choice`,
        `choice != '${id}'`,
        `choices == '${id}'`,
        `choice === '${id}'`,
        `(choice == '${id}')`,
        `choice == ${id}`,
        `choice == '${id}"`,
      ]);

function* made(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  for (let i = 0; i < 160; i++) {
    const own = random() < 0.7 ? ["go", "halt"] : [pick(IDS), pick(IDS)];
    if (random() < 0.1) own.push(pick(IDS));
    if (random() < 0.05) own.pop();
    const nodeId = random() < 0.9 ? "gate" : pick(["😀".repeat(80), "é".repeat(81), "__proto", "d".repeat(80)]);
    const gate = {
      type: "gate",
      question: "Ship it?",
      options: own.map((id) => (random() < 0.5 ? id : { id, label: "Words", destructive: true })),
      ...(random() < 0.95 && {
        phone: random() < 0.95 ? "continue-or-stop" : pick(["", "approve", "Continue-or-stop"]),
      }),
      ...(random() < 0.05 && { revision: { actionId: own[0], artifactKind: "plan" } }),
      ...(random() < 0.05 && { autoApproveWhen: "true", autoOption: own.at(-1) }),
    };
    const edges = [];
    const count = random() < 0.85 ? 2 : pick([0, 1, 3]);
    for (let at = 0; at < count; at++) {
      const when = whenOf(random() < 0.9 ? (own[at] ?? "go") : pick(IDS), random, pick);
      const to = random() < 0.6 ? ["ship", "stopped"][at % 2] : pick(TARGETS);
      edges.push({ from: nodeId, to: to === "gate" ? nodeId : to, ...(when !== undefined && { when }) });
    }
    if (random() < 0.4) edges.reverse();
    const definition = {
      id: "release",
      name: "Release",
      start: "start",
      nodes: { ...NODES, [nodeId]: gate },
      edges: [{ from: "start", to: nodeId }, { from: "ship", to: "done" }, ...edges],
    };
    // The schema's own refusals are recorded in workflow.check.
    if (WorkflowDefinitionSchema.safeParse(definition).success) yield { input: { definition, nodeId } };
  }
}

export default {
  check: {
    run: ({ definition, nodeId }) => {
      const parsed = WorkflowDefinitionSchema.parse(definition);
      return {
        found: phoneGateOf(parsed, nodeId) ?? null,
        errors: validateWorkflow(parsed).errors.map(({ path, message }) => [path, message]),
      };
    },
    *cases({ random }) {
      const plain = [
        { from: "start", to: "ship" },
        { from: "ship", to: "done" },
      ];
      const definition = { id: "release", name: "Release", start: "start", nodes: NODES, edges: plain };
      for (const nodeId of ["ship", "nobody", "constructor"])
        yield { name: `no gate: ${nodeId}`, input: { definition, nodeId } };
      yield* made(random);
    },
  },
};
