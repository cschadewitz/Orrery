/** "Insert variable" (#1380): what a prompt template can read, and where it goes in the source. */
import { describe, expect, it } from "vitest";
import type { TemplateAsset } from "../src/template-authoring/model.js";
import { insertAt, templateVariables } from "../src/template-authoring/variables.js";

const asset = (id: string, extra: Partial<TemplateAsset> = {}): TemplateAsset =>
  ({
    key: id,
    id,
    version: "1",
    revision: "r",
    requires: [],
    partials: [],
    usedBy: [],
    source: { state: "available", text: "" },
    ...extra,
  }) as TemplateAsset;

describe("templateVariables", () => {
  it("leads with the artifacts the template requires, then the documented context, then partials", () => {
    const review = asset("sdlc/review", { requires: ["spec", "implementation"], partials: ["rules"], usedBy: ["a:b"] });
    const rules = asset("rules");
    const other = asset("other", { usedBy: ["c:d"] });
    const variables = templateVariables(review, [review, rules, other]);
    expect(variables.slice(0, 2)).toEqual([
      { snippet: "{{ artifacts.spec.content }}", label: "The spec artifact", group: "Required" },
      { snippet: "{{ artifacts.implementation.content }}", label: "The implementation artifact", group: "Required" },
    ]);
    expect(variables.map((v) => v.snippet)).toEqual(
      expect.arrayContaining(["{{ workItem.title }}", "{{ request.body }}", "{{ workspace.branch }}"]),
    );
    // Partials only, by exact id - a template used by a step is not one.
    expect(variables.filter((v) => v.group === "Partial")).toEqual([
      { snippet: "{{> rules }}", label: "Include rules", group: "Partial" },
    ]);
  });

  it("never offers a partial to itself", () => {
    const rules = asset("rules");
    const user = asset("user", { partials: ["rules"], usedBy: ["a:b"] });
    expect(templateVariables(rules, [rules, user]).some((v) => v.group === "Partial")).toBe(false);
  });
});

describe("insertAt", () => {
  it("inserts at the cursor, or in place of the selection, and puts the cursor after", () => {
    expect(insertAt("Hello world", "{{ x }}", 6)).toEqual({ text: "Hello {{ x }}world", cursor: 13 });
    expect(insertAt("Hello world", "{{ x }}", 6, 11)).toEqual({ text: "Hello {{ x }}", cursor: 13 });
    expect(insertAt("abc", "!", 99)).toEqual({ text: "abc!", cursor: 4 });
  });
});
