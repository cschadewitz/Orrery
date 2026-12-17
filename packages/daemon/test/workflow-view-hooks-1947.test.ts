/**
 * #1947: a workflow's view (`workflows.get`, `workflows.list`) never carries a hook definition, to
 * the app or to a daemon that delegates a step here and reads the workflow first (a pool member's
 * check, #1237). Workflow-level hooks were never in the view; node-level hooks were, on a
 * `custom:` node, whose fields are "everything but the base fields".
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { parseWorkflow } from "@orrery/core";
import { nodeFields, workflowView } from "@orrery/daemon";

const CANARY = "node-hook-canary-3b9e";

const WORKFLOW = `
id: hooked
name: hooked
capabilities: { hooks: true }
hooks:
  - id: wf-hook
    event: run.finished
    command: { program: "/opt/hooks/${CANARY}-wf.sh" }
start: s
nodes:
  s: { type: start }
  plugin:
    type: "custom:plan-await"
    phase: build
    hooks:
      - id: custom-hook
        event: step.finished
        command: { program: "/opt/hooks/notify.sh", args: ["${CANARY}"] }
  work:
    type: agent
    agent: { id: scripted }
    prompt: hi
    hooks:
      - id: agent-hook
        event: step.started
        command: { program: "/opt/hooks/notify.sh", args: ["${CANARY}"] }
  done: { type: end }
edges:
  - { from: s, to: plugin }
  - { from: plugin, to: work }
  - { from: work, to: done }
`;

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks"));
afterEach(() => vi.unstubAllEnvs());

describe("a workflow's view carries no hook definition (#1947)", () => {
  it("drops node hooks from a custom node's fields, and never lists workflow or agent node hooks", () => {
    const def = parseWorkflow(WORKFLOW);
    // The definition does hold them: the view is what leaves them out.
    expect(JSON.stringify(def)).toContain(CANARY);
    expect(nodeFields(def.nodes.plugin!)).toEqual({ phase: "build" });
    const view = workflowView(def, [def.version]);
    const text = JSON.stringify(view);
    expect(text).not.toContain(CANARY);
    for (const id of ["wf-hook", "custom-hook", "agent-hook"]) expect(text).not.toContain(id);
    expect(view.nodes.find((n) => n.id === "plugin")).toMatchObject({
      type: "custom:plan-await",
      fields: { phase: "build" },
    });
  });
});
