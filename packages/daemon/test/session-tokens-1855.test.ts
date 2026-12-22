/**
 * Session capability tokens and `POST /session-rpc` (#1855): a token speaks for one subject at one
 * generation on one toolset, is taken only on its own path from a loopback peer for that
 * toolset's methods, and is refused everywhere else exactly as an unknown one. Synthetic tokens
 * and participants only.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SessionToolCallResult } from "@orrery/protocol";
import type { AgentSession, PeerToolBinding, PeerToolCallContext, PeerToolHandlers } from "@orrery/agents";
import { derivedPeerIdempotencyKey, peerRunScopeId, type PeerCaller, type PeerScope } from "@orrery/core";
import { JournalPeerService, LocalWorkspaceProvider, Orchestrator, PeerStepSeam } from "@orrery/engine";
import { AgentRegistry } from "@orrery/agents";
import { resolveNodeCollaboration, silentLogger, TemplateRegistry, WorkflowRegistry } from "@orrery/core";
import { InMemoryMailboxJournal, memoryStores, type MailboxJournal } from "@orrery/store";
import {
  PEERS_TOOL_CALL_METHOD,
  SESSION_DAEMON_URL_ENV,
  SESSION_RPC_PATH,
  SESSION_TOKEN_ENV,
  SESSION_TOOLS_LIST_METHOD,
} from "@orrery/protocol";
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
  startDaemon,
  type DaemonHandle,
  type SessionToolset,
} from "../src/index.js";

const binding: PeerToolBinding = {
  scopeId: peerRunScopeId("run_ROOT"),
  participantId: "ppt_0000000000000000000000000A",
  generation: 2,
  runId: "run_ROOT",
  stepRunId: "step_2",
  delegationId: "step_1",
};

describe("SessionTokenStore", () => {
  it("verifies a live token for its toolset only, and keeps no secret", () => {
    let now = Date.parse("2026-12-10T00:00:00Z");
    const tokens = new SessionTokenStore({ now: () => now, ttlMs: 1_000 });
    const { claims, secret } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(binding, ["send"]) });
    expect(secret.startsWith("orsess1.")).toBe(true);
    expect(tokens.verify(secret, "peers")).toEqual(claims);
    expect(JSON.stringify(claims)).not.toContain(secret.split(".")[2]!);
    // Tampered, truncated or a principal credential: the same refusal.
    for (const bad of [secret.slice(0, -1) + (secret.endsWith("A") ? "B" : "A"), secret.slice(0, 20), "orca1.x.y", ""])
      expect(() => tokens.verify(bad, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
    now += 999;
    expect(tokens.renew(claims.tokenId)?.expiresAt).toBe(new Date(now + 1_000).toISOString());
    now += 1_000;
    expect(() => tokens.verify(secret, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
    expect(tokens.size).toBe(0);
  });

  it("refuses a subject kind its toolset does not serve", () => {
    const tokens = new SessionTokenStore();
    expect(() =>
      tokens.issue({ toolset: "peers", subject: { kind: "coordinator-session", id: "x", generation: 1 } }),
    ).toThrow(/does not serve/);
  });

  it("revokes a participant's older generations when it advances, and all of them when it closes", async () => {
    const revoked: string[] = [];
    const tokens = new SessionTokenStore({
      onRevoke: (claims, reason) => revoked.push(`${claims.subject.generation}:${reason}`),
    });
    const service = new JournalPeerService({
      journal: new InMemoryMailboxJournal(),
      onLifecycle: peerTokenLifecycle(tokens),
    });
    const scope = { kind: "run" as const, scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: "run_ROOT", delegationId: "step_1", nodeId: "api" },
      groups: ["build-team"],
      label: "api",
      ownerPrincipalId: "owner",
      attempt: { stepRunId: "step_1" },
      can: ["receive"],
      deliveryMode: "checkpoint",
      steer: false,
      inboxTurns: 1,
    });
    const at = (generation: number) =>
      tokens.issue({
        toolset: "peers",
        subject: peerParticipantSubject({ ...binding, participantId: p.participantId, generation }, ["receive"]),
      }).secret;
    const first = at(1);
    await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: p.participantId,
      attempt: { stepRunId: "step_2" },
      deliveryMode: "checkpoint",
    });
    expect(() => tokens.verify(first, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
    const second = at(2);
    tokens.verify(second, "peers");
    await service.close({ scopeId: scope.scopeId, participantId: p.participantId, reason: "step-completed" });
    expect(() => tokens.verify(second, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
    expect(revoked).toEqual(["1:generation-advanced", "2:subject-ended"]);
  });
});

describe("POST /session-rpc", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  async function fixture(options: { turn?: string | undefined } = { turn: "turn-1" }) {
    const turn = options.turn;
    const orc = new Orchestrator({
      stores: memoryStores(),
      logger: silentLogger,
      agents: new AgentRegistry(),
      workflows: new WorkflowRegistry(),
      templates: new TemplateRegistry(),
      workspaceProvider: new LocalWorkspaceProvider(process.cwd()),
    });
    const credentials = new CredentialStore();
    const owner = await credentials.issue({ principal: "owner", preset: "owner" });
    const tokens = new SessionTokenStore();
    const audit = new MemoryAuditSink();
    const calls: { tool: string; args: unknown; context: PeerToolCallContext }[] = [];
    const record =
      (tool: string) =>
      async (args: unknown, context: PeerToolCallContext): Promise<{ refused: false; value: never }> => {
        calls.push({ tool, args, context });
        return { refused: false, value: { ok: tool } as never };
      };
    const handlers = {
      peers_list: record("peers_list"),
      peer_send: record("peer_send"),
      inbox_read: record("inbox_read"),
      inbox_wait: record("inbox_wait"),
      inbox_ack: record("inbox_ack"),
    } as unknown as PeerToolHandlers;
    daemon = await startDaemon({
      capabilities: ["runs.read"],
      orreryVersion: "test",
      source: orc,
      auth: {
        mode: "token",
        credentials,
        ownership: new OwnershipStore(),
        resolver: orchestratorResolver(orc),
        audit,
      },
      sessionTools: { tokens, toolsets: { peers: peersToolset({ handlers, turnId: () => turn }) }, audit },
    });
    const post = async (path: string, token: string, method: string, params: unknown, headers = {}) => {
      const response = await fetch(`${daemon!.url}${path}`, {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${token}`, ...headers },
        body: JSON.stringify({ kind: "request", id: 7, method, params }),
      });
      return { status: response.status, body: (await response.json()) as { ok: boolean; result?: any; error?: any } };
    };
    return { tokens, owner, post, calls, audit };
  }

  it("lists the tools the participant's grant allows and calls them as the token's participant", async () => {
    const f = await fixture();
    const { secret } = f.tokens.issue({
      toolset: "peers",
      subject: peerParticipantSubject(binding, ["receive", "send"]),
    });
    const list = await f.post(SESSION_RPC_PATH, secret, SESSION_TOOLS_LIST_METHOD, {});
    expect(list.status).toBe(200);
    expect(list.body.result.tools.map((t: { name: string }) => t.name)).toEqual([
      "peer_send",
      "inbox_read",
      "inbox_wait",
      "inbox_ack",
    ]);
    const call = await f.post(SESSION_RPC_PATH, secret, PEERS_TOOL_CALL_METHOD, {
      tool: "peer_send",
      callId: "c1",
      arguments: { to: ["ppt_0000000000000000000000000B"], body: "hi" },
    });
    expect(call.body).toMatchObject({
      ok: true,
      result: { isError: false, text: JSON.stringify({ ok: "peer_send" }) },
    });
    expect(f.calls[0]!.context).toMatchObject({ binding, turnId: "turn-1" });
    expect(f.calls[0]!.context.toolCallId).toContain(":c1");
    // Outside the grant, or malformed: a tool error, and the handler is never called.
    const listed = await f.post(SESSION_RPC_PATH, secret, PEERS_TOOL_CALL_METHOD, {
      tool: "peers_list",
      callId: "c2",
      arguments: {},
    });
    expect(listed.body.result.isError).toBe(true);
    const bad = await f.post(SESSION_RPC_PATH, secret, PEERS_TOOL_CALL_METHOD, {
      tool: "peer_send",
      callId: "c3",
      arguments: { to: "nobody" },
    });
    expect(bad.body.result.isError).toBe(true);
    expect(f.calls).toHaveLength(1);
  });

  it("refuses the token everywhere else, and anything but a live session token here, the same way", async () => {
    const f = await fixture();
    const { claims, secret } = f.tokens.issue({
      toolset: "peers",
      subject: peerParticipantSubject(binding, ["receive"]),
    });
    // Not on /rpc.
    expect((await f.post("/rpc", secret, "hello", {})).status).toBe(401);
    // Not for another method.
    const other = await f.post(SESSION_RPC_PATH, secret, "runs.list", {});
    expect([other.status, other.body.error.code]).toEqual([401, "AUTH_INVALID"]);
    // A principal credential is not a session token.
    expect((await f.post(SESSION_RPC_PATH, f.owner.token, SESSION_TOOLS_LIST_METHOD, {})).status).toBe(401);
    // Not from a browser.
    expect(
      (await f.post(SESSION_RPC_PATH, secret, SESSION_TOOLS_LIST_METHOD, {}, { origin: "http://localhost:1" })).status,
    ).toBe(401);
    // Revoked: gone.
    f.tokens.revoke(claims.tokenId, "subject-ended");
    const gone = await f.post(SESSION_RPC_PATH, secret, SESSION_TOOLS_LIST_METHOD, {});
    expect([gone.status, gone.body.error.code]).toEqual([401, "AUTH_INVALID"]);
    const sessionAudit = f.audit.records.filter((r) => r.event === "session.tool");
    expect(sessionAudit.map((r) => r.reason)).toEqual([
      "method-outside-toolset",
      "not-a-session-token",
      "token-invalid",
    ]);
    expect(JSON.stringify(f.audit.records)).not.toContain(secret);
  });

  it("passes no turn when the step has none running, so the handlers refuse", async () => {
    const f = await fixture({});
    const { secret } = f.tokens.issue({ toolset: "peers", subject: peerParticipantSubject(binding, ["receive"]) });
    await f.post(SESSION_RPC_PATH, secret, PEERS_TOOL_CALL_METHOD, { tool: "inbox_read", callId: "c", arguments: {} });
    expect(f.calls[0]!.context.turnId).toBeUndefined();
  });
});

describe("peerShimLauncher", () => {
  let daemon: DaemonHandle | undefined;
  afterEach(async () => {
    await daemon?.close();
    daemon = undefined;
  });

  it("starts no shim before the daemon listens", async () => {
    const tokens = new SessionTokenStore();
    const shim = peerShimLauncher({ tokens, endpoint: () => undefined, command: "node", args: ["cli.js"] });
    expect(await shim({ seat: { ...binding, can: ["receive"] } })).toBeUndefined();
    expect(tokens.size).toBe(0);
  });

  it("issues a provisional token that works only once bound to the generation the open reserved", async () => {
    const tokens = new SessionTokenStore();
    const shim = peerShimLauncher({ tokens, endpoint: () => "http://127.0.0.1:1", command: "node", args: [] });
    // The seat's generation is not known before the open; whatever it says, the token has none.
    const launch = (await shim({ seat: { ...binding, generation: 0, can: ["receive"] } }))!;
    const secret = launch.env[SESSION_TOKEN_ENV]!;
    expect(() => tokens.verify(secret, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
    // An advance of the participant meanwhile does not revoke it: it names no generation yet.
    peerTokenLifecycle(tokens)({ kind: "generation", participantId: binding.participantId, generation: 5 });
    expect(launch.bind(5)).toBe(true);
    expect(tokens.verify(secret, "peers").subject.generation).toBe(5);
    expect(launch.bind(6)).toBe(false);
    // Bound, it is revoked as any other: the next generation ends it.
    peerTokenLifecycle(tokens)({ kind: "generation", participantId: binding.participantId, generation: 6 });
    expect(() => tokens.verify(secret, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
  });

  it("lets a provisional token list its tools and nothing else, which the session takes as readiness", async () => {
    vi.useFakeTimers();
    try {
      const tokens = new SessionTokenStore();
      const audit = new MemoryAuditSink();
      const seen: PeerToolCallContext[] = [];
      const handlers = {
        inbox_read: async (_args: unknown, context: PeerToolCallContext) => (
          seen.push(context),
          { refused: false, value: {} }
        ),
      } as unknown as PeerToolHandlers;
      const rpc = { tokens, toolsets: { peers: peersToolset({ handlers, turnId: () => "turn-1" }) }, audit };
      const shim = peerShimLauncher({ tokens, endpoint: () => "http://127.0.0.1:1", command: "node", args: [] });
      const launch = (await shim({ seat: { ...binding, generation: 0, can: ["receive"] } }))!;
      const secret = launch.env[SESSION_TOKEN_ENV]!;
      const request = (method: string, params: unknown) =>
        sessionRpc(
          secret,
          JSON.stringify({ kind: "request", id: 1, method, params }),
          rpc,
          new AbortController().signal,
        );
      const served = launch.served(1_000);
      // A call before the open bound it: refused as an unknown token, and the handler never runs.
      const early = await request(PEERS_TOOL_CALL_METHOD, { tool: "inbox_read", callId: "c", arguments: {} });
      expect(early.status).toBe(401);
      expect(seen).toHaveLength(0);
      // A listing made with the token: allowed, and the readiness the session waits for (it shows
      // the bearer reached this endpoint, not which process held it).
      const list = await request(SESSION_TOOLS_LIST_METHOD, {});
      expect(list.body).toMatchObject({ ok: true, result: { tools: [{ name: "inbox_read" }, {}, {}] } });
      expect(await served).toBe(true);
      expect(await launch.served(0)).toBe(true);
      expect(launch.bind(binding.generation)).toBe(true);
      const call = await request(PEERS_TOOL_CALL_METHOD, { tool: "inbox_read", callId: "c", arguments: {} });
      expect(call.body).toMatchObject({ ok: true, result: { isError: false } });
      expect(seen[0]!.binding!.generation).toBe(binding.generation);
      expect(audit.records.filter((r) => r.event === "session.tool").map((r) => r.reason ?? r.outcome)).toEqual([
        "token-not-bound",
        "succeeded",
      ]);

      // Never listed: not confirmed within the wait; and revoked meanwhile: not confirmed either.
      const quiet = (await shim({ seat: { ...binding, generation: 0, can: ["receive"] } }))!;
      const waited = quiet.served(500);
      await vi.advanceTimersByTimeAsync(500);
      expect(await waited).toBe(false);
      const dropped = quiet.served(10_000);
      quiet.release();
      expect(await dropped).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("revokes the provisional token when the open fails or is cancelled", async () => {
    const revoked: string[] = [];
    const tokens = new SessionTokenStore({ onRevoke: (_claims, reason) => revoked.push(reason) });
    const shim = peerShimLauncher({ tokens, endpoint: () => "http://127.0.0.1:1", command: "node", args: [] });
    const launch = (await shim({ seat: { ...binding, generation: 0, can: ["receive"] } }))!;
    launch.release();
    launch.release();
    expect(tokens.size).toBe(0);
    expect(revoked).toEqual(["subject-ended"]);
    expect(launch.bind(2)).toBe(false);
  });

  it("keeps the token alive while the participant holds its generation, and lets it go once revoked", async () => {
    vi.useFakeTimers();
    try {
      const tokens = new SessionTokenStore({ ttlMs: 1_000 });
      const shim = peerShimLauncher({ tokens, endpoint: () => "http://127.0.0.1:1", command: "node", args: [] });
      const launch = (await shim({ seat: { ...binding, generation: 0, can: ["receive"] } }))!;
      const secret = launch.env[SESSION_TOKEN_ENV]!;
      expect(launch.bind(binding.generation)).toBe(true);
      vi.advanceTimersByTime(5_000);
      const claims = tokens.verify(secret, "peers");
      tokens.revokeSubject({ kind: claims.subject.kind, id: claims.subject.id, reason: "subject-ended" });
      vi.advanceTimersByTime(5_000);
      expect(vi.getTimerCount()).toBe(0);
      expect(() => tokens.verify(secret, "peers")).toThrow(expect.objectContaining({ code: "AUTH_INVALID" }));
    } finally {
      vi.useRealTimers();
    }
  });

  it("gives the stdio server a token for the seat in its environment only, which the daemon takes", async () => {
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
    const seen: PeerToolCallContext[] = [];
    const handlers = {
      inbox_read: async (_args: unknown, context: PeerToolCallContext) => {
        seen.push(context);
        return { refused: false, value: { messages: [] } };
      },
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
        audit,
      },
      sessionTools: {
        tokens,
        toolsets: {
          peers: peersToolset({
            handlers,
            turnId: (b) => (b.generation === binding.generation ? "turn-live" : undefined),
          }),
        },
        audit,
      },
    });
    const url = daemon.url;
    const shim = peerShimLauncher({
      tokens,
      endpoint: () => url,
      command: "/usr/bin/node",
      args: ["/opt/orrery/cli.js"],
      env: { ORRERY_EXPERIMENTAL: "peer-collaboration" },
    });
    const launch = await shim({ seat: { ...binding, generation: 0, can: ["receive"] } });
    expect(launch).toBeDefined();
    expect(launch!.bind(binding.generation)).toBe(true);
    expect(launch!.command).toBe("/usr/bin/node");
    expect(launch!.args).toEqual(["/opt/orrery/cli.js", "mcp", "--toolset", "peers"]);
    expect(launch!.env[SESSION_DAEMON_URL_ENV]).toBe(url);
    expect(launch!.env.ORRERY_EXPERIMENTAL).toBe("peer-collaboration");
    const secret = launch!.env[SESSION_TOKEN_ENV]!;
    expect(secret).toMatch(/^orsess1\./);
    // The token is in the environment only, never on the command line.
    expect(launch!.args.join(" ")).not.toContain(secret);
    const claims = tokens.verify(secret, "peers");
    expect(claims.subject).toEqual(peerParticipantSubject(binding, ["receive"]));

    const response = await fetch(`${url}${SESSION_RPC_PATH}`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${secret}` },
      body: JSON.stringify({
        kind: "request",
        id: 1,
        method: PEERS_TOOL_CALL_METHOD,
        params: { tool: "inbox_read", callId: "c1", arguments: {} },
      }),
    });
    const body = (await response.json()) as { ok: boolean; result?: { isError: boolean } };
    expect(body).toMatchObject({ ok: true, result: { isError: false } });
    expect(seen[0]).toMatchObject({ binding: { participantId: binding.participantId, generation: 2 } });
    expect(seen[0]!.turnId).toBe("turn-live");
    expect(JSON.stringify(audit.records)).not.toContain(secret);
  });
});

describe("a call in flight when its authority ends", () => {
  const deferred = <T>() => {
    let resolve!: (value: T) => void;
    let reject!: (error: unknown) => void;
    const promise = new Promise<T>((res, rej) => ((resolve = res), (reject = rej)));
    return { promise, resolve, reject };
  };
  const SECRET_RESULT = "message body only the live session may read";

  /** A fake toolset whose call waits until the test answers it. */
  function pendingToolset() {
    const started = deferred<AbortSignal>();
    const answer = deferred<SessionToolCallResult>();
    const toolset: SessionToolset = {
      list: async () => [],
      call: async (_claims, _params, signal) => {
        started.resolve(signal);
        return answer.promise;
      },
    };
    return { toolset, started: started.promise, answer };
  }

  function setup() {
    let now = Date.parse("2026-12-10T00:00:00Z");
    const tokens = new SessionTokenStore({ now: () => now, ttlMs: 60_000 });
    const audit = new MemoryAuditSink();
    const fake = pendingToolset();
    const issued = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(binding, ["receive"]) });
    const call = (tool = "inbox_read") =>
      sessionRpc(
        issued.secret,
        JSON.stringify({
          kind: "request",
          id: 9,
          method: PEERS_TOOL_CALL_METHOD,
          params: { tool, callId: "c", arguments: {} },
        }),
        { tokens, toolsets: { peers: fake.toolset }, audit },
        new AbortController().signal,
      );
    return { tokens, audit, fake, issued, call, advance: (ms: number) => (now += ms) };
  }

  const reasons = (audit: MemoryAuditSink) =>
    audit.records.filter((r) => r.event === "session.tool").map((r) => [r.outcome, r.reason]);

  it("withholds the result of a read when the participant's generation advances while it is pending", async () => {
    const t = setup();
    const answer = t.call();
    const signal = await t.fake.started;
    expect(signal.aborted).toBe(false);
    // The resumed step registers again: its older tokens are revoked, and the call's fence aborts.
    peerTokenLifecycle(t.tokens)({ kind: "generation", participantId: binding.participantId, generation: 3 });
    expect(signal.aborted).toBe(true);
    t.fake.answer.resolve({ text: SECRET_RESULT, isError: false });
    const result = await answer;
    expect(result.status).toBe(401);
    expect(result.body).toMatchObject({ id: 9, ok: false, error: { code: "AUTH_INVALID" } });
    expect(JSON.stringify(result.body)).not.toContain(SECRET_RESULT);
    expect(reasons(t.audit)).toEqual([["denied", "revoked-in-flight"]]);
  });

  it("withholds a result, or an error, when the token is revoked, closed or expires mid-call", async () => {
    // Closed: every token of the participant ends.
    const closed = setup();
    const a = closed.call();
    await closed.fake.started;
    peerTokenLifecycle(closed.tokens)({ kind: "closed", participantId: binding.participantId, generation: 2 });
    closed.fake.answer.reject(new Error(SECRET_RESULT));
    const ra = await a;
    expect([ra.status, JSON.stringify(ra.body).includes(SECRET_RESULT)]).toEqual([401, false]);

    // Expired while the call ran (nothing renewed it): no abort, but the answer is still withheld.
    const expired = setup();
    const b = expired.call();
    await expired.fake.started;
    expired.advance(60_000);
    expired.fake.answer.resolve({ text: SECRET_RESULT, isError: false });
    const rb = await b;
    expect([rb.status, JSON.stringify(rb.body).includes(SECRET_RESULT)]).toEqual([401, false]);

    // Still live at the end: released as usual, and the fence is gone.
    const live = setup();
    const c = live.call();
    await live.fake.started;
    live.fake.answer.resolve({ text: "ok", isError: false });
    expect((await c).body).toMatchObject({ ok: true, result: { text: "ok" } });
    expect(live.tokens.isLive(live.issued.claims)).toBe(true);
  });

  it("gives a call on a token that is already gone an aborted fence", () => {
    const tokens = new SessionTokenStore();
    const { claims } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(binding, ["receive"]) });
    const fence = tokens.fence(claims.tokenId);
    tokens.revoke(claims.tokenId, "owner-revoked");
    expect(fence.signal.aborted).toBe(true);
    expect(tokens.fence(claims.tokenId).signal.aborted).toBe(true);
    expect(tokens.isLive(claims)).toBe(false);
  });

  it("answers a peer call only to the turn that asked: a read pending across a turn change discloses nothing", async () => {
    let turn: string | undefined = "turn-1";
    const pending = deferred<{ refused: false; value: unknown }>();
    const seen: PeerToolCallContext[] = [];
    const read = async (_args: unknown, context: PeerToolCallContext) => (seen.push(context), pending.promise);
    const handlers = { inbox_read: read } as unknown as PeerToolHandlers;
    const toolset = peersToolset({ handlers, turnId: () => turn });
    const tokens = new SessionTokenStore();
    const { claims } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(binding, ["receive"]) });
    const call = toolset.call(
      claims,
      { tool: "inbox_read", callId: "c", arguments: {} },
      new AbortController().signal,
      () => true,
    );
    await Promise.resolve();
    expect(seen[0]).toMatchObject({ binding, turnId: "turn-1" });
    // The turn ends, and the next one starts, before the read returns.
    turn = "turn-2";
    pending.resolve({ refused: false, value: { messages: [{ body: SECRET_RESULT }] } });
    const result = await call;
    expect(result.isError).toBe(true);
    expect(result.text).not.toContain(SECRET_RESULT);
    // An aborted fence stops the call before the handler runs.
    const aborted = new AbortController();
    aborted.abort();
    const refused = await toolset.call(
      claims,
      { tool: "inbox_read", callId: "d", arguments: {} },
      aborted.signal,
      () => true,
    );
    expect(refused.isError).toBe(true);
    expect(seen).toHaveLength(1);
  });
});

describe("a shim call and the step's live turn (#1855)", () => {
  it("is tied to the turn live when it arrived: a delayed call never inherits the next turn", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
    try {
      const config = { groups: { "build-team": { maxParticipants: 8 } } };
      const resolved = resolveNodeCollaboration(config, { group: "build-team", can: ["receive"] });
      if (!resolved.ok) throw new Error("fixture");
      const seam = new PeerStepSeam({
        service: new JournalPeerService({ journal: new InMemoryMailboxJournal() }),
        collaboration: () => config,
      });
      const step = seam.forStep({
        rootRunId: "run_ROOT",
        ownerPrincipalId: "owner",
        runId: "run_ROOT",
        stepRunId: "step_1",
        delegationId: "step_1",
        nodeId: "work",
        label: "work",
        collaboration: resolved.value,
      });
      let turn: string | undefined;
      const session = {
        id: "sess_1",
        agentId: "plain-acp",
        activeTurnId: () => turn,
        servedLocalMcpServers: [],
      } as unknown as AgentSession;
      const participant = await step.opened(session, "plain-acp");
      const seat: PeerToolBinding = {
        scopeId: step.scopeId,
        participantId: step.participantId,
        generation: participant.generation,
        runId: "run_ROOT",
        stepRunId: "step_1",
        delegationId: "step_1",
      };
      const reads: { context: PeerToolCallContext; answer: (value: unknown) => void }[] = [];
      const handlers = {
        inbox_read: (_args: unknown, context: PeerToolCallContext) =>
          new Promise((resolve) => reads.push({ context, answer: (value) => resolve({ refused: false, value }) })),
      } as unknown as PeerToolHandlers;
      const toolset = peersToolset({ handlers, turnId: (b) => seam.turnOf(b) });
      const tokens = new SessionTokenStore();
      const { claims } = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(seat, ["receive"]) });
      const read = (callId: string) =>
        toolset.call(claims, { tool: "inbox_read", callId, arguments: {} }, new AbortController().signal, () => true);

      turn = "turn-a";
      const delayed = read("c1");
      await vi.waitFor(() => expect(reads).toHaveLength(1));
      expect(reads[0]!.context.turnId).toBe("turn-a");
      // turn-a ends and turn-b starts while the call is still running.
      turn = undefined;
      turn = "turn-b";
      const fresh = read("c2");
      await vi.waitFor(() => expect(reads).toHaveLength(2));
      expect(reads[1]!.context.turnId).toBe("turn-b");
      reads[0]!.answer({ messages: [{ body: "for turn-a" }] });
      reads[1]!.answer({ messages: [{ body: "for turn-b" }] });
      const [late, current] = await Promise.all([delayed, fresh]);
      expect(late.isError).toBe(true);
      expect(late.text).not.toContain("for turn-a");
      expect(current).toMatchObject({ isError: false });
      expect(current.text).toContain("for turn-b");
      // Between turns, and after the step let go of its participant, there is no turn to answer.
      turn = undefined;
      const idle = read("c3");
      await vi.waitFor(() => expect(reads).toHaveLength(3));
      expect(reads[2]!.context.turnId).toBeUndefined();
      reads[2]!.answer({});
      await idle;
      turn = "turn-c";
      step.detach();
      expect(seam.turnOf(seat)).toBeUndefined();
    } finally {
      vi.unstubAllEnvs();
    }
  });
});

describe("a write under way when its authority ends (the token fence at the durable write)", () => {
  const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };

  /**
   * A harmless deferred write: a real peer service over an in-memory journal whose appends wait at
   * a gate the test opens, so a send has passed every check before its write and is waiting to
   * land when the token is revoked. The participant's generation stays current throughout.
   */
  async function deferredWrite(options: { ttlMs?: number } = {}) {
    let now = Date.parse("2026-12-10T00:00:00Z");
    const inner = new InMemoryMailboxJournal();
    let gate: { opened: Promise<void>; open: () => void; reached: () => void; waiting: Promise<void> } | undefined;
    const journal: MailboxJournal = {
      durable: inner.durable,
      append: async (scopeId, decide, opts) => {
        const g = gate;
        if (g) {
          g.reached();
          await g.opened;
        }
        return inner.append(scopeId, decide, opts);
      },
      read: (scopeId) => inner.read(scopeId),
      state: (scopeId) => inner.state(scopeId),
      list: () => inner.list(),
    };
    const hold = () => {
      let open!: () => void;
      let reached!: () => void;
      const opened = new Promise<void>((r) => (open = r));
      const waiting = new Promise<void>((r) => (reached = r));
      gate = { opened, open, reached, waiting };
      return gate;
    };
    const service = new JournalPeerService({ journal, clock: () => now });
    const tokens = new SessionTokenStore({ now: () => now, ttlMs: options.ttlMs ?? 60_000 });
    const join = async (name: string) => {
      const p = await service.register({
        scope,
        binding: { kind: "step", runId: "run_ROOT", delegationId: `step_${name}`, nodeId: name },
        groups: ["build-team"],
        label: name,
        ownerPrincipalId: "owner",
        attempt: { stepRunId: `step_${name}` },
        can: ["send", "receive", "discover"],
        deliveryMode: "tools",
        steer: false,
        inboxTurns: 1,
      });
      return p;
    };
    const sender = await join("api");
    const recipient = await join("web");
    // The fixture's one handler: a send over the real service, as the caller the binding names.
    const handlers = {
      peer_send: async (args: { to: string[]; body: string }, context: PeerToolCallContext) => {
        const b = context.binding!;
        const caller: PeerCaller = { scopeId: b.scopeId, participantId: b.participantId, generation: b.generation };
        try {
          const sent = await service.send(caller, {
            to: args.to,
            body: args.body,
            idempotencyKey: derivedPeerIdempotencyKey(caller.participantId, caller.generation, context.toolCallId),
          });
          return { refused: false, value: { message_id: sent.messageId } };
        } catch (error) {
          return { refused: true, code: "PEER_UNAVAILABLE", text: String((error as { code?: string }).code) };
        }
      },
    } as unknown as PeerToolHandlers;
    let turn: string | undefined = "turn-1";
    const toolset = peersToolset({ handlers, turnId: () => turn });
    const senderBinding: PeerToolBinding = {
      scopeId: scope.scopeId,
      participantId: sender.participantId,
      generation: sender.generation,
      runId: "run_ROOT",
      stepRunId: "step_api",
      delegationId: "step_api",
    };
    const issued = tokens.issue({ toolset: "peers", subject: peerParticipantSubject(senderBinding, ["send"]) });
    const audit = new MemoryAuditSink();
    let n = 0;
    const send = () =>
      sessionRpc(
        issued.secret,
        JSON.stringify({
          kind: "request",
          id: 11,
          method: PEERS_TOOL_CALL_METHOD,
          params: { tool: "peer_send", callId: `c${++n}`, arguments: { to: [recipient.participantId], body: "hello" } },
        }),
        { tokens, toolsets: { peers: toolset }, audit },
        new AbortController().signal,
      );
    const messages = async () => Object.keys((await inner.state(scope.scopeId)).messages).length;
    const generation = async () => (await inner.state(scope.scopeId)).participants[sender.participantId]!.generation;
    return {
      tokens,
      issued,
      hold,
      send,
      messages,
      generation,
      senderGeneration: sender.generation,
      advance: (ms: number) => (now += ms),
      endTurn: () => (turn = "turn-2"),
      events: async () => (await inner.read(scope.scopeId)).length,
    };
  }

  it("appends nothing when the token is revoked by id while its write waits, the generation still current", async () => {
    const t = await deferredWrite();
    const before = await t.events();
    const gate = t.hold();
    const answer = t.send();
    await gate.waiting;
    t.tokens.revoke(t.issued.claims.tokenId, "owner-revoked");
    gate.open();
    const result = await answer;
    expect([result.status, (result.body as { error?: { code?: string } }).error?.code]).toEqual([401, "AUTH_INVALID"]);
    expect(await t.messages()).toBe(0);
    expect(await t.events()).toBe(before);
    expect(await t.generation()).toBe(t.senderGeneration);
  });

  it("appends nothing when the token expires while its write waits", async () => {
    const t = await deferredWrite({ ttlMs: 60_000 });
    const before = await t.events();
    const gate = t.hold();
    const answer = t.send();
    await gate.waiting;
    // No revocation event, so no abort: only the check at the write sees it.
    t.advance(60_000);
    gate.open();
    expect((await answer).status).toBe(401);
    expect(await t.messages()).toBe(0);
    expect(await t.events()).toBe(before);
    expect(await t.generation()).toBe(t.senderGeneration);
  });

  it("appends nothing when the captured turn ends while its write waits", async () => {
    const t = await deferredWrite();
    const before = await t.events();
    const gate = t.hold();
    const answer = t.send();
    await gate.waiting;
    t.endTurn();
    gate.open();
    const result = await answer;
    expect((result.body as { result?: { isError?: boolean } }).result?.isError).toBe(true);
    expect(await t.messages()).toBe(0);
    expect(await t.events()).toBe(before);
  });

  it("lands the write when the token and the turn still hold at it", async () => {
    const t = await deferredWrite();
    const gate = t.hold();
    const answer = t.send();
    await gate.waiting;
    gate.open();
    const result = await answer;
    expect(result.body).toMatchObject({ ok: true, result: { isError: false } });
    expect(await t.messages()).toBe(1);
  });
});
