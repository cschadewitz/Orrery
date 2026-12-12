/**
 * `orrery mcp --toolset peers` (#1855): the stdio server lists what the daemon says the token's
 * subject may use, forwards each call with the token, reaches only a loopback daemon, and takes
 * its token out of the environment. End to end against a real daemon's `/session-rpc`.
 */
import { afterEach, describe, expect, it } from "vitest";
import { Client } from "@modelcontextprotocol/client";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { AgentRegistry, type PeerToolBinding, type PeerToolHandlers } from "@orrery/agents";
import { peerRunScopeId, silentLogger, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import {
  CredentialStore,
  OwnershipStore,
  SessionTokenStore,
  orchestratorResolver,
  peerParticipantSubject,
  peersToolset,
  startDaemon,
  type DaemonHandle,
} from "@orrery/daemon";
import {
  createSessionToolsetServer,
  DaemonSessionBackend,
  takeSessionToken,
  type SessionToolsBackend,
} from "../src/mcp/session.js";

const closers: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
});

async function connect(backend: SessionToolsBackend) {
  const client = new Client({ name: "agent", version: "1" });
  const server = createSessionToolsetServer("peers", backend);
  const [a, b] = InMemoryTransport.createLinkedPair();
  await server.connect(a);
  await client.connect(b);
  closers.push(async () => {
    await client.close();
    await server.close();
  });
  return client;
}

describe("the session toolset stdio server", () => {
  it("takes the token once and out of the environment", () => {
    const env: NodeJS.ProcessEnv = { ORRERY_SESSION_TOKEN: "orsess1.stk_x.y", OTHER: "1" };
    expect(takeSessionToken(env)).toBe("orsess1.stk_x.y");
    expect(env).toEqual({ OTHER: "1" });
    expect(() => takeSessionToken(env)).toThrow(/session token is required/);
  });

  it("reaches only a loopback daemon over HTTP", () => {
    for (const endpoint of ["https://daemon.example:6722", "http://10.0.0.2:6722", "http://user:pw@127.0.0.1:1"])
      expect(() => new DaemonSessionBackend({ endpoint, toolset: "peers", token: "t" })).toThrow(/loopback/);
    expect(
      () => new DaemonSessionBackend({ endpoint: "http://127.0.0.1:6722", toolset: "peers", token: "t" }),
    ).not.toThrow();
  });

  it("answers a daemon it cannot reach as a tool error that says the effect is unknown", async () => {
    const client = await connect({
      list: async () => [{ name: "inbox_read", description: "read", inputSchema: { type: "object" } }],
      call: async () => {
        throw new Error("connection reset");
      },
    });
    expect((await client.listTools()).tools.map((t) => t.name)).toEqual(["inbox_read"]);
    const result = await client.callTool({ name: "inbox_read", arguments: {} });
    expect(result.isError).toBe(true);
    expect(JSON.stringify(result.content)).toContain("may or may not have taken effect");
  });
});

describe("end to end: an MCP client, the stdio server and a daemon", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  it("calls the participant's peer tools with the token alone, until the token is revoked", async () => {
    const orc = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: new AgentRegistry(),
      workflows: new WorkflowRegistry(),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    });
    const tokens = new SessionTokenStore();
    const seen: PeerToolBinding[] = [];
    const answer = async (_args: unknown, context: { binding: PeerToolBinding | undefined }) => {
      seen.push(context.binding!);
      return { refused: false as const, value: { messages: [], remaining: 0, notice: "n" } };
    };
    const handlers = {
      peers_list: answer,
      peer_send: answer,
      inbox_read: answer,
      inbox_wait: answer,
      inbox_ack: answer,
    } as unknown as PeerToolHandlers;
    daemon = await startDaemon({
      capabilities: ["runs.read"],
      orreryVersion: "test",
      source: orc,
      auth: {
        mode: "token",
        credentials: new CredentialStore(),
        ownership: new OwnershipStore(),
        resolver: orchestratorResolver(orc),
      },
      sessionTools: { tokens, toolsets: { peers: peersToolset({ handlers, turnId: () => "turn" }) } },
    });
    const binding: PeerToolBinding = {
      scopeId: peerRunScopeId("run_ROOT"),
      participantId: "ppt_0000000000000000000000000A",
      generation: 1,
      runId: "run_ROOT",
      stepRunId: "step_1",
      delegationId: "step_1",
    };
    const { claims, secret } = tokens.issue({
      toolset: "peers",
      subject: peerParticipantSubject(binding, ["discover", "send", "receive"]),
    });
    const client = await connect(new DaemonSessionBackend({ endpoint: daemon.url, toolset: "peers", token: secret }));
    expect((await client.listTools()).tools.map((t) => t.name)).toEqual([
      "peers_list",
      "peer_send",
      "inbox_read",
      "inbox_wait",
      "inbox_ack",
    ]);
    const read = await client.callTool({ name: "inbox_read", arguments: {} });
    expect(read.isError).toBeFalsy();
    expect(JSON.parse((read.content as { text: string }[])[0]!.text)).toEqual({
      messages: [],
      remaining: 0,
      notice: "n",
    });
    expect(seen).toEqual([binding]);
    tokens.revoke(claims.tokenId, "subject-ended");
    const after = await client.callTool({ name: "inbox_read", arguments: {} });
    expect(after.isError).toBe(true);
    expect(JSON.stringify(after.content)).toContain("access to its tools has ended");
    expect(seen).toHaveLength(1);
  });
});
