import { describe, expect, it } from "vitest";
import { validateUiSpec, type UiViewSpec } from "@orrery/protocol";
import { revisionTwoMisses } from "./coordinator-views-revision-check.js";

function view(opts: { columns: string[]; limit?: number; title?: string; source?: string }): UiViewSpec {
  const spec = {
    spec: { major: 1, minor: 0 },
    title: opts.title ?? "Runs",
    data: { runs: { source: opts.source ?? "runs.list", ...(opts.limit !== undefined ? { limit: opts.limit } : {}) } },
    root: {
      id: "root",
      kind: "stack",
      children: [
        {
          id: "runs-table",
          kind: "table",
          data: "runs",
          columns: opts.columns.map((field) => ({ field, label: field })),
        },
      ],
    },
  };
  const checked = validateUiSpec(spec);
  expect(checked.ok ? [] : checked.issues).toEqual([]);
  return spec as unknown as UiViewSpec;
}

describe("revision 2 of the live #1974 case", () => {
  it("passes with a durationMs column on a runs.list table limited to 10", () => {
    expect(revisionTwoMisses(view({ columns: ["run", "status", "durationMs"], limit: 10 }))).toEqual([]);
  });

  it("fails when durationMs appears only as text, not as a column", () => {
    expect(revisionTwoMisses(view({ columns: ["run", "status"], limit: 10, title: '"durationMs" runs' }))).toHaveLength(
      1,
    );
  });

  it("fails when the duration table shows more than 10 runs, or has no limit", () => {
    expect(revisionTwoMisses(view({ columns: ["durationMs"], limit: 20 }))).toHaveLength(1);
    expect(revisionTwoMisses(view({ columns: ["durationMs"] }))).toHaveLength(1);
  });

  it("fails when no table is bound to runs.list", () => {
    expect(revisionTwoMisses(view({ columns: ["run", "openedAt"], limit: 10, source: "inputs.list" }))).toEqual([
      "no table is bound to runs.list",
    ]);
  });
});
