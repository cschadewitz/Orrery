/** The operator tool registry's own invariants; the published MCP bytes are pinned in integrations. */
import { describe, expect, it } from "vitest";
import {
  OPERATOR_OPERATIONS,
  OPERATOR_TOOL_APPROVALS,
  OPERATOR_TOOL_AUDIENCES,
  OPERATOR_TOOL_EFFECTS,
  OPERATOR_TOOLS,
  OperatorCollectionSchema,
  OperatorMutationContracts,
  LinkedDaemonsResultSchema,
  linkedDaemonsOf,
  operatorToolsWith,
  toolCollection,
  toolCollections,
  untargetedOperation,
  type OperatorOperation,
  type OperatorToolDefinition,
} from "@orrery/protocol";

const target = {
  workspaceId: "40000000-0000-4000-8000-000000000001",
  instanceId: "40000000-0000-4000-8000-000000000002",
};
const DRAFT_TOOLS = [
  "create_workflow_draft",
  "open_workflow_draft",
  "edit_workflow_draft",
  "review_workflow_draft",
  "dry_run_workflow_draft",
  "discard_workflow_draft",
];
const byName = (tools: readonly OperatorToolDefinition[], name: string) => tools.find((t) => t.name === name)!;

describe("operator tool registry", () => {
  it("names every tool once and calls the daemon method of its operation", () => {
    expect(new Set(OPERATOR_TOOLS.map((t) => t.name)).size).toBe(OPERATOR_TOOLS.length);
    for (const tool of OPERATOR_TOOLS) {
      expect(tool.method).toBe(OPERATOR_OPERATIONS[tool.operation].method);
      expect(tool.output).toBe(OPERATOR_OPERATIONS[tool.operation].output);
    }
  });

  it("gives each page collection one tool whose arguments cannot name another collection", () => {
    const pages = OPERATOR_TOOLS.filter((t) => t.operation === "page");
    expect(pages.flatMap((t) => toolCollections(t)).sort()).toEqual([...OperatorCollectionSchema.options].sort());
    for (const tool of pages) {
      expect(Object.keys((tool.input as unknown as { shape: object }).shape)).not.toContain("collection");
    }
    for (const tool of OPERATOR_TOOLS.filter((t) => t.operation !== "page")) {
      expect(tool.collection).toBeUndefined();
      expect(tool.input).toBe(OPERATOR_OPERATIONS[tool.operation].input);
    }
  });

  it("uses only declared metadata values, and tools sharing an operation share its effect", () => {
    const effects = new Map<string, string>();
    for (const tool of OPERATOR_TOOLS) {
      expect(OPERATOR_TOOL_EFFECTS).toContain(tool.effect);
      expect(OPERATOR_TOOL_APPROVALS).toContain(tool.approval);
      expect(OPERATOR_TOOL_AUDIENCES).toContain(tool.audience);
      expect(effects.get(tool.operation) ?? tool.effect).toBe(tool.effect);
      effects.set(tool.operation, tool.effect);
    }
  });

  it("pins each tool's approval: reads auto, answers and revisions ask-always, other writes ask", () => {
    // #1875 decision 2 / ADR 0014: every answer always asks and a mandate never covers it.
    // continue_run can carry an exact durable answer in the same intent, so it always asks too.
    const askAlways = ["continue_run", "respond_to_approval", "revise_input"];
    const ask = [
      "cancel_run",
      "create_workflow_draft",
      "discard_workflow_draft",
      "dry_run_workflow_draft",
      "edit_workflow_draft",
      "open_workflow_draft",
      "reconcile_admission",
      "reconcile_continuation",
      "review_workflow_draft",
      "start_workflow",
      "submit_request",
    ];
    const byApproval = (approval: string) =>
      OPERATOR_TOOLS.filter((t) => t.approval === approval)
        .map((t) => t.name)
        .sort();
    expect(byApproval("ask-always")).toEqual(askAlways);
    expect(byApproval("ask")).toEqual(ask);
    expect(byApproval("auto")).toEqual(
      OPERATOR_TOOLS.filter((t) => t.effect === "read")
        .map((t) => t.name)
        .sort(),
    );
  });

  it("publishes, with every flag off, the tools and arguments it published before the coordinator flag", () => {
    const off = operatorToolsWith(() => false);
    expect(off.map((t) => t.name)).not.toEqual(
      expect.arrayContaining(["list_daemons", "list_agents", "get_plan", "get_schedule", "get_workflow_draft"]),
    );
    expect(off.some((t) => t.flag)).toBe(false);
    const runs = byName(off, "list_runs");
    expect(Object.keys((runs.input as unknown as { shape: object }).shape)).not.toContain("status");
    for (const tool of off.filter((t) => t.operation === "page"))
      for (const key of ["status", "planId", "itemId"])
        expect(Object.keys((tool.input as unknown as { shape: object }).shape)).not.toContain(key);
  });

  it("adds the coordinator's reads under its flag, each a read whose approval is auto (#1882)", () => {
    const on = operatorToolsWith((flag) => flag === "coordinator");
    const added = [
      "list_daemons",
      "list_agents",
      "get_plan",
      "get_schedule",
      "get_workflow_draft",
      "get_dry_run_report",
    ];
    for (const name of added) {
      const tool = byName(on, name);
      expect(tool).toMatchObject({ effect: "read", approval: "auto", audience: "all", flag: "coordinator" });
    }
    expect(on.length).toBe(OPERATOR_TOOLS.length);
    expect(byName(on, "list_runs").input.safeParse({ target, status: ["running", "waiting"] }).success).toBe(true);
    expect(byName(on, "list_runs").input.safeParse({ target, status: ["done"] }).success).toBe(false);
    // Only the tools that use a 2.84 filter take it.
    expect(byName(on, "list_steps").input.safeParse({ target, runId: "r", status: ["running"] }).success).toBe(false);
    expect(byName(on, "get_schedule").input.safeParse({ target }).success).toBe(false);
    expect(byName(on, "get_schedule").input.safeParse({ target, planId: "p", itemId: "auth-api" }).success).toBe(true);
    expect(byName(on, "list_agents").input.safeParse({ target, runId: "r" }).success).toBe(false);
  });

  it("reads a plan's items through get_plan only when the call names the plan", () => {
    const getPlan = byName(OPERATOR_TOOLS, "get_plan");
    expect(toolCollections(getPlan)).toEqual(["plans", "planItems"]);
    expect(toolCollection(getPlan, { target })).toBe("plans");
    expect(toolCollection(getPlan, { target, planId: "sso" })).toBe("planItems");
    expect(toolCollection(byName(OPERATOR_TOOLS, "list_runs"), { target, planId: "sso" })).toBe("runs");
  });

  it("takes a target on every tool but discovery's, and drops it only for methods that take none", () => {
    for (const tool of OPERATOR_TOOLS) {
      const keys = Object.keys((tool.input as unknown as { shape: object }).shape);
      if (tool.operation === "discover" || tool.operation === "daemons") expect(keys).not.toContain("target");
      else expect(keys).toContain("target");
    }
    const untargeted = (Object.keys(OPERATOR_OPERATIONS) as OperatorOperation[]).filter(untargetedOperation);
    expect(untargeted.sort()).toEqual([
      "createWorkflowDraft",
      "discardWorkflowDraft",
      "dryRunReport",
      "dryRunWorkflowDraft",
      "editWorkflowDraft",
      "openWorkflowDraft",
      "reviewWorkflowDraft",
      "workflowDraft",
    ]);
  });

  it("lists this daemon alone as the linked daemons, from its discovery", () => {
    const result = linkedDaemonsOf({
      target,
      protocol: { major: 2, minor: 85 },
      orreryVersion: "0.10.0",
      asOf: "2026-12-10T00:00:00.000Z",
    });
    expect(LinkedDaemonsResultSchema.parse(result)).toEqual({
      daemons: [
        {
          id: "here",
          link: "here",
          target,
          reachable: true,
          lastHeardAt: "2026-12-10T00:00:00.000Z",
          protocol: { major: 2, minor: 85 },
          orreryVersion: "0.10.0",
        },
      ],
      asOf: "2026-12-10T00:00:00.000Z",
    });
  });

  it("offers every tool to every audience but the coordinator's draft tools; peer tools are reserved", () => {
    expect(
      OPERATOR_TOOLS.filter((t) => t.audience !== "all")
        .map((t) => [t.name, t.audience])
        .sort(),
    ).toEqual(DRAFT_TOOLS.map((name) => [name, "coordinator"]).sort());
  });

  it("authors workflow drafts through the coordinator under its flag, with one approval per draft (#1891)", () => {
    const tools = DRAFT_TOOLS.map((name) => byName(OPERATOR_TOOLS, name));
    for (const tool of tools)
      expect(tool).toMatchObject({ effect: "mutate", approval: "ask", audience: "coordinator", flag: "coordinator" });
    expect(Object.fromEntries(tools.map((t) => [t.name, t.draftApproval]))).toEqual({
      create_workflow_draft: "grants",
      open_workflow_draft: "grants",
      edit_workflow_draft: "covered",
      review_workflow_draft: "covered",
      dry_run_workflow_draft: "covered",
      discard_workflow_draft: undefined,
    });
    expect(Object.fromEntries(tools.map((t) => [t.name, t.method]))).toEqual({
      create_workflow_draft: "workflowDrafts.create",
      open_workflow_draft: "workflowDrafts.open",
      edit_workflow_draft: "workflowDrafts.apply",
      review_workflow_draft: "workflowDrafts.review",
      dry_run_workflow_draft: "workflowDrafts.dryRun",
      discard_workflow_draft: "workflowDrafts.discard",
    });
    // Nothing publishes, deletes, renames, undoes or redoes.
    const methods = OPERATOR_TOOLS.map((t) => t.method);
    for (const method of [
      "workflowDrafts.publish",
      "workflowDrafts.deleteWorkflow",
      "workflowDrafts.renameWorkflow",
      "workflowDrafts.undo",
      "workflowDrafts.redo",
    ])
      expect(methods).not.toContain(method);
    expect(operatorToolsWith(() => false).map((t) => t.name)).not.toEqual(expect.arrayContaining([DRAFT_TOOLS[0]]));
    // An edit is 1 to 200 semantic operations, at the revision it was made against.
    const edit = byName(OPERATOR_TOOLS, "edit_workflow_draft").input;
    const op = { op: "setStart", id: "s" };
    expect(edit.safeParse({ target, workflowId: "w", expectedRevision: 0, ops: [op] }).success).toBe(true);
    expect(edit.safeParse({ target, workflowId: "w", expectedRevision: 0, ops: [] }).success).toBe(false);
    expect(edit.safeParse({ target, workflowId: "w", expectedRevision: 0, ops: Array(201).fill(op) }).success).toBe(
      false,
    );
    expect(edit.safeParse({ target, workflowId: "w", ops: [op] }).success).toBe(false);
    // The parsed copies of the YAML and the rendered prompts are not part of what a tool answers.
    const view = byName(OPERATOR_TOOLS, "open_workflow_draft").output as unknown as { shape: Record<string, unknown> };
    expect(Object.keys(view.shape)).not.toContain("document");
    const dryRun = byName(OPERATOR_TOOLS, "dry_run_workflow_draft").output as unknown as {
      shape: Record<string, unknown>;
    };
    expect(Object.keys(dryRun.shape)).toEqual(expect.arrayContaining(["runId", "run", "report"]));
    expect(Object.keys(dryRun.shape)).not.toContain("simulatedPrompts");
  });

  it("freezes the registry and its entries, which several hosts in one process share", () => {
    expect(Object.isFrozen(OPERATOR_TOOLS)).toBe(true);
    for (const tool of OPERATOR_TOOLS) expect(Object.isFrozen(tool)).toBe(true);
  });

  it("treats exactly the audited mutation aliases and their writes as the non-reads every audience sees", () => {
    const audited = new Set(Object.keys(OperatorMutationContracts));
    const shared = OPERATOR_TOOLS.filter((t) => t.audience === "all");
    for (const tool of shared) {
      if (tool.effect !== "read") expect(audited.has(tool.method)).toBe(true);
    }
    expect(
      shared
        .filter((t) => t.effect !== "read")
        .map((t) => t.name)
        .sort(),
    ).toEqual(
      [
        "cancel_run",
        "continue_run",
        "reconcile_admission",
        "reconcile_continuation",
        "respond_to_approval",
        "revise_input",
        "start_workflow",
        "submit_request",
      ].sort(),
    );
  });
});
