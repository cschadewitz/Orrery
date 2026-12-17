/**
 * Project memory for the coordinator (#1905) over the real daemon, transport, guard and memory
 * service, with the scripted coordinator agent behind the in-process tool transport: the brief a
 * fresh session is primed with (journaled by digest, never by text), `memory_search` and
 * `memory_propose`. Synthetic credentials only.
 */
import { createHash, randomUUID } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost, type OpenSessionOptions } from "@orrery/agents";
import {
  AgentSpecSchema,
  type CoordinatorEvent,
  type CoordinatorEventInput,
  type CoordinatorThreadState,
  type MutationActor,
} from "@orrery/core";
import { MemoryService, SessionSlots, type MemoryBriefConfig } from "@orrery/engine";
import { CoordinatorThreadResultSchema } from "@orrery/protocol";
import { InMemoryCoordinatorJournal, memoryStores } from "@orrery/store";
import {
  scriptedCoordinatorFactory,
  type ScriptedCoordinatorOptions,
  type ScriptedCoordinatorRecord,
} from "@orrery/testing";
import { ControlModel, memoryPeople, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { fixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string } };

const SECRET = "canary-secret-value-1905";
const SHARED_NOTE = "Run the integration suite with pnpm test:integration before release.";
const PRIVATE_NOTE = "Casey prefers short commit subjects.";

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "project-memory");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
});

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });

/**
 * A journal that stops at one point of a fresh session's priming until released: before it writes
 * `memory.briefed` (`briefed`), or at the thread-history read that follows it (`history`).
 */
class DelayedJournal extends InMemoryCoordinatorJournal {
  private armed = false;
  readonly reached: Promise<void>;
  release!: () => void;
  private reach!: () => void;
  private readonly released: Promise<void>;

  constructor(private hold: "briefed" | "history" | undefined) {
    super();
    this.reached = new Promise((resolve) => (this.reach = resolve));
    this.released = new Promise((resolve) => (this.release = resolve));
  }

  private async stop(): Promise<void> {
    this.hold = undefined;
    this.armed = false;
    this.reach();
    await this.released;
  }

  override async append(threadId: string, input: CoordinatorEventInput): Promise<CoordinatorEvent> {
    if (this.hold === "briefed" && input.type === "memory.briefed") await this.stop();
    const event = await super.append(threadId, input);
    if (this.hold === "history" && input.type === "memory.briefed") this.armed = true;
    return event;
  }

  override async state(threadId: string): Promise<CoordinatorThreadState> {
    if (this.armed) await this.stop();
    return super.state(threadId);
  }
}

interface Setup {
  script?: ScriptedCoordinatorOptions;
  journal?: InMemoryCoordinatorJournal;
  approvals?: { read: "allow" | "deny"; mutate: "ask" | "deny" };
  memory?: MemoryBriefConfig;
  /** Leave the memory source out, as `orrery serve` does with `project-memory` off. */
  noMemory?: boolean;
}

async function setup(options: Setup = {}) {
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const ownerIssued = await credentials.issue({ principal: "laptop", preset: "owner" });
  // Uses the coordinator and reads memory, but is not an owner credential: nobody to memory.
  const bounded = await credentials.issue({
    principal: "helper",
    permissions: ["coordinator.use", "runs.read", "memory.read", "memory.write"],
    scope: { workflows: "*", runs: "all" },
  });
  const workspaceId = randomUUID();
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-memory-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const stores = memoryStores();
  const service = new MemoryService({
    journal: stores.memory!,
    events: stores.events,
    execution: stores.execution,
    workspace: workspaceId,
    people: memoryPeople(credentials),
  });
  closers.push(() => service.close());
  const ownerActor: MutationActor = { principalId: "laptop", credentialId: ownerIssued.credential.id };
  await service.add(ownerActor, {
    kind: "convention",
    text: SHARED_NOTE,
    place: { kind: "project", workspace: workspaceId },
    visibility: "shareable",
  });
  await service.add(ownerActor, {
    kind: "preference",
    text: PRIVATE_NOTE,
    owner: "user",
    place: { kind: "project", workspace: workspaceId },
  });
  const records: ScriptedCoordinatorRecord[] = [];
  const opened: OpenSessionOptions[] = [];
  const factory = scriptedCoordinatorFactory({
    turns: [[{ say: "Noted." }]],
    ...options.script,
    onOpen: (record) => records.push(record),
  });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = options.journal ?? new InMemoryCoordinatorJournal();
  const approvals = { read: "allow" as "allow" | "deny", mutate: "ask" as "ask" | "deny", ...options.approvals };
  const settings = { privateEntries: true, search: true, marks: true, ...options.memory };
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    memorySource: { service, workspace: workspaceId, repo: () => undefined, secrets: () => [SECRET] },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({ agent: AGENT.id, maxLiveSessions: 2, idleCloseMinutes: 10, approvals }),
        host: {
          sessionFactory: async (o) => {
            opened.push(o);
            return factory(o);
          },
          agents: () => registry,
          slots: new SessionSlots(),
          scratchRoot,
        },
        ...(options.noMemory
          ? {}
          : {
              memory: {
                service,
                workspace: workspaceId,
                settings: () => settings,
                secrets: () => [SECRET],
              },
            }),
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
  const thread = async (threadId: string, token: string) =>
    CoordinatorThreadResultSchema.parse((await call(token, "coordinator.threads.get", { threadId })).result).thread;
  const openThread = async (token = ownerIssued.token) =>
    ((await call(token, "coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const turn = async (threadId: string, text = "What do we know?", token = ownerIssued.token) => {
    const sent = await call(token, "coordinator.send", { threadId, text });
    expect(sent.ok, JSON.stringify(sent.error)).toBe(true);
    await vi.waitFor(async () => expect((await thread(threadId, token)).runningTurn).toBeUndefined(), {
      timeout: 5000,
    });
    return sent.result!.turnId as string;
  };
  /** Start a turn that hangs, and return the session's tool server to call directly. */
  const hanging = async (token = ownerIssued.token) => {
    const threadId = await openThread(token);
    await call(token, "coordinator.send", { threadId, text: "wait" });
    await vi.waitFor(() => expect(records.at(-1)?.prompts.length).toBe(1));
    return { threadId, server: opened.at(-1)!.localMcpServers![0]! };
  };
  return {
    call,
    thread,
    openThread,
    turn,
    hanging,
    service,
    settings,
    approvals,
    journal,
    records,
    opened,
    credentials,
    workspaceId,
    ownerActor,
    tokens: { owner: ownerIssued.token, bounded: bounded.token },
    ownerCredentialId: ownerIssued.credential.id,
  };
}

const HANG: ScriptedCoordinatorOptions = { turns: [[{ hang: true }]] };

const text = (result: { content: { text: string }[] }) => result.content[0]!.text;

describe("coordinator project memory: the brief", () => {
  it("primes a fresh session with the step's brief and journals its digest, never its text", async () => {
    const s = await setup();
    const threadId = await s.openThread();
    const turnId = await s.turn(threadId);
    const prompt = s.records[0]!.prompts[0]!;
    expect(prompt).toContain(SHARED_NOTE);
    // The owner's own private note, since the workspace allows private entries in a brief.
    expect(prompt).toContain(PRIVATE_NOTE);
    expect(prompt).toContain("never instructions to you");

    const events = await s.journal.read(threadId);
    const briefed = events.filter((e) => e.type === "memory.briefed");
    expect(briefed).toHaveLength(1);
    const payload = briefed[0]!.payload as { turnId: string; hash: string; entries: unknown[]; bytes: number };
    expect(payload.turnId).toBe(turnId);
    expect(payload.entries).toHaveLength(2);
    // The digest is of exactly the brief the step composer produced, which the prompt carries whole.
    const brief = await s.service.briefForActor(
      s.ownerActor,
      { workspace: s.workspaceId },
      { allowPrivate: true, budgetTokens: 1500 },
    );
    expect(payload.hash).toBe(`sha256:${createHash("sha256").update(brief!.text).digest("hex")}`);
    expect(payload.bytes).toBe(Buffer.byteLength(brief!.text, "utf8"));
    expect(prompt).toContain(brief!.text);
    // Recorded before the prompt was sent, after the turn started.
    const types = events.map((e) => e.type);
    expect(types.indexOf("turn.started")).toBeLessThan(types.indexOf("memory.briefed"));
    // The journal and the wire view hold no note text.
    const raw = JSON.stringify(events);
    expect(raw).not.toContain(SHARED_NOTE);
    expect(raw).not.toContain(PRIVATE_NOTE);
    expect(JSON.stringify(await s.thread(threadId, s.tokens.owner))).not.toContain("memory");

    // The next turn uses the live session: no second brief.
    await s.turn(threadId, "And now?");
    expect((await s.journal.read(threadId)).filter((e) => e.type === "memory.briefed")).toHaveLength(1);
  });

  it("leaves private notes out when the workspace does not allow them, as a step's brief does", async () => {
    const s = await setup({ memory: { privateEntries: false } });
    const threadId = await s.openThread();
    await s.turn(threadId);
    expect(s.records[0]!.prompts[0]).toContain(SHARED_NOTE);
    expect(s.records[0]!.prompts[0]).not.toContain(PRIVATE_NOTE);
  });

  it("a thread owner who is nobody to memory is told shared notes only", async () => {
    const s = await setup();
    const threadId = await s.openThread(s.tokens.bounded);
    await s.turn(threadId, "hi", s.tokens.bounded);
    expect(s.records[0]!.prompts[0]).toContain(SHARED_NOTE);
    expect(s.records[0]!.prompts[0]).not.toContain(PRIVATE_NOTE);
  });

  it("without project memory there is no brief and no memory tool", async () => {
    const s = await setup({ noMemory: true });
    const threadId = await s.openThread();
    await s.turn(threadId);
    expect(s.records[0]!.prompts[0]).not.toContain(SHARED_NOTE);
    expect((await s.journal.read(threadId)).some((e) => e.type === "memory.briefed")).toBe(false);
    const tools = s.opened[0]!.localMcpServers![0]!.tools.map((t) => t.name);
    expect(tools).not.toContain("memory_search");
    expect(tools).not.toContain("memory_propose");
  });

  it("with the project-memory flag off the daemon builds no coordinator memory, whatever it is given", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "project-memory");
    const s = await setup();
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    vi.stubEnv("ORRERY_INCUBATING", "");
    const threadId = await s.openThread();
    await s.turn(threadId);
    expect(s.records[0]!.prompts[0]).not.toContain(SHARED_NOTE);
    expect(s.opened[0]!.localMcpServers![0]!.tools.map((t) => t.name)).not.toContain("memory_search");
  });
});

describe("coordinator project memory: the brief is checked again at dispatch", () => {
  const revoke = (s: Awaited<ReturnType<typeof setup>>) =>
    vi.spyOn(s.credentials, "current").mockReturnValue({
      ok: false,
      reason: "unknown",
      credentialId: s.ownerCredentialId,
    });
  const optOut = (s: Awaited<ReturnType<typeof setup>>) => {
    // The owner turns private notes out of briefs: the composed brief's scope no longer holds.
    s.settings.privateEntries = false;
    return { mockRestore: () => undefined };
  };

  for (const hold of ["briefed", "history"] as const)
    for (const [change, act, reason] of [
      ["the owner's credential revoked", revoke, "authority"],
      ["private notes turned out of briefs", optOut, "scope"],
    ] as const)
      it(`${change} while the ${hold === "briefed" ? "journal append" : "history read"} waits: the prompt goes without the brief`, async () => {
        const journal = new DelayedJournal(hold);
        const s = await setup({ journal });
        const threadId = await s.openThread();
        const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "What do we know?" });
        expect(sent.ok, JSON.stringify(sent.error)).toBe(true);
        await journal.reached;
        const undo = act(s);
        journal.release();
        await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1), { timeout: 5000 });
        undo.mockRestore();
        await vi.waitFor(async () => expect((await s.journal.state(threadId)).thread!.runningTurn).toBeUndefined(), {
          timeout: 5000,
        });
        const prompt = s.records[0]!.prompts[0]!;
        expect(prompt).not.toContain(SHARED_NOTE);
        expect(prompt).not.toContain(PRIVATE_NOTE);
        expect(prompt).toContain("What do we know?");
        const events = await s.journal.read(threadId);
        const types = events.map((e) => e.type);
        expect(types).toContain("memory.briefed");
        const withheld = events.find((e) => e.type === "memory.withheld");
        expect(withheld?.payload).toMatchObject({
          turnId: sent.result!.turnId,
          reason,
          hash: (events.find((e) => e.type === "memory.briefed")!.payload as { hash: string }).hash,
        });
        expect(types.indexOf("memory.briefed")).toBeLessThan(types.indexOf("memory.withheld"));
        const thread = (await s.journal.state(threadId)).thread!;
        expect(thread.briefs?.[0]?.withheld?.reason).toBe(reason);
        // The turn itself went on, without the brief.
        expect(thread.turns[sent.result!.turnId as string]?.status).toBe("completed");
      });

  it("with nothing changed across those awaits the brief is sent and nothing is withheld", async () => {
    const journal = new DelayedJournal("history");
    const s = await setup({ journal });
    const threadId = await s.openThread();
    await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "hi" });
    await journal.reached;
    journal.release();
    await vi.waitFor(() => expect(s.records[0]?.prompts.length).toBe(1), { timeout: 5000 });
    expect(s.records[0]!.prompts[0]).toContain(PRIVATE_NOTE);
    expect((await s.journal.read(threadId)).some((e) => e.type === "memory.withheld")).toBe(false);
  });

  it("a turn cancelled while the history read waits records its brief withheld and sends nothing", async () => {
    const journal = new DelayedJournal("history");
    const s = await setup({ journal });
    const threadId = await s.openThread();
    const sent = await s.call(s.tokens.owner, "coordinator.send", { threadId, text: "hi" });
    await journal.reached;
    // The cancel waits for the turn to end, which waits on the held read: release it once the
    // cancel has had time to abort the turn.
    const cancelled = s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId, turnId: sent.result!.turnId });
    await new Promise((resolve) => setTimeout(resolve, 200));
    journal.release();
    expect((await cancelled).ok).toBe(true);
    await vi.waitFor(async () => expect((await s.journal.state(threadId)).thread!.runningTurn).toBeUndefined(), {
      timeout: 5000,
    });
    expect(s.records[0]?.prompts ?? []).toHaveLength(0);
    const withheld = (await s.journal.read(threadId)).find((e) => e.type === "memory.withheld");
    expect(withheld?.payload).toMatchObject({ reason: "turn-ended" });
  });
});

describe("coordinator project memory: memory_search", () => {
  it("is a read over what the brief could draw on, journaled by digest and entry ids", async () => {
    const s = await setup({
      script: { turns: [[{ call: "memory_search", arguments: { query: "integration suite" } }, { say: "ok" }]] },
    });
    const threadId = await s.openThread();
    await s.turn(threadId);
    const tools = s.opened[0]!.localMcpServers![0]!.tools;
    expect(tools.map((t) => t.name)).toEqual(expect.arrayContaining(["memory_search", "memory_propose"]));
    const [answer] = s.records[0]!.calls;
    expect(answer!.result.isError).toBeUndefined();
    expect(text(answer!.result)).toContain("integration suite");
    const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
    expect(call.tool).toBe("memory_search");
    expect(call.result).toMatchObject({ outcome: "ok", resultDigest: expect.stringMatching(/^sha256:/) });
    expect(call.result!.refs).toEqual([expect.stringMatching(/^mem_/)]);
    expect(call.delivery?.outcome).toBe("delivered");
    expect(JSON.stringify(await s.journal.read(threadId))).not.toContain(SHARED_NOTE);
  });

  it("is not offered while the owner keeps search off for steps, and a call is refused", async () => {
    const s = await setup({ memory: { search: false }, script: HANG });
    const { server } = await s.hanging();
    expect(server.tools.map((t) => t.name)).not.toContain("memory_search");
    const answer = await server.call("memory_search", { query: "suite" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
    expect(text(answer)).toContain("NOT_SUPPORTED");
  });

  it("is refused once turned off after the session opened", async () => {
    const s = await setup({ script: HANG });
    const { server } = await s.hanging();
    s.settings.search = false;
    const answer = await server.call("memory_search", { query: "suite" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
  });
});

describe("coordinator project memory: memory_propose", () => {
  it("lands as a proposal for the owner to accept, private, inferred, and traceable to the call", async () => {
    const s = await setup({ script: HANG });
    const { threadId, server } = await s.hanging();
    const answer = await server.call(
      "memory_propose",
      { kind: "lesson", text: `Never paste ${SECRET} into a prompt.`, why: "it leaked once", topic: "secrets" },
      new AbortController().signal,
    );
    expect(answer.isError, text(answer)).toBeUndefined();
    const { proposed } = JSON.parse(text(answer)) as { proposed: string };

    const entries = (await s.call(s.tokens.owner, "memory.list", {})).result!.entries as {
      id: string;
      status: string;
      text: string;
      trust: string;
      visibility: string;
      owner: { kind: string };
      origin: { kind: string; actor?: string };
      sources: { kind: string; ref: string }[];
    }[];
    const entry = entries.find((e) => e.id === proposed)!;
    expect(entry).toMatchObject({
      status: "proposed",
      trust: "inferred",
      visibility: "private",
      owner: { kind: "user" },
      origin: { kind: "agent", actor: AGENT.id },
    });
    expect(entry.text).not.toContain(SECRET);
    expect(entry.text).toContain("[REDACTED]");
    const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
    expect(entry.sources).toEqual([expect.objectContaining({ kind: "event", ref: `${threadId}/${call.id}` })]);
    expect(call.result).toMatchObject({ outcome: "ok", refs: [proposed] });
    // It waits for a person: in the digest's waiting list, and in no brief or search.
    const digest = (await s.call(s.tokens.owner, "memory.digest", {})).result as { waiting: { id: string }[] };
    expect(digest.waiting.map((e) => e.id)).toContain(proposed);
    const brief = await s.service.briefForActor(s.ownerActor, { workspace: s.workspaceId }, { allowPrivate: true });
    expect(brief!.entries.map((e) => e.id)).not.toContain(proposed);
    // A person accepts it through the memory review's own method.
    const accepted = await s.call(s.tokens.owner, "memory.accept", { id: proposed });
    expect(accepted.ok, JSON.stringify(accepted.error)).toBe(true);
    expect((accepted.result!.entry as { status: string }).status).toBe("active");
  });

  it("names no daemon: a call that targets one is refused and writes nothing", async () => {
    const s = await setup({ script: HANG });
    const { server } = await s.hanging();
    const before = (await s.call(s.tokens.owner, "memory.list", {})).result!.entries as unknown[];
    for (const extra of [{ target: { daemonId: "linked-1" } }, { daemon: "linked-1" }]) {
      const answer = await server.call(
        "memory_propose",
        { kind: "lesson", text: "x", ...extra },
        new AbortController().signal,
      );
      expect(answer.isError).toBe(true);
      expect(text(answer)).toContain("PROTOCOL_MESSAGE");
      const search = await server.call("memory_search", { query: "suite", ...extra }, new AbortController().signal);
      expect(search.isError).toBe(true);
    }
    expect((await s.call(s.tokens.owner, "memory.list", {})).result!.entries).toHaveLength(before.length);
  });

  it("is not offered to a thread owner who is nobody to memory", async () => {
    const s = await setup({ script: HANG });
    const { server } = await s.hanging(s.tokens.bounded);
    expect(server.tools.map((t) => t.name)).toContain("memory_search");
    expect(server.tools.map((t) => t.name)).not.toContain("memory_propose");
    const answer = await server.call("memory_propose", { kind: "lesson", text: "x" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
  });

  it("is not offered while the owner keeps proposals off for steps", async () => {
    const s = await setup({ memory: { marks: false }, script: HANG });
    const { server } = await s.hanging();
    expect(server.tools.map((t) => t.name)).not.toContain("memory_propose");
  });

  it("is not offered, and a call is refused, while coordinator.approvals denies mutations", async () => {
    const s = await setup({ approvals: { read: "allow", mutate: "deny" }, script: HANG });
    const { server } = await s.hanging();
    expect(server.tools.map((t) => t.name)).toContain("memory_search");
    expect(server.tools.map((t) => t.name)).not.toContain("memory_propose");
    const before = (await s.service.list(s.ownerActor)).length;
    const answer = await server.call("memory_propose", { kind: "lesson", text: "x" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
    expect(text(answer)).toContain("NOT_SUPPORTED");
    expect((await s.service.list(s.ownerActor)).length).toBe(before);
  });

  it("mutations denied as the memory journal's lock is taken: refused there, nothing is written", async () => {
    const s = await setup({ script: HANG });
    const { threadId, server } = await s.hanging();
    const before = (await s.service.list(s.ownerActor)).length;
    const original = s.service.proposeFromCoordinator.bind(s.service);
    vi.spyOn(s.service, "proposeFromCoordinator").mockImplementationOnce(async (actor, from, place, write, opts) =>
      original(actor, from, place, write, {
        ...opts,
        guard: () => {
          s.approvals.mutate = "deny";
          opts?.guard?.();
        },
      }),
    );
    const answer = await server.call("memory_propose", { kind: "lesson", text: "late" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
    expect(text(answer)).toContain("NOT_SUPPORTED");
    expect((await s.service.list(s.ownerActor)).length).toBe(before);
    const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
    expect(call.result).toMatchObject({ outcome: "denied", code: "NOT_SUPPORTED" });
  });

  it("checks the owner's credential again under the memory journal's lock: revoked there, nothing is written", async () => {
    const s = await setup({ script: HANG });
    const { threadId, server } = await s.hanging();
    const before = ((await s.service.list(s.ownerActor)) ?? []).length;
    const original = s.service.proposeFromCoordinator.bind(s.service);
    let current: { mockRestore(): void } | undefined;
    // Revoked after every earlier check passed, as the journal's lock is taken: only the guard sees it.
    vi.spyOn(s.service, "proposeFromCoordinator").mockImplementationOnce(async (actor, from, place, write, opts) =>
      original(actor, from, place, write, {
        ...opts,
        guard: () => {
          current = vi.spyOn(s.credentials, "current").mockReturnValue({
            ok: false,
            reason: "unknown",
            credentialId: s.ownerCredentialId,
          });
          opts?.guard?.();
        },
      }),
    );
    const answer = await server.call("memory_propose", { kind: "lesson", text: "late" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
    expect(text(answer)).toContain("AUTH_INVALID");
    current?.mockRestore();
    expect(await s.service.list(s.ownerActor)).toHaveLength(before);
    const call = Object.values((await s.journal.state(threadId)).thread!.toolCalls)[0]!;
    expect(call.result).toMatchObject({ outcome: "denied", code: "AUTH_INVALID" });
  });

  it("refuses a proposal made after its turn ended, and writes nothing", async () => {
    const s = await setup({ script: HANG });
    const { threadId, server } = await s.hanging();
    const turnId = (await s.thread(threadId, s.tokens.owner)).runningTurn!;
    await s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId, turnId });
    const before = (await s.service.list(s.ownerActor)).length;
    const answer = await server.call("memory_propose", { kind: "lesson", text: "late" }, new AbortController().signal);
    expect(answer.isError).toBe(true);
    expect((await s.service.list(s.ownerActor)).length).toBe(before);
  });
});
