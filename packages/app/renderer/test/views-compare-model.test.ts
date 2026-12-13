/**
 * Compare, as arithmetic (#1972): which nodes two revisions add, remove and change, by id, with
 * the changed props named. The acceptance line is the first test: between two fixture
 * revisions, exactly the nodes that differ are named.
 */
import { describe, expect, it } from "vitest";
import { validateUiSpec, type UiViewSpec } from "@orrery/protocol";
import { compareSpecs, marksFor } from "../src/views/compare-model.js";
import { commentedSpecs, specFixture } from "./fixtures-views.js";

type Json = Record<string, unknown>;

function read(spec: unknown): UiViewSpec {
  const reading = validateUiSpec(spec, { newerMinor: "placeholder" });
  if (!reading.ok) throw new Error(`the spec does not read: ${JSON.stringify(reading.issues)}`);
  return reading.spec;
}

const minimal = (root: Json, data: Json = {}, title = "A view"): UiViewSpec =>
  read({ spec: { major: 1, minor: 0 }, title, data, root });

const note = (id: string, text = "Words."): Json => ({ id, kind: "note", text });
const stack = (id: string, children: Json[]): Json => ({ id, kind: "stack", children });
const ids = (nodes: readonly { id: string }[]): string[] => nodes.map((node) => node.id);

describe("compareSpecs", () => {
  it("names exactly the nodes that differ between two fixture revisions", () => {
    const { first, second, third } = commentedSpecs();

    const later = compareSpecs(read(second), read(third));
    expect(ids(later.added)).toEqual(["failed-stat"]);
    expect(later.added[0]).toMatchObject({ word: "figure", label: "Failed today" });
    expect(later.removed).toEqual([]);
    expect(later.changed.map((change) => [change.node.id, change.props, change.moved])).toEqual([
      ["active-table", ["columns"], false],
    ]);
    expect(later.bindings).toEqual({ added: [], removed: [], changed: [] });
    expect(later.view).toEqual([]);
    expect(later.same).toBe(false);

    const earlier = compareSpecs(read(first), read(second));
    expect(ids(earlier.removed)).toEqual(["queue-chart"]);
    expect(earlier.added).toEqual([]);
    expect(earlier.changed).toEqual([]);
  });

  it("says two specs that read the same are the same, whatever order their keys are written in", () => {
    const spec = specFixture("valid/active-work.json");
    const reordered = JSON.parse(JSON.stringify(spec)) as Json;
    const root = reordered["root"] as Json;
    reordered["root"] = { children: root["children"], kind: root["kind"], id: root["id"] };
    const diff = compareSpecs(read(spec), read(reordered));
    expect(diff.same).toBe(true);
    expect(marksFor(diff, "before").size + marksFor(diff, "after").size).toBe(0);
  });

  it("names each prop that differs, a prop that came and one that went", () => {
    const before = minimal(
      stack("root", [
        { id: "s", kind: "section", title: "Before", children: [note("n", "One.")] },
        { id: "c", kind: "status-counts", label: "Runs", data: "week" },
      ]),
      { week: { source: "runs.countByStatus" } },
    );
    const after = minimal(
      stack("root", [
        { id: "s", kind: "section", title: "After", children: [note("n", "Two.")] },
        { id: "c", kind: "status-counts", data: "week" },
      ]),
      { week: { source: "runs.countByStatus" } },
    );
    const diff = compareSpecs(before, after);
    expect(diff.changed.map((change) => [change.node.id, change.props])).toEqual([
      ["s", ["title"]],
      ["n", ["text"]],
      ["c", ["label"]],
    ]);
    // A parent whose child changed is not itself changed.
    expect(ids(diff.changed.map((change) => change.node))).not.toContain("root");
  });

  it("names a change of kind under the same id as a change, with the kind first among its props", () => {
    const before = minimal(stack("root", [{ id: "a", kind: "section", title: "Notes", children: [note("n")] }]));
    const after = minimal(stack("root", [{ id: "a", kind: "stack", children: [note("n")] }]));
    const [change] = compareSpecs(before, after).changed;
    expect(change?.node).toMatchObject({ id: "a", word: "stack" });
    expect([...(change?.props ?? [])].sort()).toEqual(["kind", "title"]);
  });

  it("does not call a parent changed because a child came or went", () => {
    const before = minimal(stack("root", [note("a"), note("b")]));
    const after = minimal(stack("root", [note("a"), note("c")]));
    const diff = compareSpecs(before, after);
    expect(ids(diff.added)).toEqual(["c"]);
    expect(ids(diff.removed)).toEqual(["b"]);
    expect(diff.changed).toEqual([]);
  });

  it("says a node moved when its place among the siblings both share changed, and only that node", () => {
    const before = minimal(stack("root", [note("a"), note("b"), note("c"), note("d")]));
    const after = minimal(stack("root", [note("d"), note("a"), note("b"), note("c")]));
    const diff = compareSpecs(before, after);
    expect(diff.changed.map((change) => [change.node.id, change.props, change.moved])).toEqual([["d", [], true]]);
    expect([...marksFor(diff, "after")]).toEqual([["d", "moved"]]);
  });

  it("says a node moved when it sits under another parent, with any prop that also differs", () => {
    const before = minimal(stack("root", [stack("left", [note("n", "One.")]), stack("right", [note("m")])]));
    const after = minimal(stack("root", [stack("left", [note("x")]), stack("right", [note("m"), note("n", "Two.")])]));
    const diff = compareSpecs(before, after);
    expect(diff.changed.map((change) => [change.node.id, change.props, change.moved])).toEqual([["n", ["text"], true]]);
    expect(ids(diff.added)).toEqual(["x"]);
    expect(marksFor(diff, "after").get("n")).toBe("changed");
  });

  it("names bindings that were added, removed or changed, and the view's own title", () => {
    const table = (data: string): Json => ({
      id: "t",
      kind: "table",
      data,
      columns: [{ field: "run", label: "Run" }],
    });
    const before = minimal(
      stack("root", [table("active"), { id: "c", kind: "status-counts", data: "week" }]),
      { active: { source: "runs.list", limit: 10 }, week: { source: "runs.countByStatus" } },
      "Before",
    );
    const after = minimal(
      stack("root", [table("active"), { id: "l", kind: "status-counts", data: "month" }]),
      {
        active: { source: "runs.list", params: { roots: true }, limit: 20 },
        month: { source: "runs.countByStatus", params: { createdWithin: "P30D" } },
      },
      "After",
    );
    const diff = compareSpecs(before, after);
    expect(diff.view).toEqual(["title"]);
    expect(diff.bindings.added).toEqual(["month"]);
    expect(diff.bindings.removed).toEqual(["week"]);
    expect(diff.bindings.changed).toEqual([{ id: "active", props: ["params", "limit"] }]);
    // The table reads the same binding id and has no prop of its own that differs.
    expect(ids(diff.changed.map((change) => change.node))).toEqual([]);
    expect(diff.same).toBe(false);
  });

  it("compares a block from a newer catalog by the kind it named, and nothing else of it", () => {
    const newer = (of: string): UiViewSpec =>
      read({
        spec: { major: 1, minor: 99 },
        title: "Newer",
        data: {},
        root: stack("root", [{ id: "h", kind: of, anything: [1, 2, 3] }]),
      });
    expect(compareSpecs(newer("heatmap"), newer("heatmap")).same).toBe(true);
    const diff = compareSpecs(newer("heatmap"), newer("sparkline"));
    expect(diff.changed.map((change) => [change.node.word, change.props])).toEqual([["block", ["of"]]]);
  });
});

describe("marksFor", () => {
  it("marks the removed on the earlier side, the added on the later, and the changed on both", () => {
    const { second, third } = commentedSpecs();
    const diff = compareSpecs(read(second), read(third));
    expect([...marksFor(diff, "before")]).toEqual([["active-table", "changed"]]);
    expect([...marksFor(diff, "after")]).toEqual([
      ["failed-stat", "added"],
      ["active-table", "changed"],
    ]);
    const back = compareSpecs(read(third), read(second));
    expect(marksFor(back, "before").get("failed-stat")).toBe("removed");
  });
});
