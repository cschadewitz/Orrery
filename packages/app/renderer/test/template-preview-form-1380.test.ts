/** The preview form (#1380): fields from what a template reads, and the fixtures they make. */
import { describe, expect, it } from "vitest";
import {
  PREVIEW_SCAN_LIMITS,
  key,
  previewBodies,
  previewFields,
  previewFixtures,
} from "../src/template-authoring/preview-form.js";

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

  it("never reads or writes through a prototype (#1476 review)", () => {
    const template = [
      "{{ __proto__.polluted }}",
      "{{ constructor.prototype.polluted }}",
      "{{ toString.polluted }}",
      "{{ valueOf }}",
      "{{ artifacts.__proto__.content }}",
    ].join("\n");
    const fields = previewFields(template, ["__proto__", "constructor"]);
    expect(fields.map((field) => field.path)).toEqual(["toString.polluted", "valueOf"]);
    const answers = Object.fromEntries(fields.map((field) => [key(field), "x"]));
    const fixtures = previewFixtures(
      [...fields, { kind: "value", path: "__proto__.polluted" }, { kind: "artifact", path: "__proto__" }],
      answers,
    );
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(Object.getPrototypeOf(fixtures.values)).toBe(Object.prototype);
    expect(Object.getPrototypeOf(fixtures.artifacts)).toBe(Object.prototype);
    expect(fixtures.values).toEqual({ toString: { polluted: "x" }, valueOf: "x" });
    expect(fixtures.artifacts).toEqual({});
  });

  it("bounds the partials, text and fields it scans", () => {
    const siblings = Array.from({ length: 500 }, (_, i) => `{{> p${i} }}`).join("");
    const read: string[] = [];
    const bodies = previewBodies(siblings, (id) => {
      read.push(id);
      return `{{ ${id}.value }}`;
    });
    expect(bodies.length).toBeLessThanOrEqual(PREVIEW_SCAN_LIMITS.bodies);
    expect(read.length).toBeLessThan(PREVIEW_SCAN_LIMITS.bodies);
    const big = previewBodies("{{> big }}{{> other }}", () => "x".repeat(PREVIEW_SCAN_LIMITS.text));
    expect(big.reduce((total, text) => total + text.length, 0)).toBeLessThanOrEqual(PREVIEW_SCAN_LIMITS.text);
    const many = Array.from({ length: 5000 }, (_, i) => `{{ v${i}.a }}{{ v${i} }}`).join("");
    const started = performance.now();
    const fields = previewFields(many);
    expect(fields.length).toBeLessThanOrEqual(PREVIEW_SCAN_LIMITS.fields);
    expect(fields.every((field) => field.path.endsWith(".a"))).toBe(true);
    expect(previewFields("{{ a".repeat(20_000))).toEqual([]);
    expect(performance.now() - started).toBeLessThan(1000);
  });

  it("caps required artifacts and path depth and length (#1476 review)", () => {
    const requires = Array.from({ length: 1000 }, (_, i) => `a${i}`);
    expect(previewFields("{{ x }}", requires)).toHaveLength(PREVIEW_SCAN_LIMITS.fields);
    const deep = Array.from({ length: 5000 }, (_, i) => `p${i}`).join(".");
    const long = `v${"x".repeat(PREVIEW_SCAN_LIMITS.path)}`;
    expect(previewFields(`{{ ${deep} }}{{ ${long} }}{{ ok.a }}`).map((field) => field.path)).toEqual(["ok.a"]);
    const fixtures = previewFixtures(
      [
        { kind: "value", path: deep },
        { kind: "value", path: long },
        { kind: "artifact", path: long },
      ],
      {},
    );
    expect(fixtures).toEqual({ values: {}, artifacts: {} });
    const edge = Array.from({ length: PREVIEW_SCAN_LIMITS.depth }, (_, i) => `d${i}`).join(".");
    expect(previewFields(`{{ ${edge} }}`).map((field) => field.path)).toEqual([edge]);
    expect(() => JSON.stringify(previewFixtures(previewFields(`{{ ${edge} }}`), {}))).not.toThrow();
  });
});
