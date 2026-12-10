/**
 * The coordinator's reads against a real token-authenticated daemon (#1882): with the flag on,
 * a viewer pages a plan through `get_plan`; a client credential is offered none of the plan or
 * agent tools; with the flag off, the daemon lists none of the new collections.
 */
import { afterEach, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/client";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { OperatorBoundaryPageResultSchema } from "@orrery/protocol";
import { CredentialStore, OwnershipStore, orchestratorResolver, startDaemon } from "@orrery/daemon";
import { planFixture } from "../../daemon/test/plan-fixture.js";
import { DaemonOperatorBackend } from "../src/mcp/backend.js";
import { createOperatorServer } from "../src/mcp/server.js";

const closers: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  vi.unstubAllEnvs();
  for (const close of closers.splice(0).reverse()) await close();
});

async function daemonWithPlan() {
  const f = await planFixture();
  const credentials = new CredentialStore();
  const daemon = await startDaemon({
    workspaceId: crypto.randomUUID(),
    orreryVersion: "integration-test",
    capabilities: ["runs.read"],
    reads: f.reads,
    operatorSources: {
      events: f.stores.events,
      plans: f.plans,
      agents: {
        agentsList: async () => ({ agents: [], claims: [], asOf: new Date().toISOString() }),
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
  });
  closers.push(daemon.close);
  const connect = async (preset: "viewer" | "client") => {
    const { token } = await credentials.issue({ principal: preset, preset });
    const backend = new DaemonOperatorBackend({ endpoint: daemon.url, credential: async () => token });
    const server = createOperatorServer(backend, { features: () => true });
    const client = new Client({ name: "coordinator-daemon", version: "1" });
    const [a, b] = InMemoryTransport.createLinkedPair();
    await server.connect(a);
    await client.connect(b);
    closers.push(async () => {
      await client.close();
      await server.close();
    });
    return { backend, client };
  };
  return { f, connect };
}

it("pages a plan through get_plan for a viewer, and offers a client no plan or agent tool", async () => {
  vi.stubEnv("ORRERY_INCUBATING", "coordinator");
  const { f, connect } = await daemonWithPlan();
  const viewer = await connect("viewer");
  const { target, collections } = await viewer.backend.call("discover", {});
  expect(collections).toEqual(expect.arrayContaining(["agents", "plans", "planItems", "schedule"]));
  const tools = (await viewer.client.listTools()).tools.map((t) => t.name);
  expect(tools).toEqual(expect.arrayContaining(["list_agents", "get_plan", "get_schedule", "list_daemons"]));
  const items = OperatorBoundaryPageResultSchema.parse(
    (await viewer.client.callTool({ name: "get_plan", arguments: { target, planId: "sso" } })).structuredContent,
  );
  expect(items.items.filter((r) => r.kind === "plan-item")).toHaveLength(Object.keys(f.ids).length);

  const client = await connect("client");
  expect((await client.backend.call("discover", {})).collections).not.toEqual(
    expect.arrayContaining(["agents", "plans"]),
  );
  const clientTools = (await client.client.listTools()).tools.map((t) => t.name);
  for (const name of ["list_agents", "get_plan", "get_schedule"]) expect(clientTools).not.toContain(name);
});

it("lists none of the new collections with the flag off", async () => {
  vi.stubEnv("ORRERY_INCUBATING", "");
  const { connect } = await daemonWithPlan();
  const viewer = await connect("viewer");
  const { target, collections } = await viewer.backend.call("discover", {});
  for (const collection of ["agents", "plans", "planItems", "schedule"]) expect(collections).not.toContain(collection);
  await expect(viewer.backend.call("page", { target, collection: "inputs" })).rejects.toMatchObject({
    details: { backendCode: "PROTOCOL_MESSAGE" },
  });
});
