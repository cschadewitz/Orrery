import { describe, expect, it } from "vitest";
import { renamePartial, templateReferences } from "../src/index.js";

describe("renamePartial (#1606)", () => {
  it("renames exactly the partial tags that name the id, keeping every other byte", () => {
    const src = "A {{> base }} B {{>base}} {{> base/x}} {{ base }} {{!-- {{> base}} --}} {{#if x}}{{>  base  }}{{/if}}";
    const out = renamePartial(src, "base", "next");
    expect(out.count).toBe(3);
    expect(out.text).toBe(
      "A {{> next }} B {{>next}} {{> base/x}} {{ base }} {{!-- {{> base}} --}} {{#if x}}{{>  next  }}{{/if}}",
    );
    expect(templateReferences(out.text).sort()).toEqual(["base/x", "next"]);
  });
  it("leaves text without the partial alone", () => {
    expect(renamePartial("plain {{ value }}", "base", "next")).toEqual({ text: "plain {{ value }}", count: 0 });
  });
});
