/**
 * Pool membership and use on `agents.list` (#1237, protocol 2.19, incubating flag
 * `tailnet-hosts`): each pool's members, which of them are draining, the cap this daemon has
 * learned for each (and none before it has learned one), and the slots held per remote.
 *
 * They are configuration and this daemon's load, so they need `config.read` beside
 * `agents.read`: a caller with only `agents.read` gets the 2.18 result, as does any caller with
 * the flag off. Every call here goes through the guard, as it does in `orrery serve`.
 */
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { FakeClock, OrreryConfigSchema, TemplateRegistry, WorkflowRegistry, silentLogger } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { AgentsListResultSchema, HelloResultSchema, PROTOCOL_VERSION } from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { AgentModel, RemoteCapacity, dispatch, methodsFor, type MethodContext } from "@orrery/daemon";
import {
  Authorizer,
  MemoryAuditSink,
  OwnershipStore,
  bindPrincipal,
  type Principal,
  type ResourceResolver,
} from "../src/auth/index.js";

const CONFIG = OrreryConfigSchema.parse({
  remotes: [
    { id: "box-a", name: "Box A", destination: "orrery@box-a" },
    { id: "box-b", destination: "orrery@box-b" },
    { id: "box-c", destination: "orrery@box-c" },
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
  const ctx: MethodContext = { orreryVersion: "0.0.0-test", capabilities: ["runs.read"], agents };
  return { orchestrator, capacity, ctx };
}

const resolver: ResourceResolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => false,
};
const who = (permissions: readonly string[]): Principal => ({
  id: "operator",
  kind: "credential",
  credentialId: "cred-operator",
  permissions: new Set(permissions) as never,
  scope: { workflows: "*", runs: "all" },
});
/** Only `agents.read`: the Agents surface, and nothing of the configuration. */
const AGENTS_ONLY = who(["agents.read"]);
/** `agents.read` and `config.read`: entitled to the pool fields. */
const WITH_CONFIG = who(["agents.read", "config.read"]);

/**
 * `agents.list` through the guard, as `principal`. `current` is the principal's credential as
 * it is when the guard rechecks it, which may have lost a permission since the call was bound.
 */
async function list(
  ctx: MethodContext,
  principal: Principal = WITH_CONFIG,
  current: Principal = principal,
): Promise<Record<string, unknown>> {
  const guarded = new Authorizer({
    resolver,
    ownership: new OwnershipStore(),
    audit: new MemoryAuditSink(),
    currentPrincipal: () => current,
  }).guard({ "agents.list": methodsFor(ctx)["agents.list"]! });
  const bound = bindPrincipal(ctx, principal, { transport: "http" });
  return (await guarded["agents.list"]!.handle({}, bound)) as Record<string, unknown>;
}

/** The 2.18 `inUse` while box-a holds one slot. */
const OLD_IN_USE = { total: 1, agents: { worker: 1 }, hosts: { local: 1 } };
const hold = (h: ReturnType<typeof harness>) =>
  h.orchestrator.sessionSlots.acquire({ agentId: "worker", hostId: "local", remoteId: "box-a", caps: () => ({}) });

const saved = process.env.ORRERY_EXPERIMENTAL;
afterEach(() => {
  if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
  else process.env.ORRERY_EXPERIMENTAL = saved;
});

describe("agents.list with tailnet-hosts on", () => {
  beforeEach(() => {
    process.env.ORRERY_EXPERIMENTAL = "tailnet-hosts";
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

  it("gives a caller with only agents.read the 2.18 result, with neither field", async () => {
    const h = harness();
    await hold(h);
    const raw = await list(h.ctx, AGENTS_ONLY);
    expect(raw).not.toHaveProperty("pools");
    expect((raw.sessionSlots as { inUse: object }).inUse).toEqual(OLD_IN_USE);
    expect(AgentsListResultSchema.parse(raw).agents).toEqual([]);
  });

  it("gives a caller with agents.read and config.read both fields", async () => {
    const h = harness();
    await hold(h);
    const raw = await list(h.ctx, WITH_CONFIG);
    expect(raw).toHaveProperty("pools");
    expect((raw.sessionSlots as { inUse: object }).inUse).toEqual({ ...OLD_IN_USE, remotes: { "box-a": 1 } });
  });

  it("rechecks config.read against the credential as it is now, not as the call was bound", async () => {
    const h = harness();
    await hold(h);
    const raw = await list(h.ctx, WITH_CONFIG, AGENTS_ONLY);
    expect(raw).not.toHaveProperty("pools");
    expect((raw.sessionSlots as { inUse: object }).inUse).toEqual(OLD_IN_USE);
  });

  it("sends no pool fields to a context with no guard to ask (fails closed)", async () => {
    const h = harness();
    const res = await dispatch(
      JSON.stringify({ kind: "request", id: 1, method: "agents.list", params: {} }),
      methodsFor(h.ctx),
      h.ctx,
    );
    if (!res.ok) throw new Error(res.error.message);
    expect(res.result).not.toHaveProperty("pools");
  });

  it("sends no pools when it was given no configuration to read them from", async () => {
    const result = AgentsListResultSchema.parse(await list(harness({ pools: false }).ctx));
    expect(result.pools).toBeUndefined();
    expect(result.sessionSlots?.inUse.remotes).toBeUndefined();
  });

  it("speaks this build's protocol in hello", async () => {
    const h = harness();
    const res = await dispatch(
      JSON.stringify({ kind: "request", id: 2, method: "hello", params: { client: "t", protocol: PROTOCOL_VERSION } }),
      methodsFor(h.ctx),
      h.ctx,
    );
    if (!res.ok) throw new Error(res.error.message);
    expect(HelloResultSchema.parse(res.result).protocol).toEqual(PROTOCOL_VERSION);
  });
});

describe("agents.list with tailnet-hosts off", () => {
  beforeEach(() => {
    delete process.env.ORRERY_EXPERIMENTAL;
  });

  it("sends neither pools nor per-remote use, even while a remote holds a slot", async () => {
    const h = harness();
    await hold(h);
    // Even for a caller entitled to the fields.
    const raw = await list(h.ctx, WITH_CONFIG);
    expect(raw).not.toHaveProperty("pools");
    expect((raw.sessionSlots as { inUse: object }).inUse).toEqual(OLD_IN_USE);
  });
});
