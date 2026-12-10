/**
 * The coordinator's thread methods over the daemon (#1880, protocol 2.83): each through the real
 * transport and guard, HTTP and the socket, with the stub service over an in-memory thread journal.
 * Synthetic credentials only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  COORDINATOR_CHANGED,
  COORDINATOR_METHODS,
  COORDINATOR_READ_METHODS,
  COORDINATOR_WRITE_METHODS,
  CoordinatorThreadResultSchema,
  CoordinatorThreadsListResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; details?: { reason?: string } };
};

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "coordinator"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { readOnly?: boolean; coordinator?: boolean } = {}) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const issue = async (principal: string, preset: "owner" | "operator" | "viewer" | "client") =>
    (await credentials.issue({ principal, preset })).token;
  const tokens = {
    owner: await issue("laptop", "owner"),
    // A second person with the grant: their threads and the owner's never meet.
    other: await issue("desk", "owner"),
    operator: await issue("ops", "operator"),
    viewer: await issue("viewer", "viewer"),
    client: await issue("bot", "client"),
    // Holds the grant by name whatever the flag says.
    holder: (
      await credentials.issue({
        principal: "holder",
        permissions: ["runs.read", "coordinator.use"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const journal = new InMemoryCoordinatorJournal();
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    ...(options.coordinator === false ? {} : { coordinatorSource: { journal } }),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  /** A socket for `token`: calls over it, and the `coordinator.changed` frames it hears. */
  const socket = async (token: string) => {
    const ws = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      ws.once("open", resolve);
      ws.once("error", reject);
    });
    closers.push(() => ws.close());
    const changed: Record<string, unknown>[] = [];
    const waiting = new Map<number, (answer: Answer) => void>();
    let nextId = 1;
    ws.on("message", (bytes: Buffer) => {
      const frame = JSON.parse(bytes.toString("utf8")) as Answer & {
        kind: string;
        id?: number;
        method?: string;
        params?: Record<string, unknown>;
      };
      if (frame.kind === "response" && frame.id !== undefined) waiting.get(frame.id)?.(frame);
      if (frame.method === COORDINATOR_CHANGED) changed.push(frame.params!);
    });
    const request = (method: string, params: unknown = {}) =>
      new Promise<Answer>((resolve) => {
        const id = nextId++;
        waiting.set(id, resolve);
        ws.send(JSON.stringify({ kind: "request", id, method, params }));
      });
    return { request, changed };
  };
  return { call, tokens, socket, journal };
}

const methodsOf = (hello: Answer) => hello.result!.methods as string[];

describe("coordinator methods", () => {
  it("with the flag off, none of the methods is listed or answered", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const { call, tokens } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.ok).toBe(true);
    for (const method of COORDINATOR_METHODS) expect(methodsOf(hello)).not.toContain(method);
    // Issued with the flag off, the owner preset holds no coordinator grant.
    expect((await call(tokens.owner, "coordinator.threads.list", {})).ok).toBe(false);
    // Even a credential naming the grant finds an unknown method, as before.
    const unknown = await call(tokens.holder, "nothing.here");
    for (const method of COORDINATOR_METHODS) {
      expect(
        methodsOf(await call(tokens.holder, "hello", { client: "test", protocol: PROTOCOL_VERSION })),
      ).not.toContain(method);
      expect(await call(tokens.holder, method, {})).toMatchObject({ ok: false, error: { code: unknown.error!.code } });
    }
  });

  it("without a coordinator source, none of the methods is listed even with the flag on", async () => {
    const { call, tokens } = await setup({ coordinator: false });
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    for (const method of COORDINATOR_METHODS) expect(methodsOf(hello)).not.toContain(method);
  });

  it("an owner opens a thread and reads it back over HTTP and the socket", async () => {
    const { call, tokens, socket } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.protocol).toEqual({ major: 2, minor: 83 });
    expect(methodsOf(hello)).toEqual(expect.arrayContaining([...COORDINATOR_METHODS]));

    const ws = await socket(tokens.owner);
    expect((await ws.request("subscribe", {})).ok).toBe(true);

    const opened = await call(tokens.owner, "coordinator.threads.open", { title: "Nightly builds" });
    expect(opened.ok, JSON.stringify(opened.error)).toBe(true);
    const thread = CoordinatorThreadResultSchema.parse(opened.result).thread;
    expect(thread).toMatchObject({ owner: "laptop", title: "Nightly builds", status: "open", messageCount: 0 });

    const sent = await call(tokens.owner, "coordinator.send", { threadId: thread.id, text: "What failed last night?" });
    expect(sent.ok, JSON.stringify(sent.error)).toBe(true);
    // The stub has no agent: the message is recorded and no turn starts.
    expect(sent.result).toMatchObject({ threadId: thread.id, seq: 1 });
    expect(sent.result!.turnId).toBeUndefined();

    const overHttp = CoordinatorThreadResultSchema.parse(
      (await call(tokens.owner, "coordinator.threads.get", { threadId: thread.id })).result,
    ).thread;
    expect(overHttp.messages).toEqual([
      expect.objectContaining({ seq: 1, role: "user", text: "What failed last night?" }),
    ]);
    expect(overHttp.lastSeq).toBe(1);

    const overSocket = await ws.request("coordinator.threads.get", { threadId: thread.id });
    expect(overSocket.ok, JSON.stringify(overSocket.error)).toBe(true);
    expect(CoordinatorThreadResultSchema.parse(overSocket.result).thread).toEqual(overHttp);
    const after = await ws.request("coordinator.threads.get", { threadId: thread.id, afterSeq: 1 });
    expect(CoordinatorThreadResultSchema.parse(after.result).thread.messages).toEqual([]);

    const listed = CoordinatorThreadsListResultSchema.parse((await ws.request("coordinator.threads.list", {})).result);
    expect(listed.threads.map((t) => t.id)).toEqual([thread.id]);
    expect(listed.total).toBe(1);

    expect(ws.changed.map((c) => [c.threadId, c.seq, c.status])).toEqual([
      [thread.id, 0, "open"],
      [thread.id, 1, "open"],
    ]);

    const closed = await call(tokens.owner, "coordinator.threads.close", { threadId: thread.id });
    expect(CoordinatorThreadResultSchema.parse(closed.result).thread.status).toBe("closed");
    // Idempotent: a closed thread is answered as it is.
    expect((await call(tokens.owner, "coordinator.threads.close", { threadId: thread.id })).ok).toBe(true);
    const refused = await call(tokens.owner, "coordinator.send", { threadId: thread.id, text: "again" });
    expect(refused.error).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "closed" } });
    await vi.waitFor(() => expect(ws.changed.at(-1)).toMatchObject({ threadId: thread.id, status: "closed" }));

    expect((await call(tokens.owner, "coordinator.threads.list", { status: "open" })).result!.threads).toEqual([]);
  });

  it("refuses a viewer, an operator and a bounded client, and lists none of the methods to them", async () => {
    const { call, tokens } = await setup();
    for (const token of [tokens.viewer, tokens.operator, tokens.client]) {
      const hello = await call(token, "hello", { client: "test", protocol: PROTOCOL_VERSION });
      for (const method of COORDINATOR_METHODS) expect(methodsOf(hello)).not.toContain(method);
      for (const method of ["coordinator.threads.list", "coordinator.threads.open", "coordinator.stop"])
        expect((await call(token, method, {})).error!.code).toBe("AUTH_FORBIDDEN");
    }
  });

  it("keeps one principal's threads from another, which answer as threads that do not exist", async () => {
    const { call, tokens, socket } = await setup();
    const listener = await socket(tokens.other);
    expect((await listener.request("subscribe", {})).ok).toBe(true);
    const opened = await call(tokens.owner, "coordinator.threads.open", {});
    const threadId = CoordinatorThreadResultSchema.parse(opened.result).thread.id;
    const unknown = "thr_00000000000000000000000000";
    for (const id of [threadId, unknown]) {
      for (const [method, params] of [
        ["coordinator.threads.get", { threadId: id }],
        ["coordinator.send", { threadId: id, text: "hi" }],
        ["coordinator.threads.close", { threadId: id }],
        ["coordinator.cancelTurn", { threadId: id }],
        ["coordinator.tools.list", { threadId: id }],
      ] as const) {
        const answer = await call(tokens.other, method, params);
        expect(answer.error, method).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "not-found" } });
      }
    }
    expect((await call(tokens.other, "coordinator.threads.list", {})).result!.threads).toEqual([]);
    await call(tokens.owner, "coordinator.send", { threadId, text: "only mine" });
    // The other principal hears nothing of a thread that is not theirs.
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(listener.changed).toEqual([]);
  });

  it("answers the stub's turn, stop and tool methods without an agent", async () => {
    const { call, tokens } = await setup();
    const threadId = CoordinatorThreadResultSchema.parse(
      (await call(tokens.owner, "coordinator.threads.open", {})).result,
    ).thread.id;
    expect((await call(tokens.owner, "coordinator.cancelTurn", { threadId })).result).toMatchObject({
      threadId,
      cancelled: false,
    });
    expect((await call(tokens.owner, "coordinator.stop", {})).result).toMatchObject({
      sessionsClosed: 0,
      turnsCancelled: 0,
      mandatesEnded: 0,
    });
    expect((await call(tokens.owner, "coordinator.tools.list", { threadId })).result).toMatchObject({ tools: [] });
    const toolCall = await call(tokens.owner, "coordinator.tools.call", {
      threadId,
      turnId: "turn_1",
      callId: "call-1",
      tool: "runs_list",
      arguments: {},
    });
    expect(toolCall.error).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "turn-not-running" } });
  });

  it("a read-only daemon lists the reads only", async () => {
    const { call, tokens } = await setup({ readOnly: true });
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(methodsOf(hello)).toEqual(expect.arrayContaining([...COORDINATOR_READ_METHODS]));
    for (const method of COORDINATOR_WRITE_METHODS) expect(methodsOf(hello)).not.toContain(method);
  });
});

describe("the coordinator grant", () => {
  it("the owner preset holds coordinator.use only while the flag is on, stored apart", async () => {
    const store = new CredentialStore();
    const on = await store.issue({ principal: "on", preset: "owner" });
    expect(on.credential.coordinatorPermissions).toEqual(["coordinator.use"]);
    expect(on.credential.permissions).not.toContain("coordinator.use");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const off = await store.issue({ principal: "off", preset: "owner" });
    expect(off.credential.coordinatorPermissions).toBeUndefined();
    expect(off.credential.permissions).not.toContain("coordinator.use");
  });

  it("is workspace-wide: a restricted scope cannot be issued it", async () => {
    const store = new CredentialStore();
    await expect(
      store.issue({ principal: "x", permissions: ["coordinator.use"], scope: { workflows: "*", runs: "owned" } }),
    ).rejects.toThrow(/whole workspace/);
  });
});
