/** Insert variable opened from a step (#1380): that step's own inputs, variables and outputs. */
import { describe, expect, it } from "vitest";
import { promptsUrl, resolveRoute } from "../src/route-table.js";
import { fromDocument, fromView, stepVariables } from "../src/template-authoring/step-variables.js";
import { templateVariables } from "../src/template-authoring/variables.js";

const document = {
  id: "build",
  vars: { reviewRound: 1 },
  inputs: { goal: "What to build" },
  inputSchema: { fields: { budget: { type: "number" }, token: { type: "secret" } } },
  nodes: {
    start: { type: "start" },
    plan: {
      type: "agent",
      produces: [
        { kind: "spec", name: "spec", path: "spec.md" },
        { kind: "notes", path: "n.md" },
      ],
    },
    build: {
      type: "agent",
      template: "sdlc/build",
      inputs: [{ name: "spec" }, { kind: "design", as: "design" }, { kind: "x" }, { name: "not valid" }],
      vars: { strict: true },
      produces: [{ kind: "code", path: "src" }],
    },
    done: { type: "end" },
  },
};

const snippets = (nodeId: string) =>
  stepVariables(fromDocument(document), nodeId).map((v) => `${v.group}: ${v.snippet}`);

describe("stepVariables", () => {
  it("offers the step's inputs by alias, its variables, its outputs and other steps' artifacts", () => {
    expect(snippets("build")).toEqual([
      "Step input: {{ inputs.spec.content }}",
      "Step input: {{ inputs.design.content }}",
      "Step variable: {{ vars.strict }}",
      "Step variable: {{ vars.reviewRound }}",
      "Step variable: {{ vars.goal }}",
      "Step variable: {{ vars.budget }}",
      "Step output: {{#each deliverables as deliverable}}\n- {{ deliverable.kind }} at {{ deliverable.path }}\n{{/each}}",
      "Artifact: {{ artifacts.spec.content }}",
    ]);
  });

  it("leaves out secret launch inputs, unnamed artifacts and names a template cannot read", () => {
    const all = snippets("build").join("\n");
    expect(all).not.toContain("token");
    expect(all).not.toContain("notes");
    expect(all).not.toContain("not valid");
    expect(all).not.toContain("inputs.x");
  });

  it("offers nothing for a step it cannot find, and no outputs for a step that produces none", () => {
    expect(snippets("missing")).toEqual([]);
    expect(snippets("done").some((entry) => entry.startsWith("Step output"))).toBe(false);
  });

  it("reads a published view the same way as a draft", () => {
    const view = fromView({
      vars: document.vars,
      inputs: document.inputs,
      inputSchema: document.inputSchema,
      nodes: Object.entries(document.nodes).map(([id, { type, ...fields }]) => ({ id, type, fields })),
    });
    expect(stepVariables(view, "build")).toEqual(stepVariables(fromDocument(document), "build"));
  });

  it("bounds what a large workflow file can add", () => {
    const vars = Object.fromEntries(Array.from({ length: 1000 }, (_, i) => [`v${i}`, i]));
    const big = fromDocument({ vars, nodes: { a: { type: "agent" } } });
    expect(stepVariables(big, "a")).toHaveLength(200);
  });

  it("goes after the required artifacts and before the documented context, each entry once", () => {
    const step = stepVariables(fromDocument(document), "build");
    const merged = templateVariables({ id: "sdlc/build", requires: ["spec"] }, [], step);
    expect(merged[0]).toMatchObject({ group: "Required", snippet: "{{ artifacts.spec.content }}" });
    expect(merged[1]).toMatchObject({ group: "Step input" });
    expect(merged.filter((entry) => entry.snippet === "{{ artifacts.spec.content }}")).toHaveLength(1);
    expect(merged.findIndex((entry) => entry.group === "Work item")).toBeGreaterThan(
      merged.findIndex((entry) => entry.group === "Step output"),
    );
  });
});

describe("the route from a step", () => {
  it("carries the workflow and step, and drops ids that are not ids", () => {
    const url = promptsUrl("sdlc/build", { workflowId: "build", nodeId: "build" });
    expect(url).toBe("orrery://prompts/sdlc/build?workflow=build&step=build");
    expect(resolveRoute(url)).toEqual({
      kind: "prompts",
      surface: "workflows",
      templateId: "sdlc/build",
      fromStep: { workflowId: "build", nodeId: "build" },
    });
    expect(resolveRoute("orrery://prompts/sdlc/build?workflow=Bad!&step=build")).toEqual({
      kind: "prompts",
      surface: "workflows",
      templateId: "sdlc/build",
    });
    expect(resolveRoute("orrery://prompts?workflow=build&step=build")).toEqual({
      kind: "prompts",
      surface: "workflows",
    });
  });
});
