/**
 * The coordinator's reads through the MCP operator adapter (#1882): offered only under the flag
 * and only as discovery allows, `get_plan` routed by `planId`, `list_daemons` answered from
 * discovery, and a draft or dry-run read sent to its daemon method without the target it checked.
 */
import { afterEach, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/client";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { MCP_OPERATIONS, type AuthenticatedOperatorBackend } from "../src/mcp/contracts.js";
import { createOperatorServer } from "../src/mcp/server.js";
import { DaemonOperatorBackend } from "../src/mcp/backend.js";

const target = {
  workspaceId: "40000000-0000-4000-8000-000000000001",
  instanceId: "40000000-0000-4000-8000-000000000002",
};
const stamp = "2026-12-10T00:00:00.000Z";
const discovery = (
  collections: string[],
  operations: string[] = Object.values(MCP_OPERATIONS).map((x) => x.method),
) => ({
  target,
  protocol: PROTOCOL_VERSION,
  orreryVersion: "test",
  principalId: "caller",
  authentication: "credential",
  scope: { runs: "all", workflows: "*", permissions: ["runs.read", "plan.read"] },
  operations,
  collections,
  asOf: stamp,
});
const page = { target, items: [], asOf: stamp, revision: "1", truncated: false, restartRequired: false };

const closes: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const close of closes.splice(0)) await close();
});
async function connect(backend: AuthenticatedOperatorBackend, coordinator = true) {
  const [a, b] = InMemoryTransport.createLinkedPair();
  const server = createOperatorServer(backend, { features: () => coordinator });
  const client = new Client({ name: "coordinator-reads", version: "1" });
  await server.connect(a);
  await client.connect(b);
  closes.push(async () => {
    await client.close();
    await server.close();
  });
  return client;
}
const names = async (client: Client) => (await client.listTools()).tools.map((t) => t.name);

it("offers a new tool only under the flag, and only when discovery lists its method and collections", async () => {
  const backend = (collections: string[], operations?: string[]) => ({
    call: vi.fn(async () => discovery(collections, operations)),
  });
  const added = ["list_daemons", "list_agents", "get_plan", "get_schedule", "get_workflow_draft", "get_dry_run_report"];
  const all = ["runs", "agents", "plans", "planItems", "schedule"];
  expect(await names(await connect(backend(all) as never, false))).not.toEqual(expect.arrayContaining([added[0]]));
  expect(await names(await connect(backend(all) as never))).toEqual(expect.arrayContaining(added));
  // A plan read needs both of get_plan's collections; without them it is not offered.
  const partial = await names(await connect(backend(["runs", "plans"]) as never));
  expect(partial).not.toContain("get_plan");
  expect(partial).not.toContain("list_agents");
  // Without the draft method advertised, no draft tool.
  const withoutDrafts = await names(
    await connect(backend(all, ["operator.discover", "operator.page", "runs.dryRunReport"]) as never),
  );
  expect(withoutDrafts).toContain("get_dry_run_report");
  expect(withoutDrafts).not.toContain("get_workflow_draft");
});

it("reads one plan's items through get_plan when it names the plan, and the plans when it does not", async () => {
  const call = vi.fn(async (operation: string, _input?: unknown) =>
    operation === "discover" ? discovery(["plans", "planItems"]) : page,
  );
  const client = await connect({ call } as never);
  await client.callTool({ name: "get_plan", arguments: { target } });
  await client.callTool({ name: "get_plan", arguments: { target, planId: "sso" } });
  const pages = call.mock.calls.filter(([operation]) => operation === "page").map(([, input]) => input);
  expect(pages).toEqual([
    { target, limit: 50, collection: "plans" },
    { target, planId: "sso", limit: 50, collection: "planItems" },
  ]);
});

it("answers list_daemons from discovery: this daemon alone, as here", async () => {
  const call = vi.fn(async (operation: string) => (operation === "discover" ? discovery([]) : undefined));
  const client = await connect({ call } as never);
  const result = await client.callTool({ name: "list_daemons", arguments: {} });
  expect(result.structuredContent).toEqual({
    daemons: [
      {
        id: "here",
        link: "here",
        target,
        reachable: true,
        lastHeardAt: stamp,
        protocol: PROTOCOL_VERSION,
        orreryVersion: "test",
      },
    ],
    asOf: stamp,
  });
  expect(call.mock.calls.every(([operation]) => operation === "discover")).toBe(true);
});

it("checks a draft read's target against discovery and sends the daemon method none", async () => {
  const bodies: { method: string; params: unknown }[] = [];
  const fetch = vi.fn(async (_url: URL, init: RequestInit) => {
    const request = JSON.parse(init.body as string) as { id: string; method: string; params: unknown };
    bodies.push(request);
    const result =
      request.method === "operator.discover" ? discovery([]) : { draft: null, layout: { graphs: {} }, editable: true };
    return new Response(JSON.stringify({ kind: "response", id: request.id, ok: true, result }));
  });
  const backend = new DaemonOperatorBackend({
    endpoint: "http://127.0.0.1:1/rpc",
    credential: async () => "token",
    fetch: fetch as never,
  });
  const client = await connect(backend);
  const wrong = await client.callTool({
    name: "get_workflow_draft",
    arguments: { target: { ...target, instanceId: crypto.randomUUID() }, workflowId: "deploy" },
  });
  expect(JSON.stringify(wrong)).toContain("RUN_STATE");
  expect(bodies.some((b) => b.method === "workflowDrafts.get")).toBe(false);
  const read = await client.callTool({ name: "get_workflow_draft", arguments: { target, workflowId: "deploy" } });
  expect(read.structuredContent).toEqual({ draft: null, layout: { graphs: {} }, editable: true });
  expect(bodies.find((b) => b.method === "workflowDrafts.get")?.params).toEqual({ workflowId: "deploy" });
});
