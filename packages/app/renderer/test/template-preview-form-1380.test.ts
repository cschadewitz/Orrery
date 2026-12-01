/** The preview form (#1380): fields from what a template reads, and the fixtures they make. */
import { describe, expect, it } from "vitest";
import { key, previewBodies, previewFields, previewFixtures } from "../src/template-authoring/preview-form.js";

const body = `---
id: sdlc/review
requires: [spec]
---
{{!-- a comment {{ ignored }} --}}
Review {{ artifacts.spec.content }} against {{artifacts.implementation.content}}.
Title: {{ workItem.title }} ({{ default(workItem.slug, "none") }})
{{#if vars.reviewRound > 1}}Again.{{else}}First.{{/if}}
{{#each workItem.acceptanceCriteria as criterion, i}}
- {{ i }}: {{ criterion.text }} {{ "a.b literal" }}
{{/each}}
{{> rules }}
{{ task }} {{ true }}
`;

describe("previewFields", () => {
  it("asks for each artifact, then each value the template reads, and a list for what a loop walks", () => {
    expect(previewFields(body, ["spec"])).toEqual([
      { kind: "artifact", path: "spec" },
      { kind: "artifact", path: "implementation" },
      { kind: "value", path: "workItem.title" },
      { kind: "value", path: "workItem.slug" },
      { kind: "value", path: "vars.reviewRound" },
      { kind: "list", path: "workItem.acceptanceCriteria" },
      { kind: "value", path: "task" },
    ]);
  });

  it("asks for nothing in a template that reads no context", () => {
    expect(previewFields("Plain text, no tags.")).toEqual([]);
  });
});

describe("previewFixtures", () => {
  it("nests values by path, splits lists by line and keeps artifact bodies whole", () => {
    const fields = previewFields(body, ["spec"]);
    const answers = Object.fromEntries(fields.map((field) => [key(field), ""]));
    answers["artifact:spec"] = "The spec\nbody";
    answers["value:workItem.title"] = "Fix login";
    answers["list:workItem.acceptanceCriteria"] = "Works\n\n  Is tested  \n";
    answers["value:task"] = "Synthetic task";
    expect(previewFixtures(fields, answers)).toEqual({
      artifacts: { spec: "The spec\nbody", implementation: "" },
      values: {
        workItem: { title: "Fix login", slug: "", acceptanceCriteria: ["Works", "Is tested"] },
        vars: { reviewRound: "" },
        task: "Synthetic task",
      },
    });
  });

  it("reads the partials a template includes, once each, by exact ID", () => {
    const partials: Record<string, string> = {
      "partials/context": "{{ workItem.title }} {{> partials/footer }}",
      "partials/footer": "{{ marker }} {{> partials/context }}",
    };
    const bodies = previewBodies("{{ task }} {{> partials/context }} {{> partials/missing }}", (id) => partials[id]);
    expect(bodies).toHaveLength(3);
    expect(previewFields(bodies).map((field) => field.path)).toEqual(["task", "workItem.title", "marker"]);
  });
});
