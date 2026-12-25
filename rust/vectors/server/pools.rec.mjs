// `agents.list` with pools of remotes behind it (#1237), asked through the guard: who is shown the
// pools and the use of each remote, by what the credential may do now and not when the call was bound.
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  FakeClock,
  OrreryConfigSchema,
  OrreryError,
  TemplateRegistry,
  WorkflowRegistry,
  silentLogger,
} from "@orrery/core";
import { AgentModel, RemoteCapacity, dispatch, methodsFor } from "@orrery/daemon";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput } from "@orrery/engine";
import { PROTOCOL_VERSION, ProtocolFault } from "@orrery/protocol";
import { memoryStores } from "@orrery/store";
import { Authorizer, MemoryAuditSink, OwnershipStore, bindPrincipal } from "../../../packages/daemon/src/auth/index.js";

const NOW = "2026-03-01T10:00:00.000Z";
const CONFIG = {
  remotes: [
    { id: "box-a", name: "Box A", destination: "orrery@box-a" },
    { id: "box-b", destination: "orrery@box-b" },
    { id: "box-c", destination: "orrery@box-c" },
  ],
  pools: [
    { id: "builders", name: "Builders", remotes: ["box-a", "box-b"], draining: ["box-a"] },
    { id: "testers", remotes: ["box-b", "box-c"] },
  ],
};
/** Box-b has answered with a cap of 2, box-c with none; box-a has not answered yet. */
const LEARNED = { "box-b": 2, "box-c": null };
const HELD = ["box-a", null, "box-c", "box-a"];
/** What the recheck of the credential fails with. */
const FAILURES = {
  required: () => new ProtocolFault("AUTH_REQUIRED", "a credential is needed"),
  invalid: () => new ProtocolFault("AUTH_INVALID", "the credential was revoked"),
  forbidden: () => new ProtocolFault("AUTH_FORBIDDEN", "the credential may not"),
  otherwise: () => new OrreryError("NOT_SUPPORTED", "the credentials could not be read"),
  "of no kind": () => new Error("the credentials could not be read"),
};

async function pools({ flags, config, held, bound, now, method = "agents.list" }) {
  const saved = process.env.ORRERY_EXPERIMENTAL;
  process.env.ORRERY_EXPERIMENTAL = flags.join(",");
  try {
    const clock = new FakeClock(NOW);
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
    for (const remoteId of held.map((id) => id ?? undefined))
      await orchestrator.sessionSlots.acquire({ agentId: "worker", hostId: "local", remoteId, caps: () => ({}) });
    const capacity = new RemoteCapacity();
    for (const [id, cap] of Object.entries(LEARNED)) capacity.learn(id, cap ?? undefined);
    const parsed = config && OrreryConfigSchema.parse(config);
    const agents = new AgentModel({
      orchestrator,
      ...(parsed ? { pools: () => parsed } : {}),
      remoteCap: (id) => capacity.learned(id),
    });
    const ctx = { orreryVersion: "0.0.0-test", capabilities: ["runs.read"], agents };
    const params = method === "hello" ? { client: "t", protocol: PROTOCOL_VERSION } : {};
    if (!bound) {
      const text = JSON.stringify({ kind: "request", id: 1, method, params });
      return { unguarded: await dispatch(text, methodsFor(ctx), ctx) };
    }
    const audit = new MemoryAuditSink();
    const who = (permissions, id = "operator") => ({
      id,
      kind: "credential",
      credentialId: "cred-operator",
      permissions: new Set(permissions),
      scope: { workflows: "*", runs: "all" },
    });
    const table = new Authorizer({
      resolver: {},
      ownership: new OwnershipStore(),
      audit,
      now: () => new Date(NOW),
      currentPrincipal: () => {
        if (typeof now === "string") throw FAILURES[now]();
        return who(now.permissions ?? bound, now.principal);
      },
    }).guard(methodsFor(ctx));
    const answer = {};
    try {
      answer.result = await table[method].handle(params, bindPrincipal(ctx, who(bound), { transport: "http" }));
    } catch (error) {
      const { code = "INTERNAL", message, details } = error;
      answer.error = { code, message, ...(details ? { details } : {}) };
    }
    return { ...answer, ...(audit.records.length ? { audit: audit.records } : {}) };
  } finally {
    if (saved === undefined) delete process.env.ORRERY_EXPERIMENTAL;
    else process.env.ORRERY_EXPERIMENTAL = saved;
  }
}

const agents = ["agents.read"];
const both = ["agents.read", "config.read"];
const on = { flags: ["tailnet-hosts"], config: CONFIG, held: HELD, bound: both, now: {} };
const cases = {
  "every slot, cap and member": on,
  "nothing held": { ...on, held: [] },
  "agents.read alone": { ...on, bound: agents },
  "config.read alone": { ...on, bound: ["config.read"] },
  "config.write without config.read": { ...on, bound: ["agents.read", "config.write"] },
  "config.read lost since": { ...on, now: { permissions: agents } },
  "config.read gained since": { ...on, bound: agents, now: { permissions: both } },
  "everything lost since": { ...on, now: { permissions: [] } },
  "another principal since": { ...on, now: { principal: "someone-else" } },
  ...Object.fromEntries(Object.keys(FAILURES).map((now) => [`the recheck fails: ${now}`, { ...on, now }])),
  "no guard to ask": { ...on, bound: undefined },
  "no configuration": { ...on, config: undefined },
  "a configuration without pools": { ...on, config: { remotes: CONFIG.remotes } },
  "another flag on": { ...on, flags: ["coordinator"] },
  "no flag on": { ...on, flags: [] },
  "no flag on, no guard to ask": { ...on, flags: [], bound: undefined },
  "hello with no guard": { ...on, bound: undefined, method: "hello" },
  "hello with agents.read alone": { ...on, bound: agents, method: "hello" },
};

export default {
  asked: { run: pools, cases: Object.entries(cases).map(([name, input]) => ({ name, input })) },
};
