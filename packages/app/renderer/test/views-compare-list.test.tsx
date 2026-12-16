// @vitest-environment happy-dom
/**
 * Compare's list, drawn (#1972): every kind of difference `compare-model.ts` finds has a line,
 * a node is named by its kind's word, its label and its id, and a changed prop or binding key
 * is set as machine text. Drawn to markup: the list is words, and has no state.
 */
import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import type { NodeInfo } from "../src/agent-ui/outline.js";
import { DiffList } from "../src/views/compare.js";
import type { SpecDiff } from "../src/views/compare-model.js";

const node = (id: string, word: string, label?: string): NodeInfo => ({
  id,
  kind: undefined,
  word,
  ...(label === undefined ? {} : { label }),
  depth: 2,
});

/** The list as lines of text, white space made plain: one per heading, summary and difference. */
function lines(diff: SpecDiff): string[] {
  const host = document.createElement("div");
  host.innerHTML = renderToStaticMarkup(<DiffList diff={diff} />);
  return [...host.querySelectorAll("p, h3, li")].map((line) => (line.textContent ?? "").replace(/\s+/g, " ").trim());
}

const NOTHING: SpecDiff = {
  added: [],
  removed: [],
  changed: [],
  bindings: { added: [], removed: [], changed: [] },
  view: [],
  same: true,
};

describe("DiffList", () => {
  it("says two revisions that describe the same view are the same", () => {
    expect(lines(NOTHING)).toEqual(["The two revisions describe the same view: no block, binding or title differs."]);
  });

  it("has a line for every difference, in groups, with what changed named", () => {
    const diff: SpecDiff = {
      added: [node("failed-stat", "figure", "Failed today")],
      removed: [node("queue-chart", "bar list")],
      changed: [
        { node: node("active-table", "table"), props: ["columns", "empty"], moved: false },
        { node: node("in-flight", "section", "In flight"), props: ["title"], moved: true },
        { node: node("failed-note", "note"), props: [], moved: true },
      ],
      bindings: { added: ["month"], removed: ["week"], changed: [{ id: "active", props: ["params", "limit"] }] },
      view: ["title", "summary"],
      same: false,
    };
    expect(lines(diff)).toEqual([
      "1 block added · 1 removed · 3 changed · 3 bindings differ",
      "The view",
      "title, summary changed",
      "Added",
      "figure Failed today failed-stat",
      "Removed",
      "bar list queue-chart",
      "Changed",
      "table active-table: columns, empty",
      "section In flight in-flight: title, and moved",
      "note failed-note: moved",
      "Data",
      "binding month added",
      "binding week removed",
      "binding active: params, limit",
    ]);
  });

  it("sets ids, props and binding keys as machine text, and a label as prose", () => {
    const host = document.createElement("div");
    host.innerHTML = renderToStaticMarkup(
      <DiffList
        diff={{
          ...NOTHING,
          same: false,
          changed: [{ node: node("in-flight", "section", "In flight"), props: ["title"], moved: false }],
        }}
      />,
    );
    expect([...host.querySelectorAll(".orrery-mono")].map((mono) => mono.textContent)).toEqual(["in-flight", "title"]);
    expect(host.querySelector(".orrery-views__diff-label")?.textContent).toBe("In flight");
    expect(host.querySelector(".orrery-views__diff-label")?.classList.contains("orrery-mono")).toBe(false);
  });
});
