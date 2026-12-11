/**
 * The published MCP `tools/list`, byte for byte, for each credential preset. Discovery is the
 * daemon's own: a credential issued from the preset, the real authorizer's method filter and the
 * real operator read model, so the tool set each preset sees is what a deployment publishes.
 *
 * The bytes hashed are the JSON-RPC result the server writes to its transport, not the client's
 * parse of it. The whole result is about 700 KB across the four presets, so the snapshot keeps its
 * digest and length, and per tool the readable parts (name, description, annotations) with a
 * digest of each schema: a change anywhere fails the digest, and the per-tool lines say where.
 *
 * Each preset is pinned twice: with the incubating `coordinator` flag off, which is what a
 * release publishes, and on (#1882), in both the daemon and the adapter. The flag is passed in
 * rather than read from the environment, so the incubating CI job checks the same bytes.
 */
import { createHash } from "node:crypto";
import { expect, it } from "vitest";
import { Client } from "@modelcontextprotocol/client";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { OperatorCollectionSchema, PROTOCOL_VERSION } from "@orrery/protocol";
import {
  Authorizer,
  CredentialStore,
  OperatorReadModel,
  OwnershipStore,
  type PresetName,
  type ResourceResolver,
} from "@orrery/daemon";
import { MCP_OPERATIONS, type AuthenticatedOperatorBackend } from "../src/mcp/contracts.js";
import { createOperatorServer } from "../src/mcp/server.js";

const target = {
  workspaceId: "40000000-0000-4000-8000-000000000001",
  instanceId: "40000000-0000-4000-8000-000000000002",
};
const resolver = {
  run: async () => undefined,
  inputRun: async () => undefined,
  artifactRun: async () => undefined,
  claimRun: async () => undefined,
  workflowExists: () => true,
} satisfies ResourceResolver;
const unused = () => Promise.reject(new Error("tools/list opens no collection"));
/** Every collection and every adapter method installed, so only the preset's grants filter. */
const collections = Object.fromEntries(OperatorCollectionSchema.options.map((c) => [c, unused]));
/**
 * The ui tools (#1973) are left out: the owner preset holds their grants only while the incubating
 * `agent-ui` flag is on in this process, which would make these bytes depend on the environment.
 * `mcp-ui-tools-1973.test.ts` pins what they publish.
 */
const methods = Object.values(MCP_OPERATIONS)
  .map((operation) => operation.method)
  .filter((method) => !method.startsWith("ui."));

const sha256 = (text: string) => createHash("sha256").update(text).digest("hex");
interface PublishedTool {
  name: string;
  description: string;
  annotations: unknown;
  inputSchema: unknown;
  outputSchema: unknown;
}

async function publishedToolsList(preset: PresetName, coordinator: boolean): Promise<{ tools: PublishedTool[] }> {
  const credentials = new CredentialStore();
  const issued = await credentials.issue({ principal: `${preset}-caller`, preset });
  const checked = credentials.current(issued.credential.id);
  if (!checked.ok) throw new Error(`fixture credential refused: ${checked.reason}`);
  const authorizer = new Authorizer({ resolver, ownership: new OwnershipStore() });
  const model = new OperatorReadModel({
    target,
    orreryVersion: "tools-list-snapshot",
    protocol: PROTOCOL_VERSION,
    current: async () => checked.principal,
    allowsRun: async () => false,
    collections,
    operations: (principal) => authorizer.permittedMethods(principal, methods),
    now: () => new Date("2026-12-01T00:00:00.000Z"),
    coordinatorReads: coordinator,
  });
  const backend: AuthenticatedOperatorBackend = {
    call: async (operation) => {
      if (operation !== "discover") throw new Error(`tools/list called ${operation}`);
      return (await model.discover()) as never;
    },
  };
  const server = createOperatorServer(backend, { features: () => coordinator });
  const client = new Client({ name: "snapshot", version: "1" });
  const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
  const written: unknown[] = [];
  const send = serverSide.send.bind(serverSide);
  serverSide.send = (message, options) => {
    written.push(message);
    return send(message, options);
  };
  await server.connect(serverSide);
  await client.connect(clientSide);
  try {
    await client.listTools();
  } finally {
    await client.close();
    await server.close();
  }
  const response = written.find(
    (m): m is { result: { tools: PublishedTool[] } } =>
      typeof m === "object" && m !== null && "result" in m && Array.isArray((m.result as { tools?: unknown }).tools),
  );
  if (!response) throw new Error("the server wrote no tools/list result");
  return response.result;
}

for (const [coordinator, flag] of [
  [false, ""],
  [true, " with the coordinator flag on"],
] as const)
  for (const preset of ["owner", "operator", "viewer", "client"] as const satisfies readonly PresetName[]) {
    it(`publishes the same tools/list for the ${preset} preset${flag}`, async () => {
      const result = await publishedToolsList(preset, coordinator);
      const bytes = JSON.stringify(result);
      expect({
        bytes: Buffer.byteLength(bytes),
        sha256: sha256(bytes),
        tools: result.tools.map((tool) => ({
          name: tool.name,
          description: tool.description,
          annotations: tool.annotations,
          inputSchema: sha256(JSON.stringify(tool.inputSchema)),
          outputSchema: sha256(JSON.stringify(tool.outputSchema)),
        })),
      }).toMatchSnapshot();
    });
  }
