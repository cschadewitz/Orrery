/**
 * Pool membership and use on `agents.list` (#1237, protocol 2.19, incubating flag
 * `tailnet-hosts`): each pool's members, which of them are draining, the cap this daemon has
 * learned for each (and none before it has learned one), and the slots held per remote. With
 * the flag off the result is the 2.18 one, and a 2.18 client parses either.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentRegistry, LocalHost } from "@orca/agents";
import { FakeClock, OrcaConfigSchema, TemplateRegistry, WorkflowRegistry, silentLogger } from "@orca/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orca/engine";
import { AgentsListResultSchema, HelloResultSchema, PROTOCOL_VERSION } from "@orca/protocol";
import { memoryStores } from "@orca/store";
import { AgentModel, RemoteCapacity, dispatch, methodsFor, type MethodContext } from "@orca/daemon";

const CONFIG = OrcaConfigSchema.parse({
  remotes: [
    { id: "box-a", name: "Box A", destination: "orca@box-a" },
    { id: "box-b", destination: "orca@box-b" },
    { id: "box-c", destination: "orca@box-c" },
  ],
  pools: [
    { id: "builders", name: "Builders", remotes: ["box-a", "box-b"], draining: ["box-a"] },
    { id: "testers", remotes: ["box-b", "box-c"] },
  ],
});

function harness(options: { pools?: boolean } = {}) {
  const clock = new FakeClock();
  const orchestrator = new Orchestrator({
    stores: memoryStores(clock),
    agents: new AgentRegistry(clock).addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry(),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    logger: silentLogger,
    clock,
  });
  const capacity = new RemoteCapacity();
  const agents = new AgentModel({
    orchestrator,
    ...(options.pools === false ? {} : { pools: () => CONFIG }),
    remoteCap: (id) => capacity.learned(id),
  });
  const ctx: MethodContext = { orcaVersion: "0.0.0-test", capabilities: ["runs.read"], agents };
  return { orchestrator, capacity, ctx };
}

async function list(ctx: MethodContext): Promise<Record<string, unknown>> {
  const res = await dispatch(
    JSON.stringify({ kind: "request", id: 1, method: "agents.list", params: {} }),
    methodsFor(ctx),
    ctx,
  );
  if (!res.ok) throw new Error(res.error.message);
  return res.result as Record<string, unknown>;
}

const saved = process.env.ORCA_INCUBATING;
afterEach(() => {
  if (saved === undefined) delete process.env.ORCA_INCUBATING;
  else process.env.ORCA_INCUBATING = saved;
});

describe("agents.list with tailnet-hosts on", () => {
  beforeEach(() => {
    process.env.ORCA_INCUBATING = "tailnet-hosts";
  });

  it("lists each pool's members, the draining ones, the caps learned and the slots held per remote", async () => {
    const h = harness();
    // box-b has answered with a cap of 2, box-c with none; box-a has not answered yet.
    h.capacity.learn("box-b", 2);
    h.capacity.learn("box-c", undefined);
    const slot = await h.orchestrator.sessionSlots.acquire({
      agentId: "worker",
      hostId: "local",
      remoteId: "box-a",
      caps: () => ({}),
    });
    const result = AgentsListResultSchema.parse(await list(h.ctx));
    expect(result.pools).toEqual([
      {
        id: "builders",
        name: "Builders",
        members: [
          // Not learned: no cap is reported, and the one session it is given meanwhile is not one.
          { id: "box-a", name: "Box A", draining: true, capKnown: false },
          { id: "box-b", draining: false, cap: 2, capKnown: true },
        ],
      },
      {
        id: "testers",
        members: [
          { id: "box-b", draining: false, cap: 2, capKnown: true },
          // Learned, and it set none.
          { id: "box-c", draining: false, capKnown: true },
        ],
      },
    ]);
    expect(result.sessionSlots?.inUse.remotes).toEqual({ "box-a": 1 });
    slot.release();
    const after = AgentsListResultSchema.parse(await list(h.ctx));
    // A remote with nothing held is left out, as agents and hosts are.
    expect(after.sessionSlots?.inUse.remotes).toEqual({});
  });

  it("sends no pools when it was given no configuration to read them from", async () => {
    const result = AgentsListResultSchema.parse(await list(harness({ pools: false }).ctx));
    expect(result.pools).toBeUndefined();
    expect(result.sessionSlots?.inUse.remotes).toBeUndefined();
  });

  it("speaks 2.19 in hello", async () => {
    const h = harness();
    const res = await dispatch(
      JSON.stringify({ kind: "request", id: 2, method: "hello", params: { client: "t", protocol: PROTOCOL_VERSION } }),
      methodsFor(h.ctx),
      h.ctx,
    );
    if (!res.ok) throw new Error(res.error.message);
    expect(HelloResultSchema.parse(res.result).protocol).toEqual({ major: 2, minor: 19 });
  });
});

describe("agents.list with tailnet-hosts off", () => {
  beforeEach(() => {
    delete process.env.ORCA_INCUBATING;
  });

  it("sends neither pools nor per-remote use, even while a remote holds a slot", async () => {
    const h = harness();
    await h.orchestrator.sessionSlots.acquire({
      agentId: "worker",
      hostId: "local",
      remoteId: "box-a",
      caps: () => ({}),
    });
    const raw = await list(h.ctx);
    expect(raw).not.toHaveProperty("pools");
    expect((raw.sessionSlots as { inUse: object }).inUse).toEqual({
      total: 1,
      agents: { worker: 1 },
      hosts: { local: 1 },
    });
  });
});
