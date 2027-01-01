// Peer collaboration's resolver over a workflow (#373, pull request A3): nested selections, the
// digest that joins the launch provenance, refusals at load and launch, and the flag.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OrreryError, parseOrreryConfig, parseWorkflow, PeerCollaborationConfigSchema } from "@orrery/core";
import { InMemoryWorkflowVersionStore } from "@orrery/store";
import { ConfigurationGenerations } from "../src/configuration-generation.js";
import { launchProvenance } from "../src/configuration-provenance.js";
import { collaborationSelections, workflowCollaboration } from "../src/peers/collaboration.js";

const team = (group = "build-team", extra = "") =>
  parseWorkflow(`
id: team
name: Team
version: '1'
start: start
nodes:
  start: {type: start}
  api: {type: agent, agent: {role: builder}, prompt: api, collaboration: {group: ${group}, can: [discover, send, receive]${extra}}}
  fan:
    type: parallel
    branches:
      ui:
        graph:
          start: start
          nodes:
            start: {type: start}
            web: {type: agent, agent: {role: builder}, prompt: web, collaboration: {group: [build-team, reviewers], can: [receive], inboxTurns: 0}}
            done: {type: end}
          edges: [{from: start, to: web}, {from: web, to: done}]
  done: {type: end}
edges:
  - {from: start, to: api}
  - {from: api, to: fan}
  - {from: fan, to: done}
`);

const collaboration = PeerCollaborationConfigSchema.parse({
  groups: { "build-team": { maxParticipants: 5 }, reviewers: {} },
  limits: { mailboxDepth: 32 },
});
const config = () =>
  parseOrreryConfig({
    agents: [{ id: "a", command: "test", roles: ["builder"] }],
    roles: { builder: "a" },
    collaboration,
  });

beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(() => vi.unstubAllEnvs());

describe("workflowCollaboration", () => {
  it("finds collaborating nodes in nested inline graphs under their qualified ids", () => {
    expect(collaborationSelections(team()).map((s) => [s.qualifiedId, s.path])).toEqual([
      ["api", "workflow.nodes.api.collaboration"],
      ["fan::ui::web", "workflow.nodes.fan.branches.ui.nodes.web.collaboration"],
    ]);
  });

  it("settles every node and digests the whole resolution, limits and group bounds included", () => {
    const resolved = workflowCollaboration(team(), collaboration)!;
    expect(
      resolved.nodes.map(({ nodeId, groups, can, inboxTurns, steer }) => ({ nodeId, groups, can, inboxTurns, steer })),
    ).toEqual([
      { nodeId: "api", groups: ["build-team"], can: ["discover", "send", "receive"], inboxTurns: 1, steer: false },
      { nodeId: "fan::ui::web", groups: ["build-team", "reviewers"], can: ["receive"], inboxTurns: 0, steer: false },
    ]);
    expect(resolved.digest).toMatch(/^sha256:[0-9a-f]{64}$/);
    expect(workflowCollaboration(team(), collaboration)!.digest).toBe(resolved.digest);
    const lower = PeerCollaborationConfigSchema.parse({ ...collaboration, limits: { mailboxDepth: 16 } });
    expect(workflowCollaboration(team(), lower)!.digest).not.toBe(resolved.digest);
    const bounds = PeerCollaborationConfigSchema.parse({
      ...collaboration,
      groups: { ...collaboration.groups, reviewers: { maxParticipants: 2 } },
    });
    expect(workflowCollaboration(team(), bounds)!.digest).not.toBe(resolved.digest);
  });

  it("is nothing for a workflow without collaboration, and refuses one with it while the flag is off", () => {
    expect(
      workflowCollaboration(
        parseWorkflow(
          "id: x\nname: x\nversion: '1'\nstart: s\nnodes: {s: {type: start}, e: {type: end}}\nedges: [{from: s, to: e}]\n",
        ),
        undefined,
      ),
    ).toBeUndefined();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    expect(() => workflowCollaboration(team(), collaboration)).toThrow(
      expect.objectContaining({ code: "PEER_UNAVAILABLE" }),
    );
  });

  it("refuses an unresolved node with CONFIG_INVALID naming each field", () => {
    try {
      workflowCollaboration(team("ghosts", ", inboxTurns: 3"), collaboration);
      expect.fail("expected a refusal");
    } catch (error) {
      expect(error).toBeInstanceOf(OrreryError);
      expect((error as OrreryError).code).toBe("CONFIG_INVALID");
      expect(((error as OrreryError).details as { errors: { path: string }[] }).errors.map((e) => e.path)).toEqual([
        "workflow.nodes.api.collaboration.group",
        "workflow.nodes.api.collaboration.inboxTurns",
      ]);
    }
  });
});

async function generations(workflow = team()) {
  const generations = new ConfigurationGenerations({
    store: { getGeneration: async () => undefined, putGeneration: async () => {} },
    workflows: new InMemoryWorkflowVersionStore(),
    loadAssets: async () => ({ workflows: [workflow], templates: [] }),
    admission: { validateStartRun: async () => {}, startRun: async () => "run" },
  });
  await generations.initialize(config(), "one");
  return generations;
}

describe("collaboration at load and in the launch provenance", () => {
  it("records the digest and each node's selection in the provenance", async () => {
    const g = await generations();
    const provenance = launchProvenance(g.current, team(), {}, {});
    expect(provenance.collaboration).toEqual({
      digest: workflowCollaboration(team(), collaboration)!.digest,
      nodes: [
        { nodeId: "api", groups: ["build-team"], can: ["discover", "send", "receive"], inboxTurns: 1, steer: false },
        { nodeId: "fan::ui::web", groups: ["build-team", "reviewers"], can: ["receive"], inboxTurns: 0, steer: false },
      ],
    });
    expect(g.validationContext().checkCollaboration).toBeDefined();
  });

  it("refuses at load a workflow whose node names a group the configuration does not", async () => {
    await expect(generations(team("ghosts"))).rejects.toThrow();
  });
});
