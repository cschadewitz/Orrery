// The one-off workflow shapes a client reads (#2440, protocol 2.179).
import { describe, expect, it } from "vitest";
import { checkOneOffWorkflow, COORDINATOR_ACTION_ARGS_MAX, oneOffParts } from "@orrery/core";
import {
  CheckOneOffWorkflowResultSchema,
  CoordinatorOneOffActionArgsSchema,
  ONE_OFF_ACTION_EXAMPLE,
  RunSummaryViewSchema,
} from "@orrery/protocol";

const revision = `sha256:${"0".repeat(64)}`;

describe("one-off workflows on the wire", () => {
  it("has an example the check accepts, with facts for exactly the parts of its graph", () => {
    const args = CoordinatorOneOffActionArgsSchema.parse(ONE_OFF_ACTION_EXAMPLE);
    const result = checkOneOffWorkflow(
      { graph: args.graph, inputs: args.inputs },
      { hasWorkflow: () => true, hasTemplate: () => true, hasAgent: () => true },
    );
    expect(result.validation).toEqual({ ok: true, errors: [], warnings: [] });
    if (!result.ok) return;
    const at = (kind: string) =>
      oneOffParts(result.graph)
        .filter((part) => part.kind === kind)
        .map((part) => part.path);
    expect(args.checked.agents.map((a) => a.path)).toEqual(at("agent"));
    expect(args.checked.workflows.map((w) => w.path)).toEqual(at("workflow"));
    expect(JSON.stringify(args).length).toBeLessThan(COORDINATOR_ACTION_ARGS_MAX);
  });

  it("answers guards with a valid graph and never with an invalid one", () => {
    const parse = (ok: boolean, guards?: object) =>
      CheckOneOffWorkflowResultSchema.safeParse({
        validation: { ok, errors: [], warnings: [] },
        ...(guards ? { guards } : {}),
        asOf: "2026-12-25T00:00:00.000Z",
      }).success;
    const guards = { graphRevision: revision, configGeneration: "g" };
    expect([parse(true, guards), parse(false), parse(true), parse(false, guards)]).toEqual([true, true, false, false]);
  });

  it("carries the marker and the turn limit on a run's row", () => {
    const row = {
      id: "run_1",
      name: "Tidy up",
      workflowId: "orrery-one-off-1",
      workflowVersion: "1",
      status: "running",
      createdAt: "2026-12-25T00:00:00.000Z",
      oneOff: { task: "Tidy up", graphRevision: revision },
      turnLimit: { max: 30 },
    };
    expect(RunSummaryViewSchema.parse(row)).toEqual(row);
  });
});
