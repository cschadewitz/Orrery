/**
 * #365: `ownership.json` still decides who owns a root for visibility, and the root's
 * `run.created.actor` is a second witness that must agree with it.
 */
import { describe, expect, it } from "vitest";
import { OwnershipStore, RunAccess, type Principal, type ResourceResolver, type RunFacts } from "../src/auth/index.js";

const owned = (id: string): Principal => ({
  id,
  kind: "credential",
  credentialId: `cred-${id}`,
  permissions: new Set(["runs.read"]),
  scope: { workflows: ["wf"], runs: "owned" },
});

function access(runs: Record<string, RunFacts>, owners: Record<string, string>): RunAccess {
  const ownership = new OwnershipStore();
  for (const [run, owner] of Object.entries(owners)) ownership.record(run, owner);
  const resolver: ResourceResolver = {
    run: async (id) => runs[id],
    inputRun: async () => undefined,
    artifactRun: async () => undefined,
    claimRun: async () => undefined,
    workflowExists: () => true,
  };
  return new RunAccess(resolver, ownership);
}

describe("root ownership with the log as a witness (#365)", () => {
  it("allows the owner when the log agrees, and its children inherit it", async () => {
    const a = access(
      { root: { workflowId: "wf", startedBy: "alice" }, child: { workflowId: "wf", parentRunId: "root" } },
      { root: "alice" },
    );
    expect(await a.allows(owned("alice"), "root")).toBe(true);
    expect(await a.allows(owned("alice"), "child")).toBe(true);
    expect(await a.allows(owned("bob"), "root")).toBe(false);
  });

  it("keeps a run from before actors were recorded on its ownership.json owner", async () => {
    const a = access({ legacy: { workflowId: "wf" } }, { legacy: "alice" });
    expect(await a.allows(owned("alice"), "legacy")).toBe(true);
    expect(await a.allows(owned("bob"), "legacy")).toBe(false);
  });

  it("owns nothing when the log and ownership.json disagree", async () => {
    const a = access({ root: { workflowId: "wf", startedBy: "mallory" } }, { root: "alice" });
    expect(await a.allows(owned("alice"), "root")).toBe(false);
    expect(await a.allows(owned("mallory"), "root")).toBe(false);
  });

  it("does not grant on the log alone: a forgotten or never-recorded owner stays unowned", async () => {
    const a = access({ root: { workflowId: "wf", startedBy: "alice" } }, {});
    expect(await a.allows(owned("alice"), "root")).toBe(false);
  });
});
