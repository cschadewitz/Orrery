/**
 * Phone gates (#476, protocol 2.172): a gate marked `phone: continue-or-stop` is verified from the
 * graph when the workflow is loaded. One option must route past the gate, the other to an `end`
 * that stops the run, and anything else is refused with a reason.
 */
import { describe, expect, it } from "vitest";
import { parseWorkflow, phoneGateOf, validateWorkflow, PHONE_GATE_STEP_NAME_MAX } from "@orrery/core";

function workflow(gate: string, edges: string, extra = ""): string {
  return `id: release
name: Release
version: "1"
start: start
nodes:
  start: {type: start}
  deploy: ${gate}
  ship: {type: set, vars: {shipped: true}}
  stopped: {type: end, outcome: cancelled}
  failed: {type: end, outcome: failure}
  done: {type: end}
${extra}edges:
  - {from: start, to: deploy}
  - {from: ship, to: done}
${edges}
`;
}

const MARKED = `{type: gate, phone: continue-or-stop, question: "Ship it?", options: [go, halt]}`;

function check(yaml: string, nodeId = "deploy") {
  const def = parseWorkflow(yaml);
  return { def, result: validateWorkflow(def), gate: phoneGateOf(def, nodeId) };
}

const phoneErrors = (result: ReturnType<typeof validateWorkflow>) =>
  result.errors.filter((e) => e.path.endsWith(".nodes.deploy.phone"));

describe("phone gates", () => {
  it("verifies a marked gate from its graph: one option continues, the other stops", () => {
    for (const edges of [
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: stopped, when: "choice == 'halt'"}`,
      // The stop option first, double quotes, and an unconditional edge for the other option.
      `  - {from: deploy, to: failed, when: 'choice == "halt"'}\n  - {from: deploy, to: ship}`,
      // The continue option named, the stop option by the default edge.
      `  - {from: deploy, to: stopped}\n  - {from: deploy, to: ship, when: "choice=='go'"}`,
    ]) {
      const { result, gate } = check(workflow(MARKED, edges));
      expect(result.errors, edges).toEqual([]);
      expect(gate, edges).toEqual({
        ok: true,
        gate: { shape: "continue-or-stop", stepName: "deploy", continueOptionId: "go", stopOptionId: "halt" },
      });
    }
  });

  it("takes the effects from the edges, never from the option order, ids or labels", () => {
    const gate = `{type: gate, phone: continue-or-stop, question: "Roll back?", options: [{id: approve, label: "Stop everything"}, {id: reject, label: "Keep going"}]}`;
    const edges = `  - {from: deploy, to: stopped, when: "choice == 'approve'"}\n  - {from: deploy, to: ship, when: "choice == 'reject'"}`;
    const { result, gate: found } = check(workflow(gate, edges));
    expect(result.errors).toEqual([]);
    expect(found).toMatchObject({ ok: true, gate: { continueOptionId: "reject", stopOptionId: "approve" } });
  });

  it("an end with outcome success continues: the run finishes past the gate", () => {
    const edges = `  - {from: deploy, to: done, when: "choice == 'go'"}\n  - {from: deploy, to: stopped, when: "choice == 'halt'"}`;
    expect(check(workflow(MARKED, edges)).gate).toMatchObject({ ok: true, gate: { continueOptionId: "go" } });
  });

  it("leaves an unmarked gate alone", () => {
    const edges = `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: ship, when: "choice == 'halt'"}`;
    const { result, gate } = check(workflow(`{type: gate, question: "Ship it?", options: [go, halt]}`, edges));
    expect(result.errors).toEqual([]);
    expect(gate).toBeUndefined();
  });

  it.each([
    [
      "both options continue",
      MARKED,
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: ship, when: "choice == 'halt'"}`,
      /one option whose edge goes to an end node/,
    ],
    [
      "both options stop",
      MARKED,
      `  - {from: deploy, to: stopped, when: "choice == 'go'"}\n  - {from: deploy, to: failed, when: "choice == 'halt'"}`,
      /one option whose edge goes to an end node/,
    ],
    [
      "the stop goes to a successful end",
      MARKED,
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: done, when: "choice == 'halt'"}`,
      /one option whose edge goes to an end node/,
    ],
    [
      "three options",
      `{type: gate, phone: continue-or-stop, question: q, options: [go, halt, later]}`,
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: stopped}`,
      /exactly two options/,
    ],
    [
      "the default approve / reject with no edges for them",
      `{type: gate, phone: continue-or-stop, question: q}`,
      `  - {from: deploy, to: ship}`,
      /exactly two outgoing edges/,
    ],
    [
      "a condition that is not a plain choice",
      MARKED,
      `  - {from: deploy, to: ship, when: "choice == 'go' || vars.force"}\n  - {from: deploy, to: stopped}`,
      /exactly "choice == '<id>'"/,
    ],
    [
      "an edge for an option the gate does not offer",
      MARKED,
      `  - {from: deploy, to: ship, when: "choice == 'yes'"}\n  - {from: deploy, to: stopped}`,
      /'yes', which is not an option/,
    ],
    [
      "a third edge",
      MARKED,
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: stopped, when: "choice == 'halt'"}\n  - {from: deploy, to: done}`,
      /exactly two outgoing edges/,
    ],
    [
      "two edges for one option",
      MARKED,
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: stopped, when: "choice == 'go'"}`,
      /two edges select option 'go'/,
    ],
    [
      "another marker",
      `{type: gate, phone: approve, question: q, options: [go, halt]}`,
      `  - {from: deploy, to: ship, when: "choice == 'go'"}\n  - {from: deploy, to: stopped, when: "choice == 'halt'"}`,
      /phone must be 'continue-or-stop'/,
    ],
  ])("refuses a marked gate when %s", (_what, gate, edges, message) => {
    const { result, gate: found } = check(workflow(gate, edges));
    expect(result.ok).toBe(false);
    const errors = phoneErrors(result);
    expect(errors.length).toBeGreaterThan(0);
    expect(errors.map((e) => e.message).join("\n")).toMatch(message);
    expect(found).toMatchObject({ ok: false });
  });

  it("refuses a step name longer than a phone shows", () => {
    const id = "d".repeat(PHONE_GATE_STEP_NAME_MAX + 1);
    const yaml = workflow(
      `{type: set, vars: {}}`,
      `  - {from: deploy, to: ${id}}\n  - {from: ${id}, to: ship, when: "choice == 'go'"}\n  - {from: ${id}, to: stopped, when: "choice == 'halt'"}`,
      `  ${id}: ${MARKED}\n`,
    );
    const { result, gate } = check(yaml, id);
    expect(result.errors.map((e) => e.message).join("\n")).toMatch(/at most 80 characters/);
    expect(gate).toMatchObject({ ok: false });
  });

  it("checks a marked gate inside a loop body too", () => {
    const yaml = `id: nested
name: nested
version: "1"
start: start
nodes:
  start: {type: start}
  each:
    type: loop
    mode: while
    condition: "false"
    body:
      graph:
        start: s
        nodes:
          s: {type: start}
          deploy: ${MARKED}
          e: {type: end}
        edges: [{from: s, to: deploy}, {from: deploy, to: e, when: "choice == 'go'"}, {from: deploy, to: e, when: "choice == 'halt'"}]
  done: {type: end}
edges: [{from: start, to: each}, {from: each, to: done}]
`;
    const result = validateWorkflow(parseWorkflow(yaml));
    expect(result.errors.some((e) => e.path.endsWith(".nodes.deploy.phone"))).toBe(true);
  });
});
