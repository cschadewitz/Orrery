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

  it("reads a browser textarea's LF offsets against a CRLF source and keeps CRLF (#1473 review)", () => {
    const raw = "one\r\ntwo\r\nthree";
    const shown = "one\ntwo\nthree";
    // Offset 8 is before "three"; 4..7 selects "two".
    expect(insertAt(raw, "{{ x }}", 8, 8, shown)).toEqual({ text: "one\r\ntwo\r\n{{ x }}three", cursor: 15 });
    expect(insertAt(raw, "{{ x }}", 4, 7, shown)).toEqual({ text: "one\r\n{{ x }}\r\nthree", cursor: 11 });
    // A multi-line snippet takes the source's CRLF; the caret counts it as the textarea does.
    expect(insertAt(raw, "a\nb", 8, 8, shown)).toEqual({ text: "one\r\ntwo\r\na\r\nbthree", cursor: 11 });
    // A lone CR is one line break too.
    expect(insertAt("a\rb", "!", 2, 2, "a\nb")).toEqual({ text: "a\r!b", cursor: 3 });
    // A textarea that keeps CRLF: the same offsets as the source.
    expect(insertAt(raw, "a\nb", 10)).toEqual({ text: "one\r\ntwo\r\na\r\nbthree", cursor: 14 });
  });
});
