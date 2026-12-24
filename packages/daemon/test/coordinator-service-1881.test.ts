/**
 * The coordinator service and its host session (#1881) over the real daemon, transport and guard,
 * with the scripted coordinator agent (`@orrery/testing`) behind the in-process tool transport.
 * Synthetic credentials only.
 */
import { chmod, mkdtemp, rm, readdir, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  AgentRegistry,
  LocalHost,
  openClaudeSdkSession,
  type AgentSession,
  type OpenSessionOptions,
} from "@orrery/agents";
import { AgentSpecSchema } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import { COORDINATOR_UPDATE, CoordinatorThreadResultSchema, PROTOCOL_VERSION } from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import {
  scriptedCoordinatorFactory,
  type ScriptedCoordinatorOptions,
  type ScriptedCoordinatorRecord,
} from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { COORDINATOR_MCP_SERVER } from "../src/coordinator/index.js";
import { OperatorReadModel } from "../src/operator-read-model.js";
import { fixture } from "./fixture.js";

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

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });

interface Setup {
  script?: ScriptedCoordinatorOptions;
  /** The session factory, in place of the scripted one. */
  factory?: (options: OpenSessionOptions) => Promise<AgentSession>;
  slots?: SessionSlots;
  journal?: InMemoryCoordinatorJournal;
  agent?: string | null;
  flag?: boolean;
}

async function setup(options: Setup = {}) {
  if (options.flag === false) vi.stubEnv("ORRERY_EXPERIMENTAL", "");
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const ownerIssued = await credentials.issue({ principal: "laptop", preset: "owner" });
  const owner = ownerIssued.token;
  const other = (await credentials.issue({ principal: "desk", preset: "owner" })).token;
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: ScriptedCoordinatorRecord[] = [];
  const opened: OpenSessionOptions[] = [];
  const scripted = scriptedCoordinatorFactory({
    turns: [[{ say: "Looking." }]],
    ...options.script,
    onOpen: (record) => records.push(record),
  });
  const factory = options.factory ?? scripted;
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const slots = options.slots ?? new SessionSlots();
  const journal = options.journal ?? new InMemoryCoordinatorJournal();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity,
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          ...(options.agent === null ? {} : { agent: options.agent ?? AGENT.id }),
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
        }),
        host: {
          sessionFactory: async (o) => {
            opened.push(o);
            return factory(o);
          },
          agents: () => registry,
          slots,
          scratchRoot,
        },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
    },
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
  const thread = async (threadId: string, token = owner) =>
    CoordinatorThreadResultSchema.parse((await call(token, "coordinator.threads.get", { threadId })).result).thread;
  const openThread = async () =>
    ((await call(owner, "coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  /** Send `text` and wait for the turn it started to end. */
  const turn = async (threadId: string, text = "What is running?") => {
    const sent = await call(owner, "coordinator.send", { threadId, text });
    expect(sent.ok).toBe(true);
    const turnId = sent.result!.turnId as string;
    await vi.waitFor(async () => expect((await thread(threadId)).runningTurn).toBeUndefined(), { timeout: 5000 });
    return turnId;
  };
  const socket = async (token = owner) => {
    const ws = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      ws.once("open", resolve);
      ws.once("error", reject);
    });
    closers.push(() => ws.close());
    const updates: Record<string, unknown>[] = [];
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
      if (frame.method === COORDINATOR_UPDATE) updates.push(frame.params!);
    });
    const request = (method: string, params: unknown = {}) =>
      new Promise<Answer>((resolve) => {
        const id = nextId++;
        waiting.set(id, resolve);
        ws.send(JSON.stringify({ kind: "request", id, method, params }));
      });
    expect((await request("subscribe", {})).ok).toBe(true);
    return { request, updates };
  };
  return {
    call,
    thread,
    openThread,
    turn,
    socket,
    tokens: { owner, other },
    credentials,
    ownerCredentialId: ownerIssued.credential.id,
    events: f.stores.events,
    records,
    opened,
    slots,
    journal,
    scratchRoot,
    daemon,
  };
}

/** Hold the next runs read (`list_runs`) in the store until `release`; `started` settles once it is held. */
function holdRunsRead(events: { listRuns(): Promise<string[]> }) {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  let entered!: () => void;
  const started = new Promise<void>((resolve) => (entered = resolve));
  const original = events.listRuns.bind(events);
  vi.spyOn(events, "listRuns").mockImplementationOnce(async () => {
    entered();
    await gate;
    return original();
  });
  return { started, release };
}

/**
 * Hold the next `operator.discover` answer (the `discover_orrery` tool) after it was read under the
 * credential, until `release`. Discovery checks the credential only as it starts, so whatever
 * withholds its result afterwards is the gateway's own recheck.
 */
function holdDiscovery() {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  let entered!: () => void;
  const started = new Promise<void>((resolve) => (entered = resolve));
  // eslint-disable-next-line @typescript-eslint/unbound-method -- called below with its own `this`
  const original = OperatorReadModel.prototype.discover;
  vi.spyOn(OperatorReadModel.prototype, "discover").mockImplementationOnce(async function (this: OperatorReadModel) {
    const answer = await original.call(this);
    entered();
    await gate;
    return answer;
  });
  return { started, release };
}

/**
 * Hold the next journal append of a produced `tool.result` (one the gateway answered, not one the
 * daemon wrote as withheld) until `release`; `started` settles once it is held.
 */
function holdResultAppend(journal: InMemoryCoordinatorJournal) {
  let release!: () => void;
  const gate = new Promise<void>((resolve) => (release = resolve));
  let entered!: () => void;
  const started = new Promise<void>((resolve) => (entered = resolve));
  const original = journal.append.bind(journal);
  let held = false;
  vi.spyOn(journal, "append").mockImplementation(async (threadId, input) => {
    if (!held && input.type === "tool.result" && input.payload.outcome === "ok") {
      held = true;
      entered();
      await gate;
    }
    return original(threadId, input);
  });
  return { started, release };
}

describe("coordinator service", () => {
  it("a turn that calls list_runs streams updates and journals the call and its result", async () => {
    const s = await setup({
      script: {
        turns: [[{ say: "Checking runs. " }, { call: "list_runs", arguments: { limit: 10 } }, { say: "Done." }]],
      },
    });
    const listener = await s.socket();
    const threadId = await s.openThread();
    const turnId = await s.turn(threadId);

    const thread = await s.thread(threadId);
    expect(thread.turns).toEqual([expect.objectContaining({ id: turnId, status: "completed", cause: "message" })]);
    expect(thread.toolCalls).toHaveLength(1);
    const [call] = thread.toolCalls;
    expect(call).toMatchObject({
      turnId,
      tool: "list_runs",
      argsDigest: expect.stringMatching(/^sha256:[0-9a-f]{64}$/),
    });
    expect(call!.result).toMatchObject({ outcome: "ok", resultDigest: expect.stringMatching(/^sha256:/) });
    // Identifiers, not bodies: the fixture's runs are named, and nothing else of them is kept.
    expect(call!.result!.refs).toEqual(expect.arrayContaining(["run-parent", "run-gate"]));
    expect(JSON.stringify(thread.toolCalls)).not.toContain("workflowId");
    // The journal says the result was produced, then that it was delivered, before the turn ended.
    const events = await s.journal.read(threadId);
    const types = events.map((e) => e.type);
    expect(types.indexOf("tool.result")).toBeLessThan(types.indexOf("tool.delivered"));
    expect(types.indexOf("tool.delivered")).toBeLessThan(types.indexOf("turn.finished"));
    expect(events.find((e) => e.type === "tool.delivered")!.payload).toEqual({
      callId: call!.id,
      delivery: "delivered",
    });
    expect(thread.messages.map((m) => [m.role, m.text])).toEqual([
      ["user", "What is running?"],
      ["agent", "Checking runs. Done."],
    ]);

    // The agent was answered the page itself, read as the person.
    const record = s.records[0]!;
    expect(record.calls).toHaveLength(1);
    expect(record.calls[0]!.result.isError).toBeUndefined();
    expect(JSON.parse(record.calls[0]!.result.content[0]!.text).items.map((r: { id: string }) => r.id)).toContain(
      "run-parent",
    );

    // Streamed to the owner: the tool call and the text, for this turn.
    await vi.waitFor(() => {
      const items = listener.updates.flatMap((u) => u.updates as { kind: string }[]);
      expect(items).toEqual(
        expect.arrayContaining([
          expect.objectContaining({ kind: "tool", tool: "list_runs", callId: call!.id }),
          expect.objectContaining({ kind: "text" }),
        ]),
      );
    });
    for (const update of listener.updates) expect(update).toMatchObject({ threadId, turnId });
    const text = listener.updates
      .flatMap((u) => u.updates as { kind: string; text?: string }[])
      .filter((i) => i.kind === "text")
      .map((i) => i.text)
      .join("");
    expect(text).toBe("Checking runs. Done.");
  });

  it("opens a tool-only session: no tools of its own, deny-all, an empty scratch directory, the gateway only", async () => {
    const s = await setup();
    const threadId = await s.openThread();
    await s.turn(threadId);
    const options = s.opened[0]!;
    expect(options.ownTools).toBe("none");
    expect(options.agent.permissions).toEqual({ default: "deny", rules: [] });
    expect(options.agent.mcpServers).toEqual([]);
    expect(options.cwd).toBe(join(s.scratchRoot, threadId));
    expect(await readdir(options.cwd)).toEqual([]);
    expect(options.localMcpServers?.map((m) => m.name)).toEqual([COORDINATOR_MCP_SERVER]);
    expect(await options.askPermission?.({} as never)).toBeUndefined();
    // Reads only, and only those within the coordinator's narrowed grants. The scoped launch reads
    // (#1875) need sources this daemon has none of; host resources are never offered.
    const tools = options.localMcpServers![0]!.tools.map((t) => t.name);
    expect(tools).toEqual(expect.arrayContaining(["list_runs", "list_steps", "get_events", "discover_orrery"]));
    for (const absent of [
      "cancel_run",
      "start_workflow",
      "respond_to_approval",
      "submit_request",
      "list_launch_choices",
      "get_configuration_status",
      "get_daemon_resources",
      "preflight_launch",
    ])
      expect(tools).not.toContain(absent);
  });

  it("refuses an agent whose session keeps its own tools, and frees its slot", async () => {
    const slots = new SessionSlots();
    const s = await setup({ slots, script: { turns: [[{ say: "hi" }]], ownTools: "kept" } });
    const threadId = await s.openThread();
    await s.turn(threadId);
    const thread = await s.thread(threadId);
    expect(thread.turns[0]).toMatchObject({ status: "failed", code: "NOT_SUPPORTED" });
    expect(s.records[0]!.closed).toBe(true);
    expect(s.records[0]!.prompts).toEqual([]);
    expect(slots.reservedInUse()).toEqual({});
  });

  it("a daemon with every session slot busy still answers a coordinator turn", async () => {
    const slots = new SessionSlots(() => ({ maxAgentSessions: 1, agents: {}, hosts: {} }));
    const step = slots.tryAcquire({ agentId: "builder", hostId: "local", caps: () => ({ daemon: 1 }) });
    expect(step).toBeDefined();
    expect(slots.tryAcquire({ agentId: "builder", hostId: "local", caps: () => ({ daemon: 1 }) })).toBeUndefined();
    const s = await setup({ slots, script: { turns: [[{ call: "list_runs" }, { say: "Two runs are live." }]] } });
    const threadId = await s.openThread();
    await s.turn(threadId);
    expect((await s.thread(threadId)).turns[0]).toMatchObject({ status: "completed" });
    // Its slot is the coordinator's own: the step's cap is untouched.
    expect(slots.reservedInUse()).toEqual({ coordinator: 1 });
    expect(slots.view().inUse.total).toBe(1);
    step!.release();
  });

  it("the wire tool call answers no credential, and the session's binding ends with the session", async () => {
    const s = await setup({ script: { turns: [[{ say: "ok" }]] } });
    const threadId = await s.openThread();
    await s.turn(threadId);
    const call = { threadId, turnId: "turn_x", callId: "c1", tool: "list_runs", arguments: {} };
    // No person's credential calls a tool as the agent: the stdio host's token (#1855) is the only door.
    expect(await s.call(s.tokens.owner, "coordinator.tools.call", call)).toMatchObject({
      ok: false,
      error: { code: "NOT_SUPPORTED", details: { reason: "session-credential-required" } },
    });
    // Another principal's thread answers as one that does not exist.
    expect(await s.call(s.tokens.other, "coordinator.tools.call", call)).toMatchObject({
      ok: false,
      error: { details: { reason: "not-found" } },
    });
    // tools.list answers the owner with the gateway's tools.
    const listed = await s.call(s.tokens.owner, "coordinator.tools.list", { threadId });
    expect((listed.result!.tools as { name: string }[]).map((t) => t.name)).toContain("list_runs");

    // Outside a turn the binding refuses; once the session is stopped it refuses for good.
    const server = s.opened[0]!.localMcpServers![0]!;
    const between = await server.call("list_runs", {}, new AbortController().signal);
    expect(between.isError).toBe(true);
    expect(await s.call(s.tokens.owner, "coordinator.stop")).toMatchObject({ ok: true, result: { sessionsClosed: 1 } });
    const after = await server.call("list_runs", {}, new AbortController().signal);
    expect(after).toMatchObject({ isError: true });
    expect(after.content[0]!.text).toContain("ended");
    expect((await s.thread(threadId)).toolCalls).toEqual([]);
  });

  it("cancels a running turn", async () => {
    const s = await setup({ script: { turns: [[{ say: "thinking" }, { hang: true }]] } });
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "wait" });
    const turnId = sent.result!.turnId as string;
    await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1));
    expect(await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "again" })).toMatchObject({
      ok: false,
      error: { details: { reason: "turn-running" } },
    });
    // Another turn id touches nothing.
    expect(await s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId, turnId: "turn_other" })).toMatchObject({
      ok: true,
      result: { cancelled: false, reason: "unknown" },
    });
    expect(await s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId, turnId })).toMatchObject({
      ok: true,
      result: { cancelled: true, turnId, turnStatus: "cancelled" },
    });
    expect((await s.thread(threadId)).turns[0]).toMatchObject({ id: turnId, status: "cancelled" });
  });

  it("stops only the caller's own sessions and turns, and counts only those", async () => {
    const s = await setup({ script: { turns: [[{ say: "thinking" }, { hang: true }]] } });
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "wait" });
    const turnId = sent.result!.turnId as string;
    await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1));
    // Another principal with a thread of their own stops nothing of the owner's, and hears no count of it.
    expect((await s.call(s.tokens.other, "coordinator.threads.open", {})).ok).toBe(true);
    expect(await s.call(s.tokens.other, "coordinator.stop")).toMatchObject({
      ok: true,
      result: { sessionsClosed: 0, turnsCancelled: 0, mandatesEnded: 0 },
    });
    expect((await s.thread(threadId)).runningTurn).toBe(turnId);
    // The owner's own stop ends them.
    expect(await s.call(s.tokens.owner, "coordinator.stop")).toMatchObject({
      ok: true,
      result: { sessionsClosed: 1, turnsCancelled: 1 },
    });
    expect((await s.thread(threadId)).turns[0]).toMatchObject({ id: turnId, status: "cancelled" });
  });

  it("journals the agent's writes under the session its turn was started for", async () => {
    const s = await setup({ script: { turns: [[{ call: "list_runs" }, { say: "done" }]] } });
    const threadId = await s.openThread();
    await s.turn(threadId);
    const events = await s.journal.read(threadId);
    const started = events.find((e) => e.type === "turn.started")!;
    const session = (started.payload as { sessionId: string }).sessionId;
    expect(session).toMatch(/^sess_/);
    const agentEvents = events.filter((e) => e.origin.kind === "agent");
    expect(agentEvents.map((e) => e.type)).toEqual(["tool.called", "message.agent"]);
    for (const e of agentEvents) expect(e.origin).toMatchObject({ kind: "agent", sessionId: session });
  });

  it("a fresh session is primed from the journal; a loaded one is not", async () => {
    for (const loads of [false, true]) {
      const s = await setup({ script: { turns: [[{ say: "first" }], [{ say: "second" }]], loads } });
      const threadId = await s.openThread();
      await s.turn(threadId, "one");
      expect(s.records[0]!.prompts[0]).toContain("You are the Orrery coordinator");
      // A request for a dashboard is answered with a proposed view where one can be proposed (#1974).
      expect(s.records[0]!.prompts[0]).toContain("your tools include propose_ui_view");
      await s.call(s.tokens.owner, "coordinator.stop");
      await s.turn(threadId, "two");
      // The thread's earlier session is asked for again.
      expect(s.opened[1]!.resumeSessionId).toBe("scripted-coordinator-1");
      const prompt = s.records[1]!.prompts[0]!;
      if (loads) expect(prompt).toBe("two");
      else expect(prompt).toMatch(/Person: one\nYou: first[\s\S]*two$/);
    }
  });

  it("restarting mid-turn marks the turn interrupted", async () => {
    const journal = new InMemoryCoordinatorJournal();
    const first = await setup({ journal, script: { turns: [[{ call: "list_runs" }, { hang: true }]] } });
    const threadId = await first.openThread();
    const sent = await first.call(first.tokens.owner, "coordinator.send", { threadId, text: "watch" });
    const turnId = sent.result!.turnId as string;
    await vi.waitFor(async () => expect((await first.thread(threadId)).toolCalls[0]?.result).toBeDefined());
    // A second daemon over the same journal, with the first never shut down: as after a kill.
    const second = await setup({ journal });
    await vi.waitFor(async () => expect((await journal.state(threadId)).thread!.runningTurn).toBeUndefined());
    const thread = (await journal.state(threadId)).thread!;
    expect(thread.turns[turnId]).toMatchObject({ status: "interrupted", code: "daemon-restart" });
    // The call it made was answered before the cut; nothing is repeated, and no session is opened.
    expect(Object.values(thread.toolCalls)).toEqual([
      expect.objectContaining({ result: expect.objectContaining({ outcome: "ok" }) }),
    ]);
    expect(second.opened).toEqual([]);
  });

  it("restarting after a result was journaled but before its delivery was records the delivery unknown", async () => {
    const journal = new InMemoryCoordinatorJournal();
    const threadId = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
    const daemon = { kind: "daemon" as const };
    const agent = { kind: "agent" as const, sessionId: "sess_1" };
    await journal.append(threadId, {
      type: "thread.opened",
      origin: { kind: "person", principal: "laptop" },
      payload: { threadId, owner: "laptop" },
    });
    await journal.append(threadId, {
      type: "message.user",
      origin: { kind: "person", principal: "laptop" },
      payload: { text: "runs?" },
    });
    await journal.append(threadId, {
      type: "turn.started",
      origin: daemon,
      payload: { turnId: "turn_1", cause: "message", sessionId: "sess_1" },
    });
    for (const callId of ["call_1", "call_2"])
      await journal.append(threadId, {
        type: "tool.called",
        origin: agent,
        payload: { turnId: "turn_1", callId, tool: "list_runs", argsDigest: `sha256:${"a".repeat(64)}` },
      });
    await journal.append(threadId, {
      type: "tool.result",
      origin: daemon,
      payload: { callId: "call_1", outcome: "ok", resultDigest: `sha256:${"b".repeat(64)}` },
    });
    await journal.append(threadId, {
      type: "tool.result",
      origin: daemon,
      payload: { callId: "call_2", outcome: "error", code: "session-ended" },
    });
    await setup({ journal });
    await vi.waitFor(async () => expect((await journal.state(threadId)).thread!.runningTurn).toBeUndefined());
    const thread = (await journal.state(threadId)).thread!;
    // Produced and never recorded as handed over: neither delivered nor withheld, but unknown.
    expect(thread.toolCalls.call_1!.delivery).toMatchObject({ outcome: "unknown", code: "interrupted" });
    // Withheld before anything was produced: nothing to deliver, so no record.
    expect(thread.toolCalls.call_2!.delivery).toBeUndefined();
    expect(thread.turns.turn_1).toMatchObject({ status: "interrupted" });
  });

  it("with the flag off the service is not mounted and opens nothing", async () => {
    const s = await setup({ flag: false });
    const hello = await s.call(s.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods as string[]).not.toContain("coordinator.send");
    expect((await s.call(s.tokens.owner, "coordinator.send", { threadId: "thr_x", text: "x" })).ok).toBe(false);
    expect(s.opened).toEqual([]);
  });

  it("without coordinator.agent a message is recorded and no turn starts", async () => {
    const s = await setup({ agent: null });
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "hello" });
    expect(sent.ok).toBe(true);
    expect(sent.result!.turnId).toBeUndefined();
    expect(s.opened).toEqual([]);
  });
  it("withholds a read that completes after its turn was cancelled, and records the call unanswered", async () => {
    const s = await setup({ script: { turns: [[{ hang: true }]] } });
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "wait" });
    const turnId = sent.result!.turnId as string;
    await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1));
    // The session asks for a harmless read, which is held in the store.
    const held = holdRunsRead(s.events);
    const server = s.opened[0]!.localMcpServers![0]!;
    const late = server.call("list_runs", {}, new AbortController().signal);
    await held.started;
    expect(await s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId, turnId })).toMatchObject({
      ok: true,
      result: { cancelled: true },
    });
    // The turn ended with the call outstanding: it is recorded unanswered, before turn.finished.
    const types = (await s.journal.read(threadId)).map((e) => e.type);
    expect(types.slice(-2)).toEqual(["tool.result", "turn.finished"]);
    const [call] = (await s.thread(threadId)).toolCalls;
    expect(call!.result).toEqual(expect.objectContaining({ outcome: "error", code: "turn-ended", refs: [] }));
    expect(call!.result!.resultDigest).toBeUndefined();

    // The read then completes: its result is not delivered, and nothing more is journaled.
    held.release();
    const answer = await late;
    expect(answer.isError).toBe(true);
    expect(answer.content[0]!.text).toContain("withheld");
    expect(answer.content[0]!.text).not.toContain("run-parent");
    expect((await s.journal.read(threadId)).map((e) => e.type)).toEqual(types);
  });

  it("withholds a read the agent is still waiting on when its turn is cancelled", async () => {
    const s = await setup({ script: { turns: [[{ call: "list_runs" }, { say: "never said" }]] } });
    const held = holdRunsRead(s.events);
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "runs?" });
    const turnId = sent.result!.turnId as string;
    await held.started;
    const cancelling = s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId, turnId });
    await vi.waitFor(async () => expect((await s.thread(threadId)).toolCalls).toHaveLength(1));
    held.release();
    expect(await cancelling).toMatchObject({ ok: true, result: { cancelled: true } });
    const thread = await s.thread(threadId);
    expect(thread.turns[0]).toMatchObject({ id: turnId, status: "cancelled" });
    expect(thread.toolCalls[0]!.result).toEqual(expect.objectContaining({ outcome: "error", code: "turn-ended" }));
    expect(thread.toolCalls[0]!.result!.resultDigest).toBeUndefined();
    const record = s.records[0]!;
    expect(record.calls[0]!.result.isError).toBe(true);
    expect(record.calls[0]!.result.content[0]!.text).not.toContain("run-parent");
  });

  for (const change of ["revoked", "rotated"] as const)
    it(`withholds a read whose owner's credential is ${change} while it runs`, async () => {
      const s = await setup({ script: { turns: [[{ hang: true }]] } });
      const threadId = await s.openThread();
      await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "wait" });
      await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1));
      const server = s.opened[0]!.localMcpServers![0]!;
      const held = holdDiscovery();
      const late = server.call("discover_orrery", {}, new AbortController().signal);
      await held.started;
      if (change === "revoked") expect(await s.credentials.revoke(s.ownerCredentialId)).toBe(true);
      else await s.credentials.rotate(s.ownerCredentialId);
      held.release();
      const answer = await late;
      expect(answer.isError).toBe(true);
      expect(answer.content[0]!.text).toContain("AUTH_INVALID");
      expect(answer.content[0]!.text).not.toContain("laptop");
      const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
      expect(call).toMatchObject({ tool: "discover_orrery" });
      expect(call.result).toEqual(expect.objectContaining({ outcome: "denied", code: "AUTH_INVALID", refs: [] }));
      expect(call.result!.resultDigest).toBeUndefined();
    });

  it.runIf(process.platform !== "win32")(
    "hosts a turn on the Claude Agent SDK route with no tools of its own, reaching the gateway in process (#1904)",
    async () => {
      // The SDK stand-in as Claude Code: it uses the coordinator's list_runs, then tries Bash.
      const standIn = fileURLToPath(new URL("../../agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url));
      const bin = await mkdtemp(join(tmpdir(), "orrery-coordinator-sdk-"));
      closers.push(() => rm(bin, { recursive: true, force: true }));
      const claude = join(bin, "claude");
      const log = join(bin, "log.jsonl");
      await writeFile(claude, `#!/bin/sh\nexec "${process.execPath}" "${standIn}" "$@"\n`);
      await chmod(claude, 0o755);
      const sdk = async (o: OpenSessionOptions) =>
        openClaudeSdkSession({
          agent: o.agent,
          hostId: o.host.id,
          cwd: o.cwd,
          preflight: {
            executable: claude,
            env: {
              PATH: process.env.PATH ?? "",
              STAND_IN_LOG: log,
              STAND_IN_INIT_SDK: "1",
              STAND_IN_SCRIPT: `mcpcall ${JSON.stringify({ server: COORDINATOR_MCP_SERVER, name: "list_runs", arguments: { limit: 5 } })}`,
            },
          },
          ...(o.ownTools === "none" ? { toolOnly: { servers: o.localMcpServers ?? [] } } : {}),
          ...(o.askPermission ? { askPermission: o.askPermission } : {}),
          ...(o.onSessionContinuity ? { onSessionContinuity: o.onSessionContinuity } : {}),
          ...(o.resumeSessionId ? { resumeSessionId: o.resumeSessionId } : {}),
          startupTimeoutMs: 10_000,
          exitGraceMs: 1_000,
        });
      const s = await setup({ factory: sdk });
      const threadId = await s.openThread();
      const turnId = await s.turn(threadId);
      const thread = await s.thread(threadId);
      expect(thread.turns[0]).toMatchObject({ id: turnId, status: "completed" });
      expect(thread.toolCalls).toEqual([
        expect.objectContaining({
          tool: "list_runs",
          result: expect.objectContaining({ outcome: "ok", refs: expect.arrayContaining(["run-parent"]) }),
        }),
      ]);
      expect(thread.messages.at(-1)).toMatchObject({ role: "agent", text: expect.stringContaining("run-parent") });
      // Opened tool-only: Claude Code with no built-in tools, told only the gateway's server name.
      const lines = (await readFile(log, "utf8"))
        .trim()
        .split("\n")
        .map(
          (l) =>
            JSON.parse(l) as {
              argv?: string[];
              env?: Record<string, string>;
              in?: { request?: Record<string, unknown> };
            },
        );
      const start = lines.find((l) => l.argv)!;
      expect(start.argv).toEqual(expect.arrayContaining(["--tools=", "--setting-sources=", "--strict-mcp-config"]));
      expect(lines.find((l) => l.in?.request?.subtype === "initialize")!.in!.request!.sdkMcpServers).toEqual([
        COORDINATOR_MCP_SERVER,
      ]);
      // No credential reaches Claude Code: neither person's token is in its environment or arguments.
      const raw = JSON.stringify({ argv: start.argv, env: start.env });
      for (const token of [s.tokens.owner, s.tokens.other]) expect(raw).not.toContain(token.split(".").at(-1)!);
    },
  );

  it("withholds a result whose owner's credential is revoked while it is being journaled", async () => {
    const s = await setup({ script: { turns: [[{ hang: true }]] } });
    const threadId = await s.openThread();
    await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "wait" });
    await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1));
    const server = s.opened[0]!.localMcpServers![0]!;
    // The read completes and passes every check; its `tool.result` append is then held.
    const held = holdResultAppend(s.journal);
    const late = server.call("list_runs", {}, new AbortController().signal);
    await held.started;
    expect(await s.credentials.revoke(s.ownerCredentialId)).toBe(true);
    held.release();
    const answer = await late;
    expect(answer.isError).toBe(true);
    expect(answer.content[0]!.text).toContain("AUTH_INVALID");
    expect(answer.content[0]!.text).not.toContain("run-parent");
    // Produced, and recorded as such; then recorded withheld, never delivered.
    await vi.waitFor(async () =>
      expect(Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!.delivery).toBeDefined(),
    );
    const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
    expect(call.result).toMatchObject({ outcome: "ok", resultDigest: expect.stringMatching(/^sha256:/) });
    expect(call.delivery).toMatchObject({ outcome: "withheld", code: "AUTH_INVALID" });
  });

  it("withholds a result whose session is stopped while it is being journaled, and the turn waits for it", async () => {
    const s = await setup({ script: { turns: [[{ hang: true }]] } });
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "wait" });
    const turnId = sent.result!.turnId as string;
    await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1));
    const server = s.opened[0]!.localMcpServers![0]!;
    const held = holdResultAppend(s.journal);
    const late = server.call("list_runs", {}, new AbortController().signal);
    await held.started;
    // The owner stops everything while the result is being written: the call is still outstanding,
    // so the turn cannot finish until its delivery is settled.
    const stopping = s.call(s.tokens.owner, "coordinator.stop");
    await vi.waitFor(() => expect(s.records[0]!.closed).toBe(true));
    expect((await s.journal.state(threadId)).thread!.runningTurn).toBe(turnId);
    held.release();
    expect(await stopping).toMatchObject({ ok: true, result: { turnsCancelled: 1 } });
    const answer = await late;
    expect(answer.isError).toBe(true);
    expect(answer.content[0]!.text).toContain("withheld");
    expect(answer.content[0]!.text).not.toContain("run-parent");
    const events = await s.journal.read(threadId);
    expect(events.map((e) => e.type).slice(-3)).toEqual(["tool.result", "tool.delivered", "turn.finished"]);
    const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
    expect(call.result).toMatchObject({ outcome: "ok" });
    expect(call.delivery).toMatchObject({ outcome: "withheld", code: "turn-ended" });
    expect((await s.journal.state(threadId)).thread!.turns[turnId]).toMatchObject({ status: "cancelled" });
  });
});
