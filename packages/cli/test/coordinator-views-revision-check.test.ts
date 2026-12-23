import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { validateUiSpec, type UiViewSpec } from "@orrery/protocol";
import { planRevision, revisionMisses } from "./coordinator-views-revision-check.js";

/** Revision 1 as claude-haiku-5-5 drew it in run 51160899460 (from the redacted recording). */
const DRAFT = JSON.parse(
  readFileSync(new URL("./fixtures/coordinator-views-1974-draft.json", import.meta.url), "utf8"),
) as UiViewSpec;

type Mutable = {
  data: Record<string, { source: string; limit?: number; params?: unknown }>;
  root: unknown;
};

function edit(change: (spec: Mutable) => void): UiViewSpec {
  const spec = structuredClone(DRAFT) as unknown as Mutable;
  change(spec);
  const checked = validateUiSpec(spec);
  expect(checked.ok ? [] : checked.issues).toEqual([]);
  return spec as unknown as UiViewSpec;
}

function table(spec: Mutable, id: string): { data: string; columns: { field: string }[] } {
  const walk = (node: any): any =>
    node.id === id ? node : (node.children ?? []).map(walk).find((n: unknown) => n !== undefined);
  return walk(spec.root);
}

describe("the live #1974 case's revision ask", () => {
  const plan = planRevision(DRAFT)!;

  it("asks the recorded draft for a change it can make", () => {
    expect(validateUiSpec(DRAFT).ok).toBe(true);
    expect(plan).toEqual({
      nodeId: "active-table",
      source: "runs.list",
      params: { status: ["running", "waiting", "blocked", "held"], roots: true },
      removeField: "workflowId",
      removeLabel: "Workflow",
      cap: 10,
      text: 'Remove the "Workflow" column from this table, and show at most 10 rows in it.',
    });
  });

  it("passes when the commented table drops the column and shows at most 10 rows", () => {
    const revised = edit((s) => {
      const t = table(s, "active-table");
      t.columns = t.columns.filter((c) => c.field !== "workflowId");
      s.data.active!.limit = 10;
    });
    expect(revisionMisses(plan, revised)).toEqual([]);
  });

  it("fails an unchanged draft", () => {
    expect(revisionMisses(plan, DRAFT)).toEqual([
      'table "active-table" still shows "workflowId"',
      'table "active-table" can show more than 10 rows',
    ]);
  });

  it("fails when only one of the two changes is made", () => {
    const capped = edit((s) => {
      s.data.active!.limit = 10;
    });
    expect(revisionMisses(plan, capped)).toEqual(['table "active-table" still shows "workflowId"']);
    const dropped = edit((s) => {
      const t = table(s, "active-table");
      t.columns = t.columns.filter((c) => c.field !== "workflowId");
    });
    expect(revisionMisses(plan, dropped)).toEqual(['table "active-table" can show more than 10 rows']);
  });

  it("fails when the commented table's filters change, even with both asked changes made", () => {
    const succeeded = edit((s) => {
      const t = table(s, "active-table");
      t.columns = t.columns.filter((c) => c.field !== "workflowId");
      s.data.active = { source: "runs.list", params: { status: ["succeeded"], roots: true }, limit: 10 };
    });
    expect(revisionMisses(plan, succeeded)).toEqual(['table "active-table" changed its filters']);
    const unfiltered = edit((s) => {
      const t = table(s, "active-table");
      t.columns = t.columns.filter((c) => c.field !== "workflowId");
      s.data.active = { source: "runs.list", limit: 10 };
    });
    expect(revisionMisses(plan, unfiltered)).toEqual(['table "active-table" changed its filters']);
    const reordered = edit((s) => {
      const t = table(s, "active-table");
      t.columns = t.columns.filter((c) => c.field !== "workflowId");
      s.data.active = {
        source: "runs.list",
        params: { roots: true, status: ["held", "blocked", "waiting", "running"] },
        limit: 10,
      };
    });
    expect(revisionMisses(plan, reordered), "the same filters in another order").toEqual([]);
  });

  it("fails when another table makes the change instead of the commented one", () => {
    const elsewhere = edit((s) => {
      s.data.waiting!.limit = 10;
      const t = table(s, "waiting-table");
      t.columns = t.columns.filter((c) => c.field !== "kind");
    });
    expect(revisionMisses(plan, elsewhere)).toHaveLength(2);
  });

  it("fails when the commented table is rebound to another source or removed", () => {
    const rebound = edit((s) => {
      const t = table(s, "active-table");
      t.data = "waiting";
      t.columns = [{ field: "run", label: "Run", as: "object" } as never];
      s.data.waiting!.limit = 5;
      delete s.data.active;
    });
    expect(revisionMisses(plan, rebound)).toEqual(['table "active-table" is no longer bound to runs.list']);
    const removed = edit((s) => {
      const root = s.root as { children: { id: string }[] };
      root.children = root.children.filter((c) => c.id !== "in-flight");
      delete s.data.active;
    });
    expect(revisionMisses(plan, removed)).toEqual(['table "active-table" is gone']);
  });

  it("halves a limit already at 10 or less, and asks nothing of a draft without a table", () => {
    const small = edit((s) => {
      s.data.active!.limit = 8;
    });
    expect(planRevision(small)).toMatchObject({ nodeId: "active-table", cap: 4 });
    const noTable = { ...DRAFT, root: { id: "root", kind: "stack", children: [] } } as unknown as UiViewSpec;
    expect(planRevision(noTable)).toBeUndefined();
  });
});
