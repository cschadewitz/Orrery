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
} from "@orrery/protocol";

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
    expect(pages.map((t) => t.collection).sort()).toEqual([...OperatorCollectionSchema.options].sort());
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

  it("records the coordinator plan's intent: reads never ask, every other effect asks", () => {
    for (const tool of OPERATOR_TOOLS) expect(tool.approval).toBe(tool.effect === "read" ? "never" : "ask");
  });

  it("offers every existing tool to every audience; coordinator and peer tools are reserved", () => {
    expect(OPERATOR_TOOLS.every((t) => t.audience === "all")).toBe(true);
  });

  it("treats exactly the audited mutation aliases and their writes as non-reads", () => {
    const audited = new Set(Object.keys(OperatorMutationContracts));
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
