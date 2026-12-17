/**
 * Workflow drafts through the coordinator (#1891; incubating flag `coordinator`, ADR 0014), end to
 * end: the scripted coordinator agent asks to open a workflow's draft through the real daemon,
 * transport, gateway and guard; the owner approves it once over the wire; that approval then covers
 * opening, editing, reviewing and dry-running the same draft, made as the person with `via` naming
 * it. The draft is a real file owned by the person, a stale revision reaches the agent as
 * `CONFIG_STALE`, discard always asks, and nothing is published. Synthetic credentials.
 */
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  type CoordinatorThread,
  TemplateRegistry,
  WorkflowRegistry,
  parseWorkflow,
  silentLogger,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, SessionSlots } from "@orrery/engine";
import {
  CoordinatorActionsListResultSchema,
  CoordinatorThreadResultSchema,
  WorkflowDraftGetResultSchema,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal, memoryStores } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorStep } from "@orrery/testing";
import { ConfigModel, ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { WorkflowDraftService } from "../src/workflow-drafts.js";
import {
  COORDINATOR_DRAFT_BOUND_METHODS,
  CoordinatorDispatchLapsed,
  CoordinatorGateway,
  draftGrant,
  type CoordinatorCallScope,
} from "../src/coordinator/index.js";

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

const GATED = `id: gated
name: Gated
version: "1"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
`;

const RENAME = { op: "setWorkflow", name: "Gated, renamed by the coordinator" };

async function setup(turns: ScriptedCoordinatorStep[][]) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-drafts-"));
  closers.push(() => rm(dir, { recursive: true, force: true }));
  await mkdir(join(dir, "workflows"));
  await writeFile(join(dir, "orrery.config.yaml"), "workflows: ['workflows/*.yaml']\ntemplates: []\n");
  await writeFile(join(dir, "workflows", "gated.yaml"), GATED);
  const config = new ConfigModel({ configDir: dir });
  const drafts = new WorkflowDraftService({
    baseDir: dir,
    readConfig: async () => {
      const view = await config.get();
      return {
        ...view,
        generation: {
          savedRevision: view.config.revision,
          activeRevision: view.config.revision,
          activeGeneration: "11111111-1111-4111-8111-111111111111",
          state: "active" as const,
          restartRequired: [],
        },
      };
    },
    exclusive: async (command) => command(),
    validationContext: () => ({}),
    applyLocked: async () => {
      throw new Error("a coordinator draft was published");
    },
  });
  const publish = vi.spyOn(drafts, "publish");
  /**
   * Holds the next call of `method` on the draft service, before it reads the draft, until released:
   * for an edit, the window between the gateway reading the draft's approval and the edit's effect.
   */
  const hold = (method: "apply" | "discard") => {
    const real = (drafts[method] as (...a: unknown[]) => Promise<unknown>).bind(drafts);
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    let reached!: () => void;
    const waiting = new Promise<void>((resolve) => (reached = resolve));
    const spy = vi.spyOn(drafts, method).mockImplementationOnce((async (...a: unknown[]) => {
      reached();
      await held;
      return real(...a);
    }) as never);
    closers.push(() => spy.mockRestore());
    return { waiting, release };
  };
  const holdEdit = () => hold("apply");
  /**
   * Holds the next dry run just after its locked source read, until released: the window between the
   * draft read the run is made from and the run's admission.
   */
  const holdDryRunAfterRead = () => {
    const real = drafts.dryRunSource.bind(drafts);
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    let reached!: () => void;
    const waiting = new Promise<void>((resolve) => (reached = resolve));
    const spy = vi.spyOn(drafts, "dryRunSource").mockImplementationOnce(async (...a) => {
      const source = await real(...a);
      reached();
      await held;
      return source;
    });
    closers.push(() => spy.mockRestore());
    return { waiting, release };
  };
  // Changed mid-call by a test: the approvals in force are read again at the effect boundary.
  const approvals: { read: "allow"; message: "ask"; mutate: "ask" | "deny"; run: "ask" } = {
    read: "allow",
    message: "ask",
    mutate: "ask",
    run: "ask",
  };

  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry(clock).addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(GATED)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    sessionFactory: () => Promise.reject(new Error("a dry run opened a session")),
    logger: silentLogger,
    clock,
  });
  const reads = new ReadModel({ orchestrator });
  const credentials = new CredentialStore();
  const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
  // Another person, who may use the coordinator and write configuration too.
  const other = (await credentials.issue({ principal: "desk", preset: "owner" })).token;
  // The same person, through a credential that may use the coordinator but not write configuration.
  const looker = (
    await credentials.issue({
      principal: "laptop",
      permissions: ["runs.read", "workflows.read", "config.read", "coordinator.use"],
      scope: { workflows: "*", runs: "all" },
    })
  ).token;
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: { prompts: string[]; calls: { tool: string; result: { content: { text: string }[] } }[] }[] = [];
  const factory = scriptedCoordinatorFactory({ turns, onOpen: (record) => records.push(record) });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal();
  const audit = new MemoryAuditSink();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity,
    reads,
    source: orchestrator,
    control: new ControlModel({ orchestrator, reads }),
    config: { canApply: true, workflowDrafts: drafts } as never,
    operatorSources: { events: stores.events },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals,
        }),
        host: { sessionFactory: factory, agents: () => registry, slots: new SessionSlots(), scratchRoot },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(orchestrator),
      audit,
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
  const thread = async (threadId: string) =>
    CoordinatorThreadResultSchema.parse((await call(owner, "coordinator.threads.get", { threadId })).result).thread;
  const threadId = ((await call(owner, "coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const settled = () =>
    vi.waitFor(async () => expect((await thread(threadId)).runningTurn).toBeUndefined(), { timeout: 5000 });
  /** Starts a turn and answers its id, without waiting for it to end. */
  const send = async (text: string, token = owner) => {
    const sent = await call(token, "coordinator.send", { threadId, text });
    expect(sent.ok, JSON.stringify(sent.error)).toBe(true);
    return sent.result!.turnId as string;
  };
  const turn = async (text: string, token = owner) => {
    await send(text, token);
    await settled();
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call(owner, "coordinator.actions.list", { threadId })).result)
      .actions;
  const approve = async (actionId: string) => {
    const action = (await actions()).find((a) => a.id === actionId)!;
    return call(owner, "coordinator.actions.decide", {
      threadId,
      actionId,
      decision: "approve",
      argsDigest: action.argsDigest,
    });
  };
  /** What the agent was answered for its `n`th call, parsed. */
  const answer = (n: number) => JSON.parse(records[0]!.calls[n]!.result.content[0]!.text) as Record<string, unknown>;
  const draftOf = async (token: string) =>
    WorkflowDraftGetResultSchema.parse((await call(token, "workflowDrafts.get", { workflowId: "gated" })).result).draft;
  return {
    dir,
    call,
    threadId,
    send,
    settled,
    hold,
    holdEdit,
    holdDryRunAfterRead,
    approvals,
    orchestrator,
    turn,
    actions,
    approve,
    answer,
    draftOf,
    records,
    journal,
    audit,
    publish,
    stores,
    tokens: { owner, other, looker },
  };
}

describe("workflow drafts through the coordinator (#1891)", () => {
  it("one approval opens the person's draft and covers its edits, review and dry run; nothing is published", async () => {
    const s = await setup([
      // Before any approval: open asks; an edit is refused, not asked for.
      [
        { call: "open_workflow_draft", arguments: { workflowId: "gated" } },
        { call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } },
      ],
      // After it: every draft call answers at once, as the person.
      [
        { call: "open_workflow_draft", arguments: { workflowId: "gated" } },
        { call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } },
        { call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } },
        { call: "review_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 1 } },
        {
          call: "dry_run_workflow_draft",
          arguments: { workflowId: "gated", expectedRevision: 1, fixtures: { choices: { gate: "hold" } } },
        },
        { call: "discard_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 1 } },
      ],
      [{ say: "Done." }],
    ]);
    const tools = (await s.call(s.tokens.owner, "coordinator.tools.list", { threadId: s.threadId })).result as {
      tools: { name: string; effect: string }[];
    };
    const names = tools.tools.map((t) => t.name);
    expect(names).toEqual(
      expect.arrayContaining([
        "create_workflow_draft",
        "open_workflow_draft",
        "edit_workflow_draft",
        "review_workflow_draft",
        "dry_run_workflow_draft",
        "discard_workflow_draft",
      ]),
    );
    // Publishing is its own always-asked action (#1892), never one of the draft's covered calls.
    expect(names.filter((n) => n.includes("publish"))).toEqual(["publish_workflow_draft"]);

    await s.turn("make the gated workflow's name clearer");
    const opened = s.answer(0);
    expect(opened).toMatchObject({ waiting: true, actionId: expect.stringMatching(/^act_/) });
    expect(s.answer(1)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect(String((s.answer(1).error as { message: string }).message)).toContain("open_workflow_draft");
    // Only the open became an action; nothing was written yet.
    expect((await s.actions()).map((a) => a.tool)).toEqual(["open_workflow_draft"]);
    expect(await s.draftOf(s.tokens.owner)).toBeNull();

    const approved = await s.approve(opened.actionId as string);
    expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
    const grant = approved.result!.action as { id: string; status: string; outcome: string; receipt: string };
    expect(grant).toMatchObject({ status: "executed", outcome: "ok" });
    // The draft is the person's own, so it opens in their workflow editor.
    const draft = await s.draftOf(s.tokens.owner);
    expect(draft).toMatchObject({ workflowId: "gated", revision: 0, owner: { principalId: "laptop", you: true } });
    expect(grant.receipt).toBe(`workflow-draft:gated@${draft!.createdAt}`);
    expect((await s.draftOf(s.tokens.other))?.owner).toEqual({ principalId: "laptop", you: false });

    await s.turn("go on");
    const prompt = s.records[0]!.prompts[1]!;
    expect(prompt).toContain("their draft of workflow gated");
    expect(prompt).toContain("now run as the person without asking again");
    // The re-open answers at once with the draft; the YAML's parsed copy is left out.
    const reopened = s.answer(2);
    expect(reopened).toMatchObject({ workflowId: "gated", revision: 0, owner: { you: true } });
    expect(reopened).not.toHaveProperty("document");
    expect(s.answer(3)).toMatchObject({ revision: 1, dirty: true });
    expect(String(s.answer(3).text)).toContain("Gated, renamed by the coordinator");
    // The same revision again is stale: the agent hears CONFIG_STALE and what to do.
    const stale = s.answer(4).error as { code: string; message: string };
    expect(stale.code).toBe("CONFIG_STALE");
    expect(stale.message).toContain("Open the draft again");
    const review = s.answer(5);
    expect(review).toMatchObject({ revision: 1, baseVersion: "1", nextVersion: "2", baseText: GATED });
    expect(String(review.text)).toContain("Gated, renamed by the coordinator");
    // The dry run's report is readable: its choices, what was never reached; no rendered prompts.
    const dry = s.answer(6) as {
      runId: string;
      run: { dryRun?: unknown };
      report: { choices: { nodeId: string; choice: string }[]; unreachedNodes: { nodeIds: string[] }[] };
    };
    expect(dry.run.dryRun).toMatchObject({ draftRevision: 1 });
    expect(dry.report.choices).toEqual([expect.objectContaining({ nodeId: "gate", choice: "hold" })]);
    expect(dry.report.unreachedNodes).toEqual([expect.objectContaining({ nodeIds: ["shipped"] })]);
    expect(dry).not.toHaveProperty("simulatedPrompts");
    // Discard is never covered: it asks.
    expect(s.answer(7)).toMatchObject({ waiting: true });

    // Each covered call is journaled with the approval that covered it, and made as the person with
    // via naming it, on the audit record and on the dry run's events.
    const thread = (await s.journal.state(s.threadId)).thread!;
    const covered = Object.values(thread.toolCalls).filter((c) => c.result?.coveredBy !== undefined);
    expect(covered.map((c) => [c.tool, c.result!.outcome, c.result!.code])).toEqual([
      ["open_workflow_draft", "ok", undefined],
      ["edit_workflow_draft", "ok", undefined],
      ["edit_workflow_draft", "error", "CONFIG_STALE"],
      ["review_workflow_draft", "ok", undefined],
      ["dry_run_workflow_draft", "ok", undefined],
    ]);
    expect(new Set(covered.map((c) => c.result!.coveredBy))).toEqual(new Set([grant.id]));
    const via = { coordinator: s.threadId, action: grant.id };
    expect(s.audit.records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          operation: "workflowDrafts.apply",
          transport: "coordinator",
          actor: expect.objectContaining({ principal: "laptop" }),
          outcome: "succeeded",
          via,
        }),
        expect.objectContaining({ operation: "workflowDrafts.dryRun", outcome: "succeeded", via }),
      ]),
    );
    const created = (await s.stores.events.read(dry.runId)).find((e) => e.type === "run.created");
    expect(created?.payload).toMatchObject({ actor: { principalId: "laptop", via } });

    // Nothing is published: the workflow file is as it was, and publish was never reached.
    expect(await readFile(join(s.dir, "workflows", "gated.yaml"), "utf8")).toBe(GATED);
    expect(s.publish).not.toHaveBeenCalled();
    expect((await s.draftOf(s.tokens.owner))?.revision).toBe(1);
  });

  it("an approval covers only the draft it opened: discarded and opened again by hand, it asks again", async () => {
    const s = await setup([
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
      [
        { call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } },
        { call: "open_workflow_draft", arguments: { workflowId: "gated" } },
      ],
    ]);
    await s.turn("open gated");
    const approved = await s.approve(s.answer(0).actionId as string);
    expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
    // The person discards the draft in the editor and opens a new one.
    const discarded = await s.call(s.tokens.owner, "workflowDrafts.discard", {
      workflowId: "gated",
      expectedRevision: 0,
    });
    expect(discarded.ok, JSON.stringify(discarded.error)).toBe(true);
    await new Promise((r) => setTimeout(r, 5));
    const reopened = await s.call(s.tokens.owner, "workflowDrafts.open", { workflowId: "gated" });
    expect(reopened.ok, JSON.stringify(reopened.error)).toBe(true);

    await s.turn("edit it");
    expect(s.answer(1)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect(s.answer(2)).toMatchObject({ waiting: true });
    expect((await s.draftOf(s.tokens.owner))?.revision).toBe(0);
  });

  it("a draft that is another person's is never covered, and an approval of it grants nothing", async () => {
    const s = await setup([
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
      [{ call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } }],
    ]);
    // Another person already has the workflow's draft: opening it shows theirs, read-only.
    expect((await s.call(s.tokens.other, "workflowDrafts.open", { workflowId: "gated" })).ok).toBe(true);
    await s.turn("open gated");
    const approved = await s.approve(s.answer(0).actionId as string);
    expect(approved.result!.action).toMatchObject({
      status: "executed",
      outcome: "ok",
      receipt: expect.stringMatching(/^coordinator:act_/),
    });
    await s.turn("edit it");
    expect(s.answer(1)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect((await s.draftOf(s.tokens.other))?.revision).toBe(0);
  });

  it("a covered call is made only while the person's current credential may make it", async () => {
    const s = await setup([
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
      [{ call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } }],
    ]);
    await s.turn("open gated");
    const approved = await s.approve(s.answer(0).actionId as string);
    expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
    // The next turn runs as a credential of the same person without config.write: the approval does
    // not lend it one, so the edit is not even offered, and the draft is untouched.
    await s.turn("edit it", s.tokens.looker);
    expect(s.answer(1)).toMatchObject({ error: { code: "NOT_SUPPORTED" } });
    expect((await s.draftOf(s.tokens.owner))?.revision).toBe(0);
    const thread = (await s.journal.state(s.threadId)).thread!;
    expect(Object.values(thread.toolCalls).some((c) => c.result?.coveredBy !== undefined)).toBe(false);
  });
});

describe("a covered draft call is bound at its effect (#1891)", () => {
  const twoTurns = (second: ScriptedCoordinatorStep[]) =>
    setup([[{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }], second]);
  const EDIT: ScriptedCoordinatorStep = {
    call: "edit_workflow_draft",
    arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] },
  };
  async function opened(s: Awaited<ReturnType<typeof setup>>) {
    await s.turn("open gated");
    const approved = await s.approve(s.answer(0).actionId as string);
    expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
    return (await s.draftOf(s.tokens.owner))!;
  }
  /** The journaled result of the thread's only edit call. */
  async function editResult(s: Awaited<ReturnType<typeof setup>>) {
    const thread = (await s.journal.state(s.threadId)).thread!;
    return Object.values(thread.toolCalls).find((c) => c.tool === "edit_workflow_draft")?.result;
  }

  it("a draft discarded and opened again while the call waited is not edited", async () => {
    const s = await twoTurns([EDIT]);
    const approved = await opened(s);
    const hold = s.holdEdit();
    await s.send("edit it");
    await hold.waiting;
    // The approval was read and the call dispatched; now the person replaces the draft by hand, at
    // the same revision, before the edit reaches it.
    expect(
      (await s.call(s.tokens.owner, "workflowDrafts.discard", { workflowId: "gated", expectedRevision: 0 })).ok,
    ).toBe(true);
    await new Promise((r) => setTimeout(r, 5));
    expect((await s.call(s.tokens.owner, "workflowDrafts.open", { workflowId: "gated" })).ok).toBe(true);
    hold.release();
    await s.settled();
    expect(s.answer(1)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    const now = await s.draftOf(s.tokens.owner);
    expect(now?.createdAt).not.toBe(approved.createdAt);
    expect(now).toMatchObject({ revision: 0, text: GATED });
    // Not covered: the approval made nothing happen to the new draft.
    expect(await editResult(s)).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
    expect((await editResult(s))?.coveredBy).toBeUndefined();
  });

  describe("a covered dry run is admitted against the live draft, under its lock", () => {
    const DRY: ScriptedCoordinatorStep = {
      call: "dry_run_workflow_draft",
      arguments: { workflowId: "gated", expectedRevision: 0, fixtures: { choices: { gate: "hold" } } },
    };
    async function dryResult(s: Awaited<ReturnType<typeof setup>>) {
      const thread = (await s.journal.state(s.threadId)).thread!;
      return Object.values(thread.toolCalls).find((c) => c.tool === "dry_run_workflow_draft")?.result;
    }

    it("a draft replaced through the editor after the source read makes no run", async () => {
      const s = await twoTurns([DRY]);
      const approved = await opened(s);
      const hold = s.holdDryRunAfterRead();
      await s.send("dry run it");
      await hold.waiting;
      // The dry run has read the approved draft at revision 0. Now the person replaces it in the
      // editor, at the same revision and with the same text: this thread's draft actions are untouched.
      expect(
        (await s.call(s.tokens.owner, "workflowDrafts.discard", { workflowId: "gated", expectedRevision: 0 })).ok,
      ).toBe(true);
      await new Promise((r) => setTimeout(r, 5));
      expect((await s.call(s.tokens.owner, "workflowDrafts.open", { workflowId: "gated" })).ok).toBe(true);
      const now = await s.draftOf(s.tokens.owner);
      expect(now).toMatchObject({ revision: 0, text: GATED });
      expect(now?.createdAt).not.toBe(approved.createdAt);
      hold.release();
      await s.settled();
      expect(s.answer(1)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
      expect(await dryResult(s)).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
      // No run of any kind was made, dry or not.
      expect(await s.orchestrator.listRuns()).toEqual([]);
      // Nothing is published.
      expect(await readFile(join(s.dir, "workflows", "gated.yaml"), "utf8")).toBe(GATED);
      expect(s.publish).not.toHaveBeenCalled();
    });

    it("a draft edited through the editor after the source read makes no run of the old text", async () => {
      const s = await twoTurns([DRY]);
      await opened(s);
      const hold = s.holdDryRunAfterRead();
      await s.send("dry run it");
      await hold.waiting;
      // The same draft, still the approved one, but no longer the revision the dry run read.
      const edited = await s.call(s.tokens.owner, "workflowDrafts.apply", {
        workflowId: "gated",
        expectedRevision: 0,
        ops: [RENAME],
      });
      expect(edited.ok, JSON.stringify(edited.error)).toBe(true);
      hold.release();
      await s.settled();
      expect(s.answer(1)).toMatchObject({ error: { code: "CONFIG_STALE" } });
      expect(await s.orchestrator.listRuns()).toEqual([]);
      expect((await s.draftOf(s.tokens.owner))?.revision).toBe(1);
      expect(s.publish).not.toHaveBeenCalled();
    });

    it("an unchanged draft is dry-run as before, and its lock is free again once the run is made", async () => {
      const s = await twoTurns([DRY]);
      await opened(s);
      await s.turn("dry run it");
      const dry = s.answer(1) as { runId: string; run: { dryRun?: unknown } };
      expect(dry.run.dryRun).toMatchObject({ draftRevision: 0 });
      expect(await s.orchestrator.listRuns()).toEqual([dry.runId]);
      // The editor is not blocked after the admission.
      const edited = await s.call(s.tokens.owner, "workflowDrafts.apply", {
        workflowId: "gated",
        expectedRevision: 0,
        ops: [RENAME],
      });
      expect(edited.ok, JSON.stringify(edited.error)).toBe(true);
      expect(s.publish).not.toHaveBeenCalled();
    });
  });

  it("an approval the approvals in force no longer offer, mid-call, writes nothing", async () => {
    const s = await twoTurns([EDIT]);
    await opened(s);
    const hold = s.holdEdit();
    await s.send("edit it");
    await hold.waiting;
    s.approvals.mutate = "deny";
    hold.release();
    await s.settled();
    expect(s.answer(1)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect(await s.draftOf(s.tokens.owner)).toMatchObject({ revision: 0, text: GATED });
    expect(await editResult(s)).toMatchObject({ outcome: "denied" });
  });

  it("a turn that ended while the call waited makes no edit", async () => {
    const s = await twoTurns([EDIT]);
    await opened(s);
    const hold = s.holdEdit();
    const turnId = await s.send("edit it");
    await hold.waiting;
    // The person cancels the turn; it ends once the agent stops, which waits for its call.
    const cancelling = s.call(s.tokens.owner, "coordinator.cancelTurn", { threadId: s.threadId, turnId });
    await new Promise((r) => setTimeout(r, 100));
    // The held edit reaches the draft only now, after its turn was cancelled: it is refused there.
    hold.release();
    const cancelled = await cancelling;
    expect(cancelled.ok, JSON.stringify(cancelled.error)).toBe(true);
    await s.settled();
    expect(await s.draftOf(s.tokens.owner)).toMatchObject({ revision: 0, text: GATED });
    expect(await editResult(s)).toMatchObject({ outcome: "error", code: "turn-ended" });
    expect((await editResult(s))?.coveredBy).toBeUndefined();
  });

  it("a discard that starts while a covered edit waits ends the approval under it: the edit is not made", async () => {
    const s = await twoTurns([
      { call: "discard_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0 } },
      EDIT,
    ]);
    await opened(s);
    const edit = s.holdEdit();
    await s.send("tidy up");
    await edit.waiting;
    const discard = (await s.actions()).find((a) => a.tool === "discard_workflow_draft")!;
    expect(discard.status).toBe("proposed");
    // The person approves the discard; it starts, and is held before it touches the draft.
    const unlink = s.hold("discard");
    const decision = s.approve(discard.id);
    await unlink.waiting;
    // The edit reaches the draft first, which is still there and still the approved one: but the
    // approval it read has ended, so it is refused, not written.
    edit.release();
    await vi.waitFor(async () => expect(await editResult(s)).toBeDefined());
    expect(await editResult(s)).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
    expect((await s.draftOf(s.tokens.owner))?.revision).toBe(0);
    unlink.release();
    const answer = await decision;
    await s.settled();
    expect(answer.result!.action).toMatchObject({ status: "executed", outcome: "ok" });
    expect(await s.draftOf(s.tokens.owner)).toBeNull();
  });
});

describe("a covered draft call's check (#1891)", () => {
  const target = { workspaceId: randomUUID(), instanceId: randomUUID() };
  const discovery = {
    target,
    protocol: { major: 2, minor: 85 },
    orreryVersion: "test",
    principalId: "laptop",
    authentication: "credential",
    scope: { runs: "all", workflows: "*", permissions: ["config.read", "config.write", "coordinator.use"] },
    operations: ["workflowDrafts.apply", "workflowDrafts.open", "workflowDrafts.get"],
    collections: [],
    asOf: "2026-12-11T00:00:00.000Z",
  };
  const actor = { principalId: "laptop", credentialId: "c" };
  const grant = { actionId: "act_1", workflowId: "gated", createdAt: "2026-12-11T00:00:01.000Z" };
  const mine = { workflowId: "gated", owner: "laptop", createdAt: grant.createdAt };
  const edit = { workflowId: "gated", expectedRevision: 0, ops: [RENAME] };
  const view = (createdAt: string) => ({
    workflowId: "gated",
    revision: 1,
    createdAt,
    owner: { principalId: "laptop", you: true },
  });
  function gateway(
    execute: (method: string, check: ((d: typeof mine | undefined) => void) | undefined) => Promise<unknown>,
    mayAct: () => boolean = () => true,
  ) {
    return new CoordinatorGateway({
      invoke: async (_actor, method) => {
        if (method === "operator.discover") return discovery;
        throw new Error(`unexpected ${method}`);
      },
      approvals: () => ({ read: "allow", mutate: "ask" }),
      mayAct,
      execute: async (_actor, method, _params, _via, due, check) => {
        // As the guarded table does (#1885): the approval's deadline is asked before the handler.
        if (!due()) throw new CoordinatorDispatchLapsed();
        return execute(method, check);
      },
    });
  }
  const scope = (extra: Partial<CoordinatorCallScope> = {}): CoordinatorCallScope => ({
    threadId: "cth_1",
    draftGrant: (workflowId) => (workflowId === "gated" ? grant : undefined),
    ...extra,
  });

  it("is made as one call carrying the check, with no separate read first", async () => {
    const methods: string[] = [];
    const begun: number[] = [];
    const answer = await gateway(async (method, check) => {
      methods.push(method);
      check?.(mine);
      return view(grant.createdAt);
    }).call(actor, "edit_workflow_draft", edit, scope({ begin: () => begun.push(1) }));
    expect(methods).toEqual(["workflowDrafts.apply"]);
    expect(begun).toEqual([1]);
    // Made and covered (this stand-in's view is not the full contract, so it answers as invalid).
    expect(answer).toMatchObject({ coveredBy: "act_1" });
    expect(answer.outcome).not.toBe("denied");
  });

  it("refuses at the effect when the draft, the authority or the turn changed after the call was made", async () => {
    let effects = 0;
    const effect =
      (draft: typeof mine | undefined, change?: () => void) =>
      async (_method: string, check: ((d: typeof mine | undefined) => void) | undefined) => {
        // A delayed call: the world changes, then the service asks the check and makes the effect.
        await new Promise((r) => setTimeout(r, 1));
        change?.();
        check!(draft);
        effects++;
        return view(draft?.createdAt ?? "");
      };
    // Replaced: another createdAt. Another's: another owner. Gone: none.
    for (const draft of [{ ...mine, createdAt: "2026-12-11T00:00:09.000Z" }, { ...mine, owner: "desk" }, undefined]) {
      expect(await gateway(effect(draft)).call(actor, "edit_workflow_draft", edit, scope())).toMatchObject({
        outcome: "denied",
        code: "AUTH_FORBIDDEN",
      });
      // A covered open of a draft that is not the approved one is asked for instead, never made.
      expect(
        await gateway(effect(draft)).call(actor, "open_workflow_draft", { workflowId: "gated" }, scope()),
      ).toMatchObject({
        outcome: "gated",
      });
    }
    // The person's authority ends mid-call.
    let may = true;
    expect(
      await gateway(
        effect(mine, () => (may = false)),
        () => may,
      ).call(actor, "edit_workflow_draft", edit, scope()),
    ).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
    // A draft action of the workflow starts mid-call: the approval read is no longer in force.
    let inForce = true;
    expect(
      await gateway(effect(mine, () => (inForce = false))).call(
        actor,
        "edit_workflow_draft",
        edit,
        scope({ inForce: () => inForce }),
      ),
    ).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
    // The turn ends mid-call.
    let ended: string | undefined;
    expect(
      await gateway(effect(mine, () => (ended = "turn-ended"))).call(
        actor,
        "edit_workflow_draft",
        edit,
        scope({ ended: () => ended }),
      ),
    ).toMatchObject({ outcome: "denied", code: "RUN_STATE" });
    expect(effects).toBe(0);
  });

  it("is honoured by the draft methods alone (publish with it, #1892), and never by deleting or renaming", () => {
    expect([...COORDINATOR_DRAFT_BOUND_METHODS].sort()).toEqual(
      [
        "workflowDrafts.apply",
        "workflowDrafts.create",
        "workflowDrafts.discard",
        "workflowDrafts.dryRun",
        "workflowDrafts.open",
        "workflowDrafts.publish",
        "workflowDrafts.review",
      ].sort(),
    );
  });

  it("an approved open whose approval lapsed is never dispatched, and a malformed answer grants nothing (#1885)", async () => {
    const methods: string[] = [];
    const g = gateway(async (method, check) => {
      methods.push(method);
      expect(check).toBeUndefined();
      return { not: "a draft" };
    });
    const via = { coordinator: "cth_1", action: "act_9" };
    expect(await g.execute(actor, "open_workflow_draft", { workflowId: "gated" }, via, () => false)).toMatchObject({
      outcome: "failed",
      made: false,
      code: "lapsed",
    });
    let asked = 0;
    expect(
      await g.execute(actor, "open_workflow_draft", { workflowId: "gated" }, via, () => ++asked < 2),
    ).toMatchObject({ outcome: "failed", made: false, code: "lapsed" });
    expect(methods).toEqual([]);
    // Made, but its answer is not a draft anyone can verify: unknown, under the key, never a grant.
    expect(await g.execute(actor, "open_workflow_draft", { workflowId: "gated" }, via, () => true)).toMatchObject({
      outcome: "unknown",
      made: true,
      code: "receipt-malformed",
      receipt: "coordinator:act_9",
    });
    expect(methods).toEqual(["workflowDrafts.open"]);
  });

  it("fails closed when the method answered without asking the check", async () => {
    const answer = await gateway(async () => view(grant.createdAt)).call(actor, "edit_workflow_draft", edit, scope());
    expect(answer).toMatchObject({ outcome: "error", code: "INTERNAL" });
    expect(answer).not.toHaveProperty("result");
  });
});

describe("which approval covers a draft (#1891)", () => {
  const action = (id: string, tool: string, startedAt: string, extra: Record<string, unknown> = {}) => ({
    id,
    tool,
    status: "executed",
    outcome: "ok",
    decidedBy: "laptop",
    startedAt,
    args: { workflowId: "gated" },
    receipt: `workflow-draft:gated@2026-12-11T00:00:0${id.slice(-1)}.000Z`,
    ...extra,
  });
  const thread = (...actions: ReturnType<typeof action>[]) =>
    ({ owner: "laptop", actions: Object.fromEntries(actions.map((a) => [a.id, a])) }) as unknown as CoordinatorThread;

  it("is the latest executed create or open of the person's own draft, ended by a discard that may have been made", () => {
    expect(draftGrant(thread(action("act_1", "open_workflow_draft", "2026-12-11T01:00:00.000Z")), "gated")).toEqual({
      actionId: "act_1",
      workflowId: "gated",
      createdAt: "2026-12-11T00:00:01.000Z",
    });
    expect(draftGrant(thread(action("act_1", "open_workflow_draft", "2026-12-11T01:00:00.000Z")), "other")).toBe(
      undefined,
    );
    // In the order the calls were made, not proposed: a discard made after the second open ends it.
    const open1 = action("act_1", "open_workflow_draft", "2026-12-11T01:00:00.000Z");
    const discard = action("act_2", "discard_workflow_draft", "2026-12-11T03:00:00.000Z", { receipt: "x" });
    const open3 = action("act_3", "create_workflow_draft", "2026-12-11T02:00:00.000Z");
    expect(draftGrant(thread(open1, discard, open3), "gated")).toBeUndefined();
    // An unknown discard ends it too; a refused one does not.
    expect(draftGrant(thread(open1, { ...discard, outcome: "unknown" }), "gated")).toBeUndefined();
    expect(draftGrant(thread(open1, { ...discard, outcome: "failed" }), "gated")?.actionId).toBe("act_1");
    // A discard refused before dispatch (#1885) did nothing: the approval stands.
    expect(
      draftGrant(
        thread(
          open1,
          action("act_2", "discard_workflow_draft", "2026-12-11T03:00:00.000Z", {
            receipt: "x",
            outcome: "failed",
            code: "lapsed",
            attempted: false,
          }),
        ),
        "gated",
      )?.actionId,
    ).toBe("act_1");
    // An open whose answer was unconfirmed (#1885) grants nothing, whatever its receipt says.
    expect(
      draftGrant(
        thread(
          action("act_1", "open_workflow_draft", "2026-12-11T01:00:00.000Z", {
            outcome: "unknown",
            code: "receipt-malformed",
          }),
        ),
        "gated",
      ),
    ).toBeUndefined();
    // Not an approval that granted nothing: another's draft (no draft receipt), another decider, a failure.
    expect(draftGrant(thread({ ...open1, receipt: "coordinator:act_1" }), "gated")).toBeUndefined();
    expect(draftGrant(thread({ ...open1, decidedBy: "desk" }), "gated")).toBeUndefined();
    expect(draftGrant(thread({ ...open1, outcome: "failed" }), "gated")).toBeUndefined();
    // Edits and reviews never grant.
    expect(draftGrant(thread({ ...open1, tool: "edit_workflow_draft" }), "gated")).toBeUndefined();
  });
});

describe("a method that takes no operator target (#1891)", () => {
  it("is called without the target the gateway fills in for the tools that take one", async () => {
    const target = { workspaceId: randomUUID(), instanceId: randomUUID() };
    const invoked: { method: string; params: unknown }[] = [];
    const gateway = new CoordinatorGateway({
      invoke: async (_actor, method, params) => {
        invoked.push({ method, params });
        if (method === "operator.discover")
          return {
            target,
            protocol: { major: 2, minor: 85 },
            orreryVersion: "test",
            principalId: "laptop",
            authentication: "credential",
            scope: { runs: "all", workflows: "*", permissions: ["runs.read"] },
            operations: ["runs.dryRunReport"],
            collections: [],
            asOf: "2026-12-11T00:00:00.000Z",
          };
        throw new Error(`unexpected ${method}`);
      },
    });
    const answer = await gateway.call({ principalId: "laptop", credentialId: "c" }, "get_dry_run_report", {
      runId: "run_1",
    });
    expect(answer).toMatchObject({ outcome: "error" });
    expect(invoked.at(-1)).toEqual({ method: "runs.dryRunReport", params: { runId: "run_1" } });
  });
});
