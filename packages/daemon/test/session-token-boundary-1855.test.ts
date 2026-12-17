/**
 * The stdio shim's credential boundary (#1855, docs/peer-collaboration.md "The stdio shim's
 * credential boundary"): what a session token that leaked out of the agent's process can and cannot
 * do. It is refused from anything but a loopback peer on the TCP listener, on `/rpc` and `/socket`;
 * one participant's token never speaks for another, whatever the call names; and every token's
 * issue, binding and end is in the audit log by id, never by secret. Synthetic tokens and ids only.
 */
import type { IncomingMessage } from "node:http";
import WebSocket from "ws";
import { afterEach, describe, expect, it } from "vitest";
import { AgentRegistry, type PeerToolBinding, type PeerToolCallContext, type PeerToolHandlers } from "@orrery/agents";
import { peerRunScopeId, silentLogger, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator } from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { PEERS_TOOL_CALL_METHOD, SESSION_RPC_PATH, SESSION_TOOLS_LIST_METHOD } from "@orrery/protocol";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  SessionTokenStore,
  orchestratorResolver,
  peerParticipantSubject,
  peerShimLauncher,
  peerTokenLifecycle,
  peersToolset,
  sessionRpc,
  sessionRpcRefusal,
  sessionTokenAudit,
  startDaemon,
  type DaemonHandle,
} from "../src/index.js";

const scopeId = peerRunScopeId("run_ROOT");
const alice: PeerToolBinding = {
  scopeId,
  participantId: "ppt_0000000000000000000000000A",
  generation: 1,
  runId: "run_ROOT",
  stepRunId: "step_a",
  delegationId: "step_a",
};
const bob: PeerToolBinding = {
  scopeId,
  participantId: "ppt_0000000000000000000000000B",
  generation: 3,
  runId: "run_ROOT",
  stepRunId: "step_b",
  delegationId: "step_b",
};

/** Handlers that record which binding each call ran as. */
function recording() {
  const calls: { tool: string; args: unknown; binding: PeerToolBinding | undefined }[] = [];
  const record =
    (tool: string) =>
    async (args: unknown, context: PeerToolCallContext): Promise<{ refused: false; value: never }> => {
      calls.push({ tool, args, binding: context.binding });
      return { refused: false, value: { as: context.binding?.participantId } as never };
    };
  const handlers = {
    peers_list: record("peers_list"),
    peer_send: record("peer_send"),
    inbox_read: record("inbox_read"),
    inbox_wait: record("inbox_wait"),
    inbox_ack: record("inbox_ack"),
  } as unknown as PeerToolHandlers;
  return { calls, handlers };
}

const request = (method: string, params: unknown) => JSON.stringify({ kind: "request", id: 1, method, params });

describe("sessionRpcRefusal: a loopback peer on the TCP listener only", () => {
  const req = (remoteAddress: string | undefined, extra: Partial<IncomingMessage> = {}) =>
    ({ socket: { remoteAddress }, headers: {}, url: SESSION_RPC_PATH, ...extra }) as unknown as IncomingMessage;

  it("takes loopback, and refuses any other peer, the tailnet ingress, a browser and a query, the same way", () => {
    for (const loopback of ["127.0.0.1", "::1", "::ffff:127.0.0.1"])
      expect(sessionRpcRefusal(req(loopback), { viaIngress: false })).toBeUndefined();
    const refusals = [
      sessionRpcRefusal(req("192.0.2.10"), { viaIngress: false }),
      sessionRpcRefusal(req("100.64.0.7"), { viaIngress: false }),
      sessionRpcRefusal(req("fe80::1"), { viaIngress: false }),
      sessionRpcRefusal(req(undefined), { viaIngress: false }),
      // Loopback, but through `tailscale serve`: the real asker is elsewhere.
      sessionRpcRefusal(req("127.0.0.1"), { viaIngress: true }),
      sessionRpcRefusal(req("127.0.0.1", { headers: { origin: "http://127.0.0.1:1" } }), { viaIngress: false }),
      sessionRpcRefusal(req("127.0.0.1", { url: `${SESSION_RPC_PATH}?token=x` }), { viaIngress: false }),
      // Loopback, but the peer is a reverse proxy the daemon trusts: it relays from elsewhere.
      sessionRpcRefusal(req("127.0.0.1"), { viaIngress: false, viaTrustedProxy: true }),
      // Loopback, but something relayed it there.
      ...["x-forwarded-for", "forwarded", "via", "x-real-ip", "cf-connecting-ip", "tailscale-user-login"].map((h) =>
        sessionRpcRefusal(req("127.0.0.1", { headers: { [h]: "192.0.2.10" } }), { viaIngress: false }),
      ),
    ];
    for (const refused of refusals)
      expect(refused).toMatchObject({ status: 401, body: { error: { code: "AUTH_INVALID" } } });
    expect(new Set(refusals.map((r) => JSON.stringify(r))).size).toBe(1);
  });
});

describe("one participant's token never speaks for another", () => {
  it("binds every call to the token's own participant, whatever the arguments name", async () => {
    const tokens = new SessionTokenStore();
    const { calls, handlers } = recording();
    const rpc = { tokens, toolsets: { peers: peersToolset({ handlers, turnId: () => "turn" }) } };
    const a = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(alice, ["send", "receive"]) });
    const b = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(bob, ["send", "receive"]) });
    const call = (secret: string, tool: string, args: unknown) =>
      sessionRpc(
        secret,
        request(PEERS_TOOL_CALL_METHOD, { tool, callId: "c", arguments: args }),
        rpc,
        new AbortController().signal,
      );
    // Alice's token reads Alice's inbox and sends as Alice; an argument naming Bob as the sender
    // or the reader is not one the tools take.
    expect((await call(a.secret, "inbox_read", {})).body).toMatchObject({ ok: true, result: { isError: false } });
    expect((await call(a.secret, "peer_send", { to: [bob.participantId], body: "hi" })).body).toMatchObject({
      ok: true,
    });
    const forged = await call(a.secret, "inbox_read", { participant: bob.participantId });
    expect(forged.body).toMatchObject({ ok: true, result: { isError: true } });
    expect((await call(b.secret, "inbox_read", {})).body).toMatchObject({ ok: true, result: { isError: false } });
    expect(calls.map((c) => [c.tool, c.binding?.participantId, c.binding?.generation])).toEqual([
      ["inbox_read", alice.participantId, 1],
      ["peer_send", alice.participantId, 1],
      ["inbox_read", bob.participantId, 3],
    ]);

    // Splicing one token's id with another's secret, or swapping the ids, verifies as neither.
    const [prefix, aId, aSecret] = a.secret.split(".");
    const [, bId, bSecret] = b.secret.split(".");
    for (const spliced of [`${prefix}.${aId}.${bSecret}`, `${prefix}.${bId}.${aSecret}`]) {
      const answer = await call(spliced, "inbox_read", {});
      expect([answer.status, (answer.body as { error: { code: string } }).error.code]).toEqual([401, "AUTH_INVALID"]);
    }
    // One participant's close ends its own tokens only.
    peerTokenLifecycle(tokens)({ kind: "closed", participantId: alice.participantId, generation: 1 });
    expect((await call(a.secret, "inbox_read", {})).status).toBe(401);
    expect((await call(b.secret, "inbox_read", {})).status).toBe(200);
    expect(calls).toHaveLength(4);
  });
});

describe("a leaked token on the daemon's other paths", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  it("is refused on /rpc and on /socket, by bearer and by subprotocol, as an unknown credential", async () => {
    const orc = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: new AgentRegistry(),
      workflows: new WorkflowRegistry(),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    });
    const tokens = new SessionTokenStore();
    const audit = new MemoryAuditSink();
    const { handlers } = recording();
    daemon = await startDaemon({
      capabilities: ["runs.read"],
      orreryVersion: "test",
      source: orc,
      auth: {
        mode: "token",
        credentials: new CredentialStore(),
        ownership: new OwnershipStore(),
        resolver: orchestratorResolver(orc),
        audit,
      },
      sessionTools: { tokens, toolsets: { peers: peersToolset({ handlers, turnId: () => "turn" }) }, audit },
    });
    const { secret } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(alice, ["receive"]) });
    const rpc = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${secret}` },
      body: request("runs.list", {}),
    });
    expect(rpc.status).toBe(401);
    await rpc.body?.cancel();

    const socketUrl = daemon.url.replace(/^http/, "ws") + "/socket";
    const refused = (ws: WebSocket) =>
      new Promise<string>((resolve) => {
        ws.once("unexpected-response", (_req, res) => resolve(`http ${res.statusCode}`));
        ws.once("close", (code) => resolve(`close ${code}`));
        ws.once("open", () => resolve("open"));
        ws.once("error", () => undefined);
      });
    const byHeader = new WebSocket(socketUrl, ["orrery.v1"], { headers: { authorization: `Bearer ${secret}` } });
    const bySubprotocol = new WebSocket(socketUrl, ["orrery.v1", `orrery.bearer.${secret}`]);
    for (const ws of [byHeader, bySubprotocol]) {
      const outcome = await refused(ws);
      expect(outcome).not.toBe("open");
      ws.terminate();
    }
    // The same token is still good where it belongs: the refusals above took nothing from it.
    const listed = await fetch(`${daemon.url}${SESSION_RPC_PATH}`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${secret}` },
      body: request(SESSION_TOOLS_LIST_METHOD, {}),
    });
    expect(listed.status).toBe(200);
    await listed.body?.cancel();
    expect(JSON.stringify(audit.records)).not.toContain(secret);
  });
});

describe("a daemon behind a trusted reverse proxy", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  // Fail-closed, and documented as such: a direct local shim request from the proxy's loopback
  // address carries nothing that tells it from a relayed one, so it is refused too. This request is
  // exactly that (no relay headers, straight from 127.0.0.1), and it must stay refused.
  it("refuses /session-rpc from the proxy's loopback address, even a direct local request", async () => {
    const orc = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: new AgentRegistry(),
      workflows: new WorkflowRegistry(),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    });
    const tokens = new SessionTokenStore();
    const { handlers, calls } = recording();
    daemon = await startDaemon({
      capabilities: ["runs.read"],
      orreryVersion: "test",
      source: orc,
      auth: {
        mode: "token",
        credentials: new CredentialStore(),
        ownership: new OwnershipStore(),
        resolver: orchestratorResolver(orc),
        trustedProxies: ["127.0.0.1"],
      },
      sessionTools: { tokens, toolsets: { peers: peersToolset({ handlers, turnId: () => "turn" }) } },
    });
    const { secret } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(alice, ["receive"]) });
    const response = await fetch(`${daemon.url.replace("localhost", "127.0.0.1")}${SESSION_RPC_PATH}`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${secret}` },
      body: request(PEERS_TOOL_CALL_METHOD, { tool: "inbox_read", callId: "c", arguments: {} }),
    });
    expect(response.status).toBe(401);
    await response.body?.cancel();
    expect(calls).toHaveLength(0);
  });
});

describe("sessionTokenAudit", () => {
  it("records each token's issue, binding and end by id and reason, never its secret", async () => {
    const audit = new MemoryAuditSink();
    const tokens = new SessionTokenStore(sessionTokenAudit(audit));
    const shim = peerShimLauncher({ tokens, endpoint: () => "http://127.0.0.1:1", command: "node", args: [] });
    const launch = (await shim({ seat: { ...alice, generation: 0, can: ["receive"] } }))!;
    const secret = Object.values(launch.env).find((value) => value.startsWith("orsess1."))!;
    expect(launch.bind(2)).toBe(true);
    peerTokenLifecycle(tokens)({ kind: "generation", participantId: alice.participantId, generation: 3 });
    const other = (await shim({ seat: { ...bob, generation: 0, can: ["receive"] } }))!;
    other.release();
    tokens.issue({ toolset: "peers", subject: peerParticipantSubject(bob, ["receive"]) });
    tokens.revokeAll();
    const records = audit.records.filter((r) => r.event === "session.token");
    expect(records.map((r) => [r.operation, r.target?.subject, r.target?.generation, r.reason])).toEqual([
      ["session.token.issue", alice.participantId, "0", undefined],
      ["session.token.bind", alice.participantId, "2", undefined],
      ["session.token.revoke", alice.participantId, "2", "generation-advanced"],
      ["session.token.issue", bob.participantId, "0", undefined],
      ["session.token.revoke", bob.participantId, "0", "subject-ended"],
      ["session.token.issue", bob.participantId, "3", undefined],
      ["session.token.revoke", bob.participantId, "3", "daemon-stopped"],
    ]);
    expect(records[0]!.target).toMatchObject({
      toolset: "peers",
      subjectKind: "peer-participant",
      provisional: "true",
    });
    expect(records.every((r) => r.transport === "engine" && r.outcome === "succeeded")).toBe(true);
    const text = JSON.stringify(audit.records);
    expect(text).not.toContain(secret);
    expect(text).not.toContain(secret.split(".")[2]!);
  });
});
