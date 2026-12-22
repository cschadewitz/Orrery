/**
 * The coordinator's thread methods over the daemon (#1880, protocol 2.83): each through the real
 * transport and guard, HTTP and the socket, with the stub service over an in-memory thread journal.
 * Synthetic credentials only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  COORDINATOR_CHANGED,
  COORDINATOR_THREAD_PAGE_BYTES,
  COORDINATOR_METHODS,
  COORDINATOR_READ_METHODS,
  COORDINATOR_WRITE_METHODS,
  CoordinatorThreadResultSchema,
  CoordinatorThreadsListResultSchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import {
  CoordinatorEventSchema,
  reduceCoordinatorThread,
  type CoordinatorEvent,
  type CoordinatorEventInput,
} from "@orrery/core";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { InMemoryCoordinatorJournal, JsonlCoordinatorJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, stubCoordinatorModel } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver, targetOf } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; details?: { reason?: string } };
};

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

/** An in-memory journal a test can seed with a whole history at once (appending 2,000 events one by one is quadratic). */
class SeededJournal extends InMemoryCoordinatorJournal {
  async seed(threadId: string, events: CoordinatorEvent[]): Promise<void> {
    reduceCoordinatorThread(events); // only a journal that replays
    await this.rewrite(threadId, () => events);
  }
}

/** Events from inputs, `seq` from 0 and one second apart, each parsed by its schema. */
function history(inputs: readonly CoordinatorEventInput[]): CoordinatorEvent[] {
  const start = Date.UTC(2026, 11, 10);
  return inputs.map((input, seq) =>
    CoordinatorEventSchema.parse({ ...input, id: `cev_${seq}`, seq, at: new Date(start + seq * 1000).toISOString() }),
  );
}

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
  const journal = new SeededJournal();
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
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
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
    expect(hello.result!.protocol).toEqual({ major: 2, minor: 164 });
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
        ["coordinator.cancelTurn", { threadId: id, turnId: "turn_1" }],
        ["coordinator.tools.list", { threadId: id }],
      ] as const) {
        const answer = await call(tokens.other, method, params);
        expect(answer.error, method).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "not-found" } });
      }
    }
    expect((await call(tokens.other, "coordinator.threads.list", {})).result!.threads).toEqual([]);
    await call(tokens.owner, "coordinator.send", { threadId, text: "only mine" });
    // The other principal hears nothing of a thread that is not theirs: its own thread's frame,
    // sent after the owner's write, is the first and only one it hears.
    const theirs = CoordinatorThreadResultSchema.parse((await listener.request("coordinator.threads.open", {})).result)
      .thread.id;
    await vi.waitFor(() => expect(listener.changed.length).toBeGreaterThan(0));
    expect(listener.changed.map((frame) => frame.threadId)).toEqual([theirs]);
  });

  it("answers the stub's turn, stop and tool methods without an agent", async () => {
    const { call, tokens } = await setup();
    const threadId = CoordinatorThreadResultSchema.parse(
      (await call(tokens.owner, "coordinator.threads.open", {})).result,
    ).thread.id;
    expect((await call(tokens.owner, "coordinator.cancelTurn", { threadId, turnId: "turn_1" })).result).toMatchObject({
      threadId,
      turnId: "turn_1",
      cancelled: false,
      reason: "unknown",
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

  it("cancels only the turn it names, and says why when that turn is no longer running", async () => {
    const { call, tokens, journal } = await setup();
    const threadId = "thr_01JF0000000000000000000001";
    const person = { kind: "person" as const, principal: "laptop" };
    const daemon = { kind: "daemon" as const };
    await journal.seed(
      threadId,
      history([
        { type: "thread.opened", origin: person, payload: { threadId, owner: "laptop" } },
        { type: "message.user", origin: person, payload: { text: "first" } },
        { type: "turn.started", origin: daemon, payload: { turnId: "turn_1", cause: "message", sessionId: "ses_1" } },
        { type: "turn.finished", origin: daemon, payload: { turnId: "turn_1", outcome: "completed" } },
        // Another client's message started a new turn before this client's Ctrl-C arrived.
        { type: "message.user", origin: person, payload: { text: "second, from another client" } },
        { type: "turn.started", origin: daemon, payload: { turnId: "turn_2", cause: "message", sessionId: "ses_1" } },
      ]),
    );
    const cancel = (turnId: string) => call(tokens.owner, "coordinator.cancelTurn", { threadId, turnId });
    // The stale cancel names turn_1: it ended, and turn_2 is left running.
    expect((await cancel("turn_1")).result).toMatchObject({
      turnId: "turn_1",
      cancelled: false,
      reason: "ended",
      turnStatus: "completed",
    });
    const read = async () =>
      CoordinatorThreadResultSchema.parse((await call(tokens.owner, "coordinator.threads.get", { threadId })).result)
        .thread;
    expect((await read()).runningTurn).toBe("turn_2");
    expect((await cancel("turn_9")).result).toMatchObject({ cancelled: false, reason: "unknown" });
    expect((await call(tokens.owner, "coordinator.cancelTurn", { threadId })).error?.code).toBeDefined();
    // Another principal cannot cancel it, and learns nothing of it.
    expect((await call(tokens.other, "coordinator.cancelTurn", { threadId, turnId: "turn_2" })).error).toMatchObject({
      code: "COORDINATOR_INVALID",
      details: { reason: "not-found" },
    });
    expect((await read()).runningTurn).toBe("turn_2");
    // Naming the running turn ends it, once.
    expect((await cancel("turn_2")).result).toMatchObject({ cancelled: true, turnStatus: "cancelled" });
    const after = await read();
    expect(after.runningTurn).toBeUndefined();
    expect(after.turns.find((t) => t.id === "turn_2")?.status).toBe("cancelled");
    expect((await cancel("turn_2")).result).toMatchObject({ cancelled: false, reason: "ended" });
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
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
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

describe("paging coordinator.threads.get", () => {
  const threadId = "thr_01JF0000000000000000000002";
  const person = { kind: "person" as const, principal: "laptop" };
  const agent = { kind: "agent" as const, sessionId: "ses_1" };
  const daemon = { kind: "daemon" as const };
  const digest = (n: number) => `sha256:${n.toString(16).padStart(64, "0")}`;
  const FAR = "2027-01-01T00:00:00.000Z";
  const LARGE = 30;
  const TURNS = 300;
  const ACTIONS = 40;

  /** Thirty 60 KB messages (two-byte characters), 300 turns with a call each, 40 actions half decided. */
  function largeJournal(): CoordinatorEventInput[] {
    const inputs: CoordinatorEventInput[] = [
      { type: "thread.opened", origin: person, payload: { threadId, owner: "laptop", title: "big" } },
    ];
    for (let i = 0; i < LARGE; i++)
      inputs.push({ type: "message.user", origin: person, payload: { text: `${i}:${"é".repeat(30_000)}` } });
    for (let t = 0; t < TURNS + ACTIONS; t++) {
      const turnId = `turn_${t}`;
      const callId = `call_${t}`;
      inputs.push({ type: "message.user", origin: person, payload: { text: `ask ${t}` } });
      inputs.push({ type: "turn.started", origin: daemon, payload: { turnId, cause: "message", sessionId: "ses_1" } });
      inputs.push({
        type: "tool.called",
        origin: agent,
        payload: { turnId, callId, tool: t < TURNS ? "runs_list" : "runs_start", argsDigest: digest(t), refs: [] },
      });
      if (t < TURNS) {
        inputs.push({ type: "tool.result", origin: daemon, payload: { callId, outcome: "ok", refs: [`run_${t}`] } });
        inputs.push({ type: "message.agent", origin: agent, payload: { turnId, text: `answer ${t}` } });
        inputs.push({ type: "turn.finished", origin: daemon, payload: { turnId, outcome: "completed" } });
      } else {
        const actionId = `act_${t}`;
        inputs.push({
          type: "action.proposed",
          origin: daemon,
          payload: { actionId, callId, tool: "runs_start", effect: "run", argsDigest: digest(t), expiresAt: FAR },
        });
        inputs.push({ type: "tool.result", origin: daemon, payload: { callId, outcome: "waiting", refs: [] } });
        inputs.push({ type: "turn.finished", origin: daemon, payload: { turnId, outcome: "waiting" } });
      }
    }
    // Half the actions decided later, so their calls' and actions' positions move past their turns.
    for (let t = TURNS; t < TURNS + ACTIONS; t += 2)
      inputs.push({
        type: "action.decided",
        origin: person,
        payload: { actionId: `act_${t}`, decision: "denied" },
      });
    return inputs;
  }

  type Page = ReturnType<typeof CoordinatorThreadResultSchema.parse>;
  /** Read every page from `start`, checking each against its bounds. */
  async function walk(
    get: (params: Record<string, unknown>) => Promise<{ page: Page; bytes: number }>,
    start: Record<string, unknown>,
    limit?: number,
  ) {
    const pages: Page[] = [];
    let params: Record<string, unknown> = { ...start, ...(limit !== undefined ? { limit } : {}) };
    for (let guard = 0; guard < 2_000; guard++) {
      const { page, bytes } = await get(params);
      const t = page.thread;
      const count = t.messages.length + t.turns.length + t.toolCalls.length + t.actions.length;
      expect(count).toBeLessThanOrEqual(limit ?? 200);
      expect(count).toBeGreaterThan(page.complete ? -1 : 0);
      // The items are bounded, and the whole answer with them.
      expect(bytes).toBeLessThan(COORDINATOR_THREAD_PAGE_BYTES + 4_096);
      pages.push(page);
      if (page.complete) return pages;
      params = { cursor: page.nextCursor, ...(limit !== undefined ? { limit } : {}) };
    }
    throw new Error("never completed");
  }

  /** Upsert every page's items by kind and id, as a follower does. */
  function fold(pages: Page[]) {
    const state = {
      messages: new Map<number, string>(),
      turns: new Map<string, string>(),
      toolCalls: new Map<string, string | undefined>(),
      actions: new Map<string, string>(),
    };
    for (const { thread } of pages) {
      for (const m of thread.messages) {
        expect(state.messages.has(m.seq), `message ${m.seq} twice`).toBe(false);
        state.messages.set(m.seq, m.text);
      }
      for (const t of thread.turns) state.turns.set(t.id, t.status);
      for (const c of thread.toolCalls) state.toolCalls.set(c.id, c.result?.outcome);
      for (const a of thread.actions) state.actions.set(a.id, a.status);
    }
    return state;
  }

  it("bounds every page over all four collections and reads a large journal whole by cursor", async () => {
    const { call, tokens, journal } = await setup();
    const events = history(largeJournal());
    await journal.seed(threadId, events);
    const truth = reduceCoordinatorThread(events).thread!;
    const get = async (params: Record<string, unknown>) => {
      const answer = await call(tokens.owner, "coordinator.threads.get", { threadId, ...params });
      expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
      return {
        page: CoordinatorThreadResultSchema.parse(answer.result),
        bytes: Buffer.byteLength(JSON.stringify(answer)),
      };
    };
    const expected = {
      messages: truth.messages.length,
      turns: Object.keys(truth.turns).length,
      toolCalls: Object.keys(truth.toolCalls).length,
      actions: Object.keys(truth.actions).length,
    };
    expect(Buffer.byteLength(JSON.stringify(truth))).toBeGreaterThan(3 * COORDINATOR_THREAD_PAGE_BYTES);

    // The default limit: the large messages hit the byte bound first.
    const byBytes = await walk(get, {});
    expect(byBytes.length).toBeGreaterThan(3);
    // A small limit: the count bound, with cursors inside one event's group.
    const byCount = await walk(get, {}, 7);
    for (const pages of [byBytes, byCount]) {
      const state = fold(pages);
      expect({
        messages: state.messages.size,
        turns: state.turns.size,
        toolCalls: state.toolCalls.size,
        actions: state.actions.size,
      }).toEqual(expected);
      expect([...state.messages.keys()]).toEqual(truth.messages.map((m) => m.seq));
      expect(state.actions.get(`act_${TURNS}`)).toBe("denied");
      expect(state.actions.get(`act_${TURNS + 1}`)).toBe("proposed");
      const last = pages.at(-1)!;
      expect(last.nextCursor).toBe(String(events.length - 1));
      expect(pages.slice(0, -1).every((p) => !p.complete)).toBe(true);
    }

    // Recovery: what changes after a complete page is read from its cursor, and only that.
    const cursor = byCount.at(-1)!.nextCursor;
    await call(tokens.owner, "coordinator.send", { threadId, text: "one more" });
    const more = await walk(get, { cursor });
    expect(more.flatMap((p) => p.thread.messages.map((m) => m.text))).toEqual(["one more"]);
    expect(more.flatMap((p) => [...p.thread.turns, ...p.thread.toolCalls, ...p.thread.actions])).toEqual([]);

    // Closing withdraws twenty actions in one event: they come again, changed, even split three to a page.
    const closedCursor = more.at(-1)!.nextCursor;
    expect((await call(tokens.owner, "coordinator.threads.close", { threadId })).ok).toBe(true);
    const withdrawn = await walk(get, { cursor: closedCursor }, 3);
    expect(withdrawn.length).toBeGreaterThan(6);
    const actions = withdrawn.flatMap((p) => p.thread.actions);
    expect(actions).toHaveLength(ACTIONS / 2);
    expect(new Set(actions.map((a) => a.id)).size).toBe(ACTIONS / 2);
    expect(actions.every((a) => a.status === "withdrawn" && a.changedSeq === events.length + 1)).toBe(true);

    // afterSeq starts from a journal position; both at once is refused.
    const since = await get({ afterSeq: events.length - 1 });
    expect(since.page.thread.messages.map((m) => m.text)).toEqual(["one more"]);
    const both = await call(tokens.owner, "coordinator.threads.get", { threadId, afterSeq: 1, cursor: "1" });
    expect(both.error).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "cursor" } });
    expect((await call(tokens.owner, "coordinator.threads.get", { threadId, cursor: "x y" })).ok).toBe(false);
    expect((await call(tokens.owner, "coordinator.threads.get", { threadId, limit: 501 })).ok).toBe(false);
  });

  it("gives another principal nothing for a cursor into a thread that is not theirs", async () => {
    const { call, tokens, journal } = await setup();
    await journal.seed(threadId, history(largeJournal().slice(0, 40)));
    const first = CoordinatorThreadResultSchema.parse(
      (await call(tokens.owner, "coordinator.threads.get", { threadId, limit: 5 })).result,
    );
    expect(first.complete).toBe(false);
    const unknown = await call(tokens.other, "coordinator.threads.get", {
      threadId: "thr_00000000000000000000000000",
      cursor: first.nextCursor,
    });
    for (const params of [{ cursor: first.nextCursor }, { afterSeq: -1 }, {}]) {
      const answer = await call(tokens.other, "coordinator.threads.get", { threadId, ...params });
      expect(answer.ok).toBe(false);
      expect(answer.result).toBeUndefined();
      // Exactly as a thread that does not exist answers.
      expect(answer.error).toMatchObject({ code: unknown.error!.code, details: { reason: "not-found", threadId } });
      expect(unknown.error).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "not-found" } });
      expect(JSON.stringify(answer)).not.toContain("é");
    }
  });
});

describe("the stub coordinator model's edges (#1880)", () => {
  const laptop = { principalId: "laptop" };

  /** A journal whose next append lets another writer in first, as a concurrent call would. */
  class RacingJournal extends InMemoryCoordinatorJournal {
    before: (() => Promise<unknown>) | undefined;
    override async append(...args: Parameters<InMemoryCoordinatorJournal["append"]>) {
      const before = this.before;
      this.before = undefined;
      if (before) await before();
      return super.append(...args);
    }
  }

  it("answers a close that lost to another close as closed, and a send that lost to a close as closed", async () => {
    const journal = new RacingJournal({ features: { env: { ORRERY_EXPERIMENTAL: "coordinator" } } });
    const model = stubCoordinatorModel({ journal });
    const threadId = (await model.open({}, laptop)).thread.id;
    const closeNow = () =>
      journal.append(threadId, { type: "thread.closed", origin: { kind: "person", principal: "laptop" }, payload: {} });
    journal.before = closeNow;
    expect((await model.close({ threadId }, laptop)).thread.status).toBe("closed");

    const second = (await model.open({}, laptop)).thread.id;
    journal.before = () =>
      journal.append(second, { type: "thread.closed", origin: { kind: "person", principal: "laptop" }, payload: {} });
    await expect(model.send({ threadId: second, text: "late" }, laptop)).rejects.toMatchObject({
      code: "COORDINATOR_INVALID",
      details: { reason: "closed" },
    });
  });

  it("pages the caller's threads by cursor, newest first, and skips a journal that is not its thread's", async () => {
    const journal = new SeededJournal({ features: { env: { ORRERY_EXPERIMENTAL: "coordinator" } } });
    const model = stubCoordinatorModel({ journal });
    const ids: string[] = [];
    for (let i = 0; i < 5; i++) ids.push((await model.open({ title: `t${i}` }, laptop)).thread.id);
    await model.open({}, { principalId: "desk" });
    // A copy of another thread's journal under a new id is neither listed nor readable there.
    const copy = "thr_01JF0000000000000000000009";
    await journal.seed(copy, await journal.read(ids[0]!));
    const seen: string[] = [];
    let cursor: string | undefined;
    for (let guard = 0; guard < 10; guard++) {
      const page = await model.list({ limit: 2, ...(cursor ? { cursor } : {}) }, laptop);
      expect(page.total).toBe(5);
      seen.push(...page.threads.map((t) => t.id));
      cursor = page.nextCursor;
      if (!cursor) break;
    }
    expect(new Set(seen).size).toBe(5);
    expect([...seen].sort()).toEqual([...ids].sort());
    await expect(model.get({ threadId: copy, limit: 10 }, laptop)).rejects.toMatchObject({
      details: { reason: "not-found" },
    });
  });

  it("orders and pages the list by instant, not by text, across offsets and equal instants", async () => {
    const journal = new SeededJournal({ features: { env: { ORRERY_EXPERIMENTAL: "coordinator" } } });
    const model = stubCoordinatorModel({ journal });
    const person = { kind: "person" as const, principal: "laptop" };
    const thread = (n: number) => `thr_01JF00000000000000000000${n}0`;
    // [thread, its only event's time, that time in UTC]. Text order and instant order disagree.
    const fixtures: [string, string][] = [
      [thread(1), "2026-12-10T10:00:00+05:00"], // 05:00Z, the largest string
      [thread(2), "2026-12-10T06:00:00Z"], // 06:00Z
      [thread(3), "2026-12-10T01:30:00-04:00"], // 05:30Z, the smallest string
      // One instant, three spellings: the id decides, larger first.
      [thread(4), "2026-12-10T07:00:00Z"],
      [thread(5), "2026-12-10T09:00:00+02:00"],
      [thread(6), "2026-12-10T07:00:00.000+00:00"],
      [thread(7), "2026-12-10T03:00:00-05:00"], // 08:00Z, the newest
    ];
    for (const [threadId, at] of fixtures)
      await journal.seed(threadId, [
        CoordinatorEventSchema.parse({
          id: "cev_0",
          seq: 0,
          at,
          type: "thread.opened",
          origin: person,
          payload: { threadId, owner: "laptop" },
        }),
      ]);
    const newestFirst = [thread(7), thread(6), thread(5), thread(4), thread(2), thread(3), thread(1)];

    // Every page size puts a boundary somewhere in the equal-instant group or between offsets.
    for (let limit = 1; limit <= fixtures.length; limit++) {
      const seen: string[] = [];
      let cursor: string | undefined;
      for (let guard = 0; guard <= fixtures.length; guard++) {
        const page = CoordinatorThreadsListResultSchema.parse(
          await model.list({ limit, ...(cursor ? { cursor } : {}) }, laptop),
        );
        expect(page.total).toBe(fixtures.length);
        seen.push(...page.threads.map((t) => t.id));
        cursor = page.nextCursor;
        if (!cursor) break;
      }
      expect(seen, `limit ${limit}`).toEqual(newestFirst);
    }

    // A cursor names the instant in UTC, so the same place is reached from any spelling of it.
    const first = await model.list({ limit: 2 }, laptop);
    expect(first.nextCursor).toBe(`2026-12-10T07:00:00.000Z~${thread(6)}`);
    const sameInstant = `2026-12-10T09:00:00+02:00~${thread(6)}`;
    expect((await model.list({ limit: 2, cursor: sameInstant }, laptop)).threads.map((t) => t.id)).toEqual([
      thread(5),
      thread(4),
    ]);
    await expect(model.list({ limit: 2, cursor: `2026-19-40T00:00:00Z~${thread(6)}` }, laptop)).rejects.toMatchObject({
      code: "COORDINATOR_INVALID",
      details: { reason: "cursor" },
    });
  });

  it("lists nothing on an empty store without creating the coordinator directory", async () => {
    const dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-ro-"));
    closers.push(() => rm(dir, { recursive: true, force: true }));
    const model = stubCoordinatorModel({
      journal: new JsonlCoordinatorJournal(dir, { features: { env: { ORRERY_EXPERIMENTAL: "coordinator" } } }),
    });
    expect((await model.list({ limit: 50 }, laptop)).threads).toEqual([]);
    expect(await readdir(dir)).toEqual([]);
  });

  it("names the thread, turn and call in an audit record's target, never the text", () => {
    expect(targetOf({ threadId: "thr_1", turnId: "turn_1", callId: "call_1", text: "secret plan" })).toEqual({
      threadId: "thr_1",
      turnId: "turn_1",
      callId: "call_1",
    });
  });
});
