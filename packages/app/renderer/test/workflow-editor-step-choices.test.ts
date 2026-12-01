/**
 * What an agent step can name (#1374): the roles and agent ids a configuration offers, resolved
 * the way the daemon's registry resolves them, and the selector a new agent step starts with.
 */
import { describe, expect, it } from "vitest";
import { newNode } from "../src/workflow/editor/draft-model.js";
import { agentChoices, defaultSelector, readSelector } from "../src/workflow/editor/step-choices.js";

describe("agent step choices", () => {
  it("lists the roles some agent fills and every agent id", () => {
    const choices = agentChoices({
      agents: [
        { id: "claude", roles: ["planner", "builder"] },
        { id: "codex", roles: ["reviewer", "builder"] },
        { id: "" },
        { roles: ["orphan"] },
      ],
      roles: { lead: "claude", ghost: "missing" },
    });
    // A role mapped to an agent that is not configured fills nothing, as in the registry.
    expect(choices).toEqual({
      roles: ["builder", "lead", "orphan", "planner", "reviewer"],
      agents: ["claude", "codex"],
    });
  });

  it("is undefined when the configuration cannot be read, and empty when it has no agents", () => {
    expect(agentChoices(undefined)).toBeUndefined();
    expect(agentChoices("agents: []")).toBeUndefined();
    expect(agentChoices({})).toEqual({ roles: [], agents: [] });
  });

  it("reads a selector in each of its forms", () => {
    expect(readSelector({ role: "builder" })).toEqual({ kind: "role", name: "builder" });
    expect(readSelector({ id: "codex" })).toEqual({ kind: "id", name: "codex" });
    expect(readSelector("codex")).toEqual({ kind: "id", name: "codex" });
    expect(readSelector("")).toBeUndefined();
    expect(readSelector(undefined)).toBeUndefined();
  });

  it("starts a new agent step on the first configured role, else the first agent, else none", () => {
    expect(newNode("agent", { agent: { selector: defaultSelector({ roles: ["planner"], agents: ["a"] }) } })).toEqual({
      type: "agent",
      agent: { role: "planner" },
      prompt: "Describe what this step should do.",
    });
    expect(newNode("agent", { agent: { selector: defaultSelector({ roles: [], agents: ["a"] }) } }).agent).toEqual({
      id: "a",
    });
    const empty = newNode("agent", { agent: { selector: defaultSelector({ roles: [], agents: [] }) } });
    expect("agent" in empty).toBe(false);
    // Without the configuration the old placeholder stays.
    expect(newNode("agent").agent).toEqual({ role: "builder" });
    expect(newNode("agent", { agent: { selector: defaultSelector(undefined) } }).agent).toEqual({ role: "builder" });
  });
});
