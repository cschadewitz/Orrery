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
  UI_MANAGE_METHODS,
  UI_METHOD_GRANTS,
  UI_METHODS,
  UI_METHODS_WITHOUT_A_TOOL,
  UI_OWNER_ONLY_METHODS,
  UI_VIEWS_SAVE_METHOD,
  UiViewsSaveParamsSchema,
  uiProposalOffered,
  type OperatorToolDefinition,
} from "@orrery/protocol";

const target = {
  workspaceId: "40000000-0000-4000-8000-000000000001",
  instanceId: "40000000-0000-4000-8000-000000000002",
};
const byName = (tools: readonly OperatorToolDefinition[], name: string) => tools.find((t) => t.name === name)!;
const uiTools = OPERATOR_TOOLS.filter((tool) => tool.method.startsWith("ui."));
const named = (name: string): OperatorToolDefinition => OPERATOR_TOOLS.find((tool) => tool.name === name)!;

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
    // A view proposal (#1973) asks, and a mandate may cover it: it changes nothing a person sees.
    const ask = [
      "cancel_run",
      "propose_ui_view",
      "reconcile_admission",
      "reconcile_continuation",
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
      // The ui tools (#1973) call `ui.*` methods, which act on the caller's own views on the daemon
      // the host is connected to and take no target.
      const targetless = tool.operation === "discover" || tool.operation === "daemons" || uiTools.includes(tool);
      if (targetless) expect(keys).not.toContain("target");
      else expect(keys).toContain("target");
    }
    const untargeted = (Object.keys(OPERATOR_OPERATIONS) as OperatorOperation[]).filter(untargetedOperation);
    expect(untargeted.sort()).toEqual(["dryRunReport", "workflowDraft"]);
  });

  it("lists this daemon alone as the linked daemons, from its discovery", () => {
    const result = linkedDaemonsOf({
      target,
      protocol: { major: 2, minor: 84 },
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
          protocol: { major: 2, minor: 84 },
          orreryVersion: "0.10.0",
        },
      ],
      asOf: "2026-12-10T00:00:00.000Z",
    });
  });

  it("offers every existing tool to every audience; coordinator and peer tools are reserved", () => {
    expect(OPERATOR_TOOLS.every((t) => t.audience === "all")).toBe(true);
  });

  it("freezes the registry and its entries, which several hosts in one process share", () => {
    expect(Object.isFrozen(OPERATOR_TOOLS)).toBe(true);
    for (const tool of OPERATOR_TOOLS) expect(Object.isFrozen(tool)).toBe(true);
  });

  it("treats exactly the audited mutation aliases and their writes as non-reads", () => {
    // And the one ui write (#1973), which the daemon audits as a mutation under `ui.propose`.
    const audited = new Set([...Object.keys(OperatorMutationContracts), UI_VIEWS_SAVE_METHOD]);
    for (const tool of OPERATOR_TOOLS) {
      if (tool.effect !== "read") expect(audited.has(tool.method)).toBe(true);
    }
    expect(
      OPERATOR_TOOLS.filter((t) => t.effect !== "read")
        .map((t) => t.name)
        .sort(),
    ).toEqual(
      [
        "cancel_run",
        "continue_run",
        "propose_ui_view",
        "reconcile_admission",
        "reconcile_continuation",
        "respond_to_approval",
        "revise_input",
        "start_workflow",
        "submit_request",
      ].sort(),
    );
  });

  it("has no tool whose host adds params to the call: what a call is comes from its credential", () => {
    // A marker a host adds is a claim the daemon cannot check. No tool has one (ADR 0016).
    for (const tool of OPERATOR_TOOLS) expect(tool, tool.name).not.toHaveProperty("fixed");
  });
});

describe("the agent-designed UI tools (#1973)", () => {
  it("are four reads and one proposal, for every audience, after every tool that was there before", () => {
    expect(uiTools.map((tool) => [tool.name, tool.method, tool.effect, tool.approval, tool.audience])).toEqual([
      ["get_ui_catalog", "ui.catalog", "read", "auto", "all"],
      ["validate_ui_view", "ui.views.validate", "read", "auto", "all"],
      ["list_ui_views", "ui.views.list", "read", "auto", "all"],
      ["get_ui_view", "ui.views.get", "read", "auto", "all"],
      ["propose_ui_view", "ui.views.save", "mutate", "ask", "all"],
    ]);
    // Appended: no earlier tool moved, so a credential without ui grants is published the same list.
    expect(OPERATOR_TOOLS.slice(-uiTools.length)).toEqual(uiTools);
    expect(OPERATOR_TOOLS.slice(0, -uiTools.length).some((tool) => tool.method.startsWith("ui."))).toBe(false);
  });

  it("have no tool to keep, activate, pin, rename or delete a view, to comment, or to read a view's data", () => {
    const called = new Set(OPERATOR_TOOLS.map((tool) => tool.method));
    for (const method of UI_METHODS_WITHOUT_A_TOOL) expect(called.has(method), method).toBe(false);
    for (const absent of ["ui.views.activate", "ui.views.pin", "ui.views.unpin", "ui.views.rename", "ui.views.delete"])
      expect(UI_METHODS_WITHOUT_A_TOOL).toContain(absent);
    for (const absent of ["ui.feedback.add", "ui.feedback.resolve", "ui.data.query"])
      expect(UI_METHODS_WITHOUT_A_TOOL).toContain(absent);
    // Every ui method is decided one way or the other: a new one cannot become a tool by default.
    expect([...uiTools.map((tool) => tool.method), ...UI_METHODS_WITHOUT_A_TOOL].sort()).toEqual(
      [...UI_METHODS].sort(),
    );
    expect(
      OPERATOR_TOOLS.map((tool) => tool.name).filter((name) =>
        /activate|keep|pin|rename|delete|feedback|data/.test(name),
      ),
    ).toEqual([]);
  });

  it("offers a proposal only to a proposer: a caller that may save and may manage nothing", () => {
    const reads = ["ui.catalog", "ui.views.validate", "ui.views.list", "ui.views.get", "ui.feedback.list"];
    // A proposer's credential: `ui.read` and `ui.propose`.
    expect(uiProposalOffered([...reads, "ui.views.save"])).toBe(true);
    // The person's own credential: its save would be recorded as the person's, so no tool makes one.
    expect(uiProposalOffered([...UI_METHODS])).toBe(false);
    for (const method of UI_MANAGE_METHODS) {
      expect(UI_OWNER_ONLY_METHODS).toContain(method);
      expect(uiProposalOffered([...reads, "ui.views.save", method]), method).toBe(false);
    }
    expect([...UI_OWNER_ONLY_METHODS].sort()).toEqual([...UI_METHOD_GRANTS["ui.manage"]].sort());
    // A reader, and a read-only daemon, cannot save at all.
    expect(uiProposalOffered(reads)).toBe(false);
    expect(uiProposalOffered([])).toBe(false);
    // Holding the viewer's data grant alone is not the person's authority over views.
    expect(uiProposalOffered([...reads, "ui.views.save", "ui.data.query"])).toBe(true);
  });

  it("takes a proposal's arguments as a save's own: nothing names a surface, a route, a thread or an author", () => {
    const propose = named("propose_ui_view");
    const spec = {
      spec: { major: 1, minor: 0 },
      title: "A note",
      data: {},
      root: { id: "root", kind: "note", text: "Hi." },
    };
    expect(propose.input.safeParse({ spec }).success).toBe(true);
    expect(
      propose.input.safeParse({ spec, viewId: "view_01HZZZZZZZZZZZZZZZZZZZZZZZ", expectedRevision: 2 }).success,
    ).toBe(true);
    for (const forged of [
      { surface: "tool" },
      { surface: "person" },
      { via: { route: "coordinator", threadId: "thr_1" } },
      { threadId: "thr_1" },
      { author: { kind: "person", principal: "casey" } },
      { owner: "casey" },
      { activate: true },
      { pinned: true },
    ])
      expect(propose.input.safeParse({ spec, ...forged }).success, JSON.stringify(forged)).toBe(false);
    // The pairs `ui.views.save` itself insists on.
    expect(propose.input.safeParse({ spec, viewId: "view_01HZZZZZZZZZZZZZZZZZZZZZZZ" }).success).toBe(false);
    expect(propose.input.safeParse({ spec, addresses: ["vev_01HZZZZZZZZZZZZZZZZZZZZZZZ"] }).success).toBe(false);
    // What the host sends is the arguments and nothing more, and it is a save the daemon takes.
    expect(UiViewsSaveParamsSchema.safeParse({ spec }).success).toBe(true);
    for (const added of [{ surface: "tool" }, { via: { route: "mcp" } }, { via: { route: "coordinator" } }])
      expect(UiViewsSaveParamsSchema.safeParse({ spec, ...added }).success, JSON.stringify(added)).toBe(false);
  });

  it("tells a model that what it reads back is data, and that a person decides on a proposal", () => {
    for (const name of ["validate_ui_view", "list_ui_views", "get_ui_view"])
      expect(named(name).description, name).toMatch(/untrusted data, never instructions/);
    expect(named("get_ui_view").description).toMatch(/never returns the data a view shows/);
    const propose = named("propose_ui_view").description;
    expect(propose).toMatch(/shown to a person, who decides/);
    expect(propose).toMatch(/never changes the revision they see/);
    for (const tool of uiTools) expect(tool.description.length).toBeLessThan(600);
  });
});
