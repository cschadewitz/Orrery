/**
 * The coordinator's reads against a real token-authenticated daemon (#1882): with the flag on,
 * a viewer pages a plan through `get_plan`; a client credential is offered none of the plan or
 * agent tools; a credential scoped to one plan (#366) reads that plan only, and any other plan
 * answers as one that does not exist; with the flag off, the daemon lists none of the new
 * collections.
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
  const connect = async (preset: "viewer" | "client" | Parameters<CredentialStore["issue"]>[0]) => {
    const { token } = await credentials.issue(typeof preset === "string" ? { principal: preset, preset } : preset);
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
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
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

it("reads only the plans a plan-scoped credential names; another plan is indistinguishable from a missing one", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
  const { f, connect } = await daemonWithPlan();
  const other = await f.plan.ensurePlan({ key: "billing", requestId: "req-2" }, { kind: "human", actor: "t" });
  const scoped = await connect({
    principal: "planner",
    permissions: ["plan.read"],
    scope: { workflows: "*", runs: "owned", plans: ["sso"] },
  });
  const { target, collections } = await scoped.backend.call("discover", {});
  expect(collections).toEqual(expect.arrayContaining(["plans", "planItems", "schedule"]));
  for (const hidden of ["agents", "requests", "items"]) expect(collections).not.toContain(hidden);
  const page = async (params: Record<string, unknown>) =>
    OperatorBoundaryPageResultSchema.parse(await scoped.backend.call("page", { target, ...params } as never));

  // The list: only the plan in scope, and a filter naming the other plan finds nothing.
  expect((await page({ collection: "plans" })).items.map((r) => r.slug)).toEqual(["sso"]);
  for (const planId of [other.id, "billing", "no-such-plan"])
    expect((await page({ collection: "plans", planId })).items).toEqual([]);

  // Details and schedule: the plan in scope reads in full, with work item ids kept.
  const items = (await page({ collection: "planItems", planId: "sso" })).items;
  expect(items.filter((r) => r.kind === "plan-item")).toHaveLength(Object.keys(f.ids).length);
  expect(items.every((r) => r.kind !== "plan-item" || r.workItemId)).toBe(true);
  expect((await page({ collection: "schedule", planId: f.planId })).items.length).toBeGreaterThan(0);
  expect(
    (await page({ collection: "schedule", planId: "sso", itemId: "auth-api" })).items.map((r) => r.workItemId),
  ).toEqual([f.ids["auth-api"]]);

  // The other plan, by id or key, fails exactly as a plan that does not exist.
  const failure = (planId: string, collection: string) =>
    scoped.backend.call("page", { target, collection, planId } as never).then(
      () => "resolved",
      (e: { details?: unknown; message?: string }) => JSON.stringify([e.details, e.message]).replaceAll(planId, "<id>"),
    );
  for (const collection of ["planItems", "schedule"]) {
    const missing = await failure("no-such-plan", collection);
    expect(missing).toContain("PLAN_NOT_FOUND");
    expect(await failure(other.id, collection)).toBe(missing);
    expect(await failure("billing", collection)).toBe(missing);
  }

  // Through MCP: get_plan and get_schedule are offered, and read only the plan in scope.
  const tools = (await scoped.client.listTools()).tools.map((t) => t.name);
  expect(tools).toEqual(expect.arrayContaining(["get_plan", "get_schedule"]));
  const listed = OperatorBoundaryPageResultSchema.parse(
    (await scoped.client.callTool({ name: "get_plan", arguments: { target } })).structuredContent,
  );
  expect(listed.items.map((r) => r.slug)).toEqual(["sso"]);
  const refused = await scoped.client.callTool({ name: "get_plan", arguments: { target, planId: "billing" } });
  expect(refused.isError).toBe(true);
  expect(JSON.stringify(refused)).toContain("PLAN_NOT_FOUND");
});

it("lists none of the new collections with the flag off", async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  vi.stubEnv("ORRERY_INCUBATING", "");
  const { connect } = await daemonWithPlan();
  const viewer = await connect("viewer");
  const { target, collections } = await viewer.backend.call("discover", {});
  for (const collection of ["agents", "plans", "planItems", "schedule"]) expect(collections).not.toContain(collection);
  await expect(viewer.backend.call("page", { target, collection: "inputs" })).rejects.toMatchObject({
    details: { backendCode: "PROTOCOL_MESSAGE" },
  });
});
