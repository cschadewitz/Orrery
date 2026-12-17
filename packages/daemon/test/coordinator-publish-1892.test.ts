/**
 * Publishing a workflow through the coordinator (#1892; incubating flag `coordinator`, ADR 0014),
 * end to end: the scripted coordinator opens, edits and reviews the person's draft under the draft's
 * one approval (#1891), then asks to publish it with the review's token. That is an `ask-always`
 * action whose stored arguments carry the daemon's own review (the diff the card shows). The person
 * approves the exact digest over the wire; publish runs as the person, through the real draft
 * service, configuration model and configuration generations, and is refused at its effect boundary,
 * writing nothing, unless the draft and its review are the ones approved and the approver may still
 * publish. A new generation is active afterwards, and a launch captured before it keeps its own.
 * Synthetic credentials.
 */
import { lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import {
  AgentSpecSchema,
  FakeClock,
  TemplateRegistry,
  WorkflowRegistry,
  parseOrreryConfig,
  parseWorkflow,
  silentLogger,
} from "@orrery/core";
import { LocalWorkspaceProvider, Orchestrator, PausingHumanInput, SessionSlots } from "@orrery/engine";
import {
  COORDINATOR_REVIEWED_KEY,
  CoordinatorActionsListResultSchema,
  CoordinatorReviewedPublishSchema,
  WorkflowDraftGetResultSchema,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal, InMemoryWorkflowVersionStore, memoryStores } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorStep } from "@orrery/testing";
import { ConfigurationGenerations, type GenerationSnapshot } from "../../engine/src/configuration-generation.js";
import { ConfigModel } from "../src/config-model.js";
import { ControlModel } from "../src/control.js";
import { ReadModel } from "../src/read-model.js";
import { startDaemon } from "../src/server.js";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import {
  CoordinatorDispatchLapsed,
  CoordinatorGateway,
  publishCheck,
  publishReceipt,
  parsePublishReceipt,
  type CoordinatorCallScope,
} from "../src/coordinator/index.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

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
const CONFIG = "workflows: ['workflows/*.yaml']\ntemplates: []\n";
const GATED = `id: gated
name: Gated
version: "1"
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
`;
const RENAME = { op: "setWorkflow", name: "Gated, renamed by the coordinator" };

async function setup(turns: ScriptedCoordinatorStep[][], options: { config?: string } = {}) {
  const dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-publish-"));
  closers.push(() => rm(dir, { recursive: true, force: true }));
  await mkdir(join(dir, "workflows"));
  await writeFile(join(dir, "orrery.config.yaml"), options.config ?? CONFIG);
  await writeFile(join(dir, "workflows", "gated.yaml"), GATED);
  const loadWorkflows = async () =>
    Promise.all(
      (await readdir(join(dir, "workflows")))
        .filter((name) => name.endsWith(".yaml"))
        .map(async (name) => parseWorkflow(await readFile(join(dir, "workflows", name), "utf8"))),
    );
  const records = new Map<string, GenerationSnapshot>();
  const generations = new ConfigurationGenerations({
    store: {
      getGeneration: async (id) => records.get(id),
      putGeneration: async (id, value) => void records.set(id, value),
    },
    workflows: new InMemoryWorkflowVersionStore(),
    loadAssets: async () => ({ workflows: await loadWorkflows(), templates: [] }),
    admission: { validateStartRun: async () => {}, startRun: async () => "unused" },
  });
  const revision = (await new ConfigModel({ configDir: dir }).get()).config.revision;
  await generations.initialize(parseOrreryConfig({ workflows: ["workflows/*.yaml"], templates: [] }), revision, {
    workflows: await loadWorkflows(),
    templates: [],
  });
  const config = new ConfigModel({ configDir: dir, generations });
  // Changed mid-call by a test: the approvals in force are read again at the effect boundary.
  const approvals: { read: "allow"; message: "ask"; mutate: "ask" | "deny"; run: "ask" } = {
    read: "allow",
    message: "ask",
    mutate: "ask",
    run: "ask",
  };
  const drafts = config.workflowDrafts;

  const clock = new FakeClock();
  const stores = memoryStores(clock);
  const orchestrator = new Orchestrator({
    stores,
    agents: new AgentRegistry(clock).addHost(new LocalHost({ id: "local", type: "local" })),
    workflows: new WorkflowRegistry().register(parseWorkflow(GATED)),
    templates: new TemplateRegistry(),
    workspaceProvider: new LocalWorkspaceProvider("/tmp"),
    humanInput: new PausingHumanInput(),
    sessionFactory: () => Promise.reject(new Error("no session in this test")),
    logger: silentLogger,
    clock,
  });
  const reads = new ReadModel({ orchestrator });
  const credentials = new CredentialStore();
  const issued = await credentials.issue({ principal: "laptop", preset: "owner" });
  const owner = issued.token;
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const agentRecords: { prompts: string[]; calls: { tool: string; result: { content: { text: string }[] } }[] }[] = [];
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal();
  const audit = new MemoryAuditSink();
  const workspaceId = randomUUID();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: orchestrator,
    control: new ControlModel({ orchestrator, reads }),
    config,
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
        host: {
          sessionFactory: scriptedCoordinatorFactory({ turns, onOpen: (record) => agentRecords.push(record) }),
          agents: () => registry,
          slots: new SessionSlots(),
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
      resolver: orchestratorResolver(orchestrator),
      audit,
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}, token = owner): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const threadId = ((await call("coordinator.threads.open")).result as { thread: { id: string } }).thread.id;
  const thread = async () => (await journal.state(threadId)).thread!;
  const turn = async (text: string) => {
    const sent = await call("coordinator.send", { threadId, text });
    expect(sent.ok, JSON.stringify(sent.error)).toBe(true);
    await vi.waitFor(
      async () => expect((await thread()).turns[sent.result!.turnId as string]?.status).not.toBe("running"),
      {
        timeout: 5000,
      },
    );
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call("coordinator.actions.list", { threadId })).result).actions;
  const approve = async (actionId: string) => {
    const action = (await actions()).find((a) => a.id === actionId)!;
    return call("coordinator.actions.decide", {
      threadId,
      actionId,
      decision: "approve",
      argsDigest: action.argsDigest,
    });
  };
  /** What the agent was answered for its `n`th call, parsed. */
  const answer = (n: number) =>
    JSON.parse(agentRecords[0]!.calls[n]!.result.content[0]!.text) as Record<string, unknown>;
  const draft = async () =>
    WorkflowDraftGetResultSchema.parse((await call("workflowDrafts.get", { workflowId: "gated" })).result).draft;
  const file = () => readFile(join(dir, "workflows", "gated.yaml"), "utf8");
  return {
    dir,
    call,
    threadId,
    thread,
    turn,
    actions,
    approve,
    answer,
    draft,
    file,
    drafts,
    generations,
    credentials,
    credentialId: issued.credential.id,
    approvals,
    audit,
    agentRecords,
  };
}

/** Opens, edits once and reviews: the first turn, then the approval of the open. */
async function reviewed(s: Awaited<ReturnType<typeof setup>>) {
  await s.turn("open gated");
  const approved = await s.approve(s.answer(0).actionId as string);
  expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
  await s.turn("rename it and review");
  const review = s.answer(2);
  expect(review).toMatchObject({ revision: 1, baseVersion: "1", nextVersion: "2", baseText: GATED });
  return review as { reviewToken: string; text: string };
}

const editAndReview: ScriptedCoordinatorStep[] = [
  { call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [RENAME] } },
  { call: "review_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 1 } },
];

describe("publishing a workflow through the coordinator (#1892)", () => {
  it("asks always, shows the reviewed diff, and publishes it as the person into a new generation; admitted launches keep theirs", async () => {
    // The script is read at each turn: the publish turn names the token the review answered.
    const turns: ScriptedCoordinatorStep[][] = [
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
      editAndReview,
    ];
    const s = await setup(turns);
    const review = await reviewed(s);
    const publish = { workflowId: "gated", expectedRevision: 1, reviewToken: review.reviewToken };
    turns.push([{ call: "publish_workflow_draft", arguments: publish }], [{ say: "Done." }]);
    await s.turn("publish it");
    expect(s.answer(3)).toMatchObject({ waiting: true, actionId: expect.stringMatching(/^act_/) });
    const actionId = s.answer(3).actionId as string;

    // The card's arguments: the agent's call, and the daemon's own review of the draft under `reviewed`.
    const action = (await s.actions()).find((a) => a.id === actionId)!;
    expect(action).toMatchObject({ tool: "publish_workflow_draft", status: "proposed", effect: "mutate" });
    const stored = CoordinatorReviewedPublishSchema.parse(action.args![COORDINATOR_REVIEWED_KEY]);
    const created = (await s.draft())!.createdAt;
    expect(stored).toEqual({
      workflowId: "gated",
      revision: 1,
      draftCreatedAt: created,
      baseVersion: "1",
      nextVersion: "2",
      baseText: GATED,
      text: review.text,
      reviewToken: review.reviewToken,
      // Every other file publish writes: here the layout sidecar alone, which does not exist yet.
      writes: {
        path: "workflows/gated.yaml",
        templates: [],
        layout: { path: "workflows/.layout/gated.json", before: null, after: expect.stringContaining('"gated"') },
      },
    });
    expect(action.args).toMatchObject(publish);
    // Nothing is published until the person decides.
    expect(await s.file()).toBe(GATED);

    // A launch admitted before the publish: it captured generation 1 and version 1.
    const before = s.generations.current.snapshot.id;
    const admitted = await s.generations.captureLaunch({ purpose: "workflow", workflowId: "gated" });
    expect(admitted).toMatchObject({ generationId: before, workflow: { id: "gated", version: "1" } });

    const approved = await s.approve(actionId);
    expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
    const executed = approved.result!.action as { status: string; outcome: string; receipt: string };
    expect(executed).toMatchObject({ status: "executed", outcome: "ok" });

    // A new configuration generation is active, with the published version; the draft is gone.
    const after = s.generations.current.snapshot.id;
    expect(after).not.toBe(before);
    expect(s.generations.current.workflows.get("gated").version).toBe("2");
    expect(s.generations.current.workflows.get("gated").name).toBe("Gated, renamed by the coordinator");
    expect(await s.file()).toBe(review.text);
    expect(await s.draft()).toBeNull();
    expect(parsePublishReceipt(executed.receipt)).toEqual({
      workflowId: "gated",
      version: "2",
      activation: "applied",
      generation: after,
    });

    // The launch admitted before keeps its generation and version.
    const kept = await s.generations.restoreDirectLaunch({ generationId: before, workflow: admitted.workflow });
    expect(kept).toMatchObject({ generationId: before, workflow: admitted.workflow });
    expect(kept.workflow.version).toBe("1");

    // Made as the person, with `via` naming the publish action.
    expect(s.audit.records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          operation: "workflowDrafts.publish",
          transport: "coordinator",
          outcome: "succeeded",
          via: { coordinator: s.threadId, action: actionId },
        }),
      ]),
    );
    // The agent hears what was published and that the generation is active.
    await s.turn("go on");
    const prompt = s.agentRecords[0]!.prompts.at(-1)!;
    expect(prompt).toContain("workflow gated published as version 2");
    expect(prompt).toContain(`configuration generation ${after} is active`);
  });

  it("refuses, with nothing proposed, a publish with no approved draft or with a token that is not the review's now", async () => {
    const turns: ScriptedCoordinatorStep[][] = [
      [{ call: "publish_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, reviewToken: "x" } }],
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
    ];
    const s = await setup(turns);
    await s.turn("publish gated");
    expect(s.answer(0)).toMatchObject({ error: { code: "AUTH_FORBIDDEN" } });
    expect(String((s.answer(0).error as { message: string }).message)).toContain("open_workflow_draft");
    expect(await s.actions()).toEqual([]);

    await s.turn("open gated");
    expect((await s.approve(s.answer(1).actionId as string)).ok).toBe(true);
    turns.push([
      ...editAndReview,
      // A token from no review, and the right token at a revision that is no longer the draft's.
      { call: "publish_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 1, reviewToken: "x" } },
    ]);
    await s.turn("rename, review, publish");
    const stale = s.answer(4).error as { code: string; message: string };
    expect(stale.code).toBe("CONFIG_STALE");
    expect(stale.message).toContain("review_workflow_draft again");
    // Only the open was ever an action; nothing was written to the workflow.
    expect((await s.actions()).map((a) => a.tool)).toEqual(["open_workflow_draft"]);
    expect(await s.file()).toBe(GATED);
  });

  /** Up to a proposed publish of the reviewed draft: the session, its review and the action. */
  async function proposed() {
    const turns: ScriptedCoordinatorStep[][] = [
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
      editAndReview,
    ];
    const s = await setup(turns);
    const review = await reviewed(s);
    turns.push([
      {
        call: "publish_workflow_draft",
        arguments: { workflowId: "gated", expectedRevision: 1, reviewToken: review.reviewToken },
      },
    ]);
    await s.turn("publish it");
    return { s, turns, review, actionId: s.answer(3).actionId as string };
  }

  it("refuses at approval, writing nothing, a draft edited since the review", async () => {
    const { s, actionId } = await proposed();
    const edited = await s.call("workflowDrafts.apply", {
      workflowId: "gated",
      expectedRevision: 1,
      ops: [{ op: "setWorkflow", name: "Edited by hand" }],
    });
    expect(edited.ok, JSON.stringify(edited.error)).toBe(true);
    const refused = (await s.approve(actionId)).result!.action as { outcome: string; code: string };
    expect(refused).toMatchObject({ outcome: "failed", code: "CONFIG_STALE" });
    expect(await s.file()).toBe(GATED);
    expect((await s.draft())?.revision).toBe(2);
  });

  it("refuses at the effect boundary a draft discarded and made again to the same bytes: not the draft reviewed", async () => {
    const { s, turns, review, actionId } = await proposed();
    // Discarded, opened again and edited to the same revision and bytes: the same review token, but
    // not the draft the person reviewed.
    expect((await s.call("workflowDrafts.discard", { workflowId: "gated", expectedRevision: 1 })).ok).toBe(true);
    await new Promise((r) => setTimeout(r, 5));
    expect((await s.call("workflowDrafts.open", { workflowId: "gated" })).ok).toBe(true);
    expect((await s.call("workflowDrafts.apply", { workflowId: "gated", expectedRevision: 0, ops: [RENAME] })).ok).toBe(
      true,
    );
    const again = (await s.call("workflowDrafts.review", { workflowId: "gated", expectedRevision: 1 })).result!;
    expect(again.reviewToken).toBe(review.reviewToken);
    const refused = (await s.approve(actionId)).result!.action as { outcome: string; code: string; attempted: boolean };
    expect(refused).toMatchObject({ outcome: "failed", code: "DRAFT_REPLACED", attempted: false });
    // The agent hears that nothing was published, and why.
    turns.push([{ say: "Understood." }]);
    await s.turn("what happened?");
    expect(s.agentRecords[0]!.prompts.at(-1)).toContain(
      "approved, but not published: the draft is not the one the person reviewed",
    );
    expect(await s.file()).toBe(GATED);
    expect((await s.draft())?.revision).toBe(1);
    expect(s.audit.records).not.toEqual(
      expect.arrayContaining([expect.objectContaining({ operation: "workflowDrafts.publish", outcome: "succeeded" })]),
    );
  });

  /** Holds the next publish inside the method, past the guard's own checks, until released. */
  function holdPublish(s: Awaited<ReturnType<typeof setup>>) {
    const real = s.drafts.publish.bind(s.drafts);
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    let reached!: () => void;
    const waiting = new Promise<void>((resolve) => (reached = resolve));
    const spy = vi.spyOn(s.drafts, "publish").mockImplementationOnce(async (...a) => {
      reached();
      await held;
      return real(...a);
    });
    closers.push(() => spy.mockRestore());
    return { waiting, release };
  }

  it("refuses inside publish, writing nothing, when the approver's credential is revoked while it waits", async () => {
    const { s, actionId } = await proposed();
    const hold = holdPublish(s);
    const decision = s.approve(actionId);
    await hold.waiting;
    await s.credentials.revoke(s.credentialId);
    hold.release();
    await decision;
    const action = (await s.thread()).actions[actionId]!;
    // The guard's own authority check inside publish refuses before anything is written.
    expect(action).toMatchObject({ status: "executed", outcome: "failed", code: "AUTH_INVALID", attempted: false });
    expect(await s.file()).toBe(GATED);
    expect(s.generations.current.workflows.get("gated").version).toBe("1");
  });

  it("refuses at the effect boundary, writing nothing, when the approvals stop offering it while publish waits", async () => {
    const { s, actionId } = await proposed();
    const hold = holdPublish(s);
    const decision = s.approve(actionId);
    await hold.waiting;
    s.approvals.mutate = "deny";
    hold.release();
    await decision;
    const action = (await s.thread()).actions[actionId]!;
    expect(action).toMatchObject({ status: "executed", outcome: "failed", code: "AUTH_FORBIDDEN", attempted: false });
    expect(await s.file()).toBe(GATED);
    expect((await s.draft())?.revision).toBe(1);
  });
});

const exists = (path: string) =>
  lstat(path).then(
    () => true,
    () => false,
  );

describe("what else a publish writes, on the card and bound (#1892)", () => {
  const HELLO = "---\nid: mine/hello\n---\nHello from the starter.\n";
  const STARTER = {
    kind: "starter",
    starterId: "hello-starter",
    text: GATED.replace("id: gated", "id: hello-starter"),
    templates: [{ id: "mine/hello", text: HELLO }],
  };
  const PLACE = { op: "place", id: "done", x: 120, y: 40 };

  it("shows and binds a starter's new template and its layout, and writes exactly those", async () => {
    const turns: ScriptedCoordinatorStep[][] = [
      [{ call: "create_workflow_draft", arguments: { workflowId: "fresh", name: "Fresh", from: STARTER } }],
      [
        { call: "edit_workflow_draft", arguments: { workflowId: "fresh", expectedRevision: 0, ops: [PLACE] } },
        { call: "review_workflow_draft", arguments: { workflowId: "fresh", expectedRevision: 1 } },
      ],
    ];
    const s = await setup(turns, { config: "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n" });
    await s.turn("make it from the starter");
    expect((await s.approve(s.answer(0).actionId as string)).ok).toBe(true);
    await s.turn("place a node and review");
    const review = s.answer(2) as { reviewToken: string; writes: unknown };
    turns.push([
      {
        call: "publish_workflow_draft",
        arguments: { workflowId: "fresh", expectedRevision: 1, reviewToken: review.reviewToken },
      },
    ]);
    await s.turn("publish it");
    const actionId = s.answer(3).actionId as string;
    const action = (await s.actions()).find((a) => a.id === actionId)!;
    const stored = CoordinatorReviewedPublishSchema.parse(action.args![COORDINATOR_REVIEWED_KEY]);
    // The card's arguments hold the template's whole text and the layout it writes; the approval
    // binds them by digest.
    expect(stored.writes).toEqual({
      path: "workflows/fresh.yaml",
      templates: [{ id: "mine/hello", path: "templates/mine/hello.md", text: HELLO }],
      layout: { path: "workflows/.layout/fresh.json", before: null, after: expect.stringContaining('"x": 120') },
    });
    expect(stored.writes).toEqual(review.writes);
    expect(await exists(join(s.dir, "templates"))).toBe(false);

    const approved = await s.approve(actionId);
    expect(approved.ok, JSON.stringify(approved.error)).toBe(true);
    expect(approved.result!.action).toMatchObject({ status: "executed", outcome: "ok" });
    // Exactly what the card showed, and nothing else.
    expect(await readFile(join(s.dir, "workflows", "fresh.yaml"), "utf8")).toBe(stored.text);
    expect(await readFile(join(s.dir, "templates", "mine", "hello.md"), "utf8")).toBe(HELLO);
    expect(await readFile(join(s.dir, "workflows", ".layout", "fresh.json"), "utf8")).toBe(stored.writes.layout.after);
    expect(await readdir(join(s.dir, "templates", "mine"))).toEqual(["hello.md"]);
  });

  /** Gated with a published layout, opened and changed in its layout alone, then proposed. */
  async function layoutOnly() {
    const turns: ScriptedCoordinatorStep[][] = [
      [{ call: "open_workflow_draft", arguments: { workflowId: "gated" } }],
      [
        { call: "edit_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 0, ops: [PLACE] } },
        { call: "review_workflow_draft", arguments: { workflowId: "gated", expectedRevision: 1 } },
      ],
    ];
    const s = await setup(turns);
    const published = JSON.stringify({ v: 1, workflowId: "gated", graphs: { "": { s: { x: 1, y: 2 } } } }, null, 2);
    await mkdir(join(s.dir, "workflows", ".layout"));
    await writeFile(join(s.dir, "workflows", ".layout", "gated.json"), `${published}\n`);
    await s.turn("open gated");
    expect((await s.approve(s.answer(0).actionId as string)).ok).toBe(true);
    await s.turn("move a node and review");
    const review = s.answer(2) as { reviewToken: string; text: string };
    turns.push([
      {
        call: "publish_workflow_draft",
        arguments: { workflowId: "gated", expectedRevision: 1, reviewToken: review.reviewToken },
      },
    ]);
    await s.turn("publish it");
    const actionId = s.answer(3).actionId as string;
    const action = (await s.actions()).find((a) => a.id === actionId)!;
    return {
      s,
      actionId,
      before: `${published}\n`,
      stored: CoordinatorReviewedPublishSchema.parse(action.args![COORDINATOR_REVIEWED_KEY]),
    };
  }

  it("shows and binds a layout-only change: the layout file now and as publish writes it", async () => {
    const { s, actionId, before, stored } = await layoutOnly();
    // The workflow's text changes only in its version; the layout is what the person approves.
    expect(stored.text).toBe(GATED.replace('version: "1"', 'version: "2"'));
    expect(stored.writes).toMatchObject({ templates: [], layout: { path: "workflows/.layout/gated.json", before } });
    expect(JSON.parse(stored.writes.layout.after)).toEqual({
      v: 1,
      workflowId: "gated",
      graphs: { "": { s: { x: 1, y: 2 }, done: { x: 120, y: 40 } } },
    });
    expect((await s.approve(actionId)).result!.action).toMatchObject({ outcome: "ok" });
    expect(await readFile(join(s.dir, "workflows", ".layout", "gated.json"), "utf8")).toBe(stored.writes.layout.after);
  });

  it("refuses, overwriting nothing, when the layout file changed since the card showed it", async () => {
    const { s, actionId, before } = await layoutOnly();
    const theirs = before.replace('"x": 1', '"x": 999');
    await writeFile(join(s.dir, "workflows", ".layout", "gated.json"), theirs);
    const refused = (await s.approve(actionId)).result!.action as { outcome: string; code: string };
    expect(refused).toMatchObject({ outcome: "failed", code: "CONFIG_STALE" });
    expect(await readFile(join(s.dir, "workflows", ".layout", "gated.json"), "utf8")).toBe(theirs);
    expect(await s.file()).toBe(GATED);
  });

  it("refuses a new workflow at the effect boundary leaving its previously absent folder absent", async () => {
    const turns: ScriptedCoordinatorStep[][] = [
      [
        {
          call: "create_workflow_draft",
          arguments: { workflowId: "fresh", name: "Fresh", from: { kind: "workflow", workflowId: "gated" } },
        },
      ],
      [{ call: "review_workflow_draft", arguments: { workflowId: "fresh", expectedRevision: 0 } }],
    ];
    // A new workflow goes in the first pattern's folder, which does not exist yet.
    const s = await setup(turns, { config: "workflows: ['flows/new/*.yaml', 'workflows/*.yaml']\ntemplates: []\n" });
    await s.turn("copy gated");
    expect((await s.approve(s.answer(0).actionId as string)).ok).toBe(true);
    await s.turn("review it");
    const review = s.answer(1) as { reviewToken: string; writes: { path: string } };
    expect(review.writes.path).toBe("flows/new/fresh.yaml");
    turns.push([
      {
        call: "publish_workflow_draft",
        arguments: { workflowId: "fresh", expectedRevision: 0, reviewToken: review.reviewToken },
      },
    ]);
    await s.turn("publish it");
    const actionId = s.answer(2).actionId as string;
    // The approvals stop offering it while publish waits, past the guard's own checks.
    const real = s.drafts.publish.bind(s.drafts);
    const spy = vi.spyOn(s.drafts, "publish").mockImplementationOnce(async (...a) => {
      s.approvals.mutate = "deny";
      return real(...a);
    });
    closers.push(() => spy.mockRestore());
    await s.approve(actionId);
    expect((await s.thread()).actions[actionId]).toMatchObject({
      status: "executed",
      outcome: "failed",
      code: "AUTH_FORBIDDEN",
      attempted: false,
    });
    expect(await exists(join(s.dir, "flows"))).toBe(false);
  });
});

describe("an approved publish's effect-boundary check (#1892)", () => {
  const reviewedPublish = {
    workflowId: "gated",
    revision: 1,
    draftCreatedAt: "2026-12-11T00:00:01.000Z",
    baseVersion: "1",
    nextVersion: "2",
    baseText: GATED,
    text: GATED.replace('version: "1"', 'version: "2"'),
    reviewToken: "tok",
    writes: {
      path: "workflows/gated.yaml",
      templates: [{ id: "mine/hello", path: "templates/mine/hello.md", text: "---\nid: mine/hello\n---\nHello.\n" }],
      layout: { path: "workflows/.layout/gated.json", before: null, after: '{ "v": 1 }\n' },
    },
  };
  const boundary = {
    workflowId: "gated",
    owner: "laptop",
    createdAt: reviewedPublish.draftCreatedAt,
    reviewToken: "tok",
    writes: reviewedPublish.writes,
  };
  const ok = { due: true, mayPublish: true };

  it("passes only the same draft with the same review, while due and permitted", () => {
    expect(publishCheck(reviewedPublish, "laptop", boundary, ok)).toBeUndefined();
    expect(publishCheck(reviewedPublish, "laptop", boundary, { ...ok, due: false })?.code).toBe("lapsed");
    expect(publishCheck(reviewedPublish, "laptop", boundary, { ...ok, mayPublish: false })?.code).toBe(
      "AUTH_FORBIDDEN",
    );
    expect(publishCheck(reviewedPublish, "laptop", undefined, ok)?.code).toBe("DRAFT_REPLACED");
    expect(publishCheck(reviewedPublish, "desk", boundary, ok)?.code).toBe("DRAFT_REPLACED");
    expect(
      publishCheck(reviewedPublish, "laptop", { ...boundary, createdAt: "2026-12-11T00:00:02.000Z" }, ok)?.code,
    ).toBe("DRAFT_REPLACED");
    expect(publishCheck(reviewedPublish, "laptop", { ...boundary, workflowId: "other" }, ok)?.code).toBe(
      "DRAFT_REPLACED",
    );
    expect(publishCheck(reviewedPublish, "laptop", { ...boundary, reviewToken: "new" }, ok)?.code).toBe(
      "REVIEW_CHANGED",
    );
    const { reviewToken: _none, ...unreviewed } = boundary;
    expect(publishCheck(reviewedPublish, "laptop", unreviewed, ok)?.code).toBe("REVIEW_CHANGED");
  });

  it("passes only a publish about to write exactly the files the card showed", () => {
    const { writes } = reviewedPublish;
    const { writes: _unsaid, ...withoutWrites } = boundary;
    const template = writes.templates[0]!;
    for (const other of [
      undefined,
      { ...writes, path: "workflows/other.yaml" },
      { ...writes, templates: [] },
      { ...writes, templates: [template, { ...template, id: "mine/extra", path: "templates/mine/extra.md" }] },
      { ...writes, templates: [{ ...template, text: "---\nid: mine/hello\n---\nSomething else.\n" }] },
      { ...writes, layout: { ...writes.layout, before: "{}\n" } },
      { ...writes, layout: { ...writes.layout, after: '{ "v": 2 }\n' } },
    ])
      expect(
        publishCheck(reviewedPublish, "laptop", other ? { ...boundary, writes: other } : withoutWrites, ok),
      ).toMatchObject({ code: "WRITES_CHANGED" });
  });

  it("names only a publish's answer in its receipt", () => {
    const status = {
      savedRevision: "r",
      activeGeneration: "g-2",
      activeRevision: "r",
      state: "active",
      restartRequired: [],
    };
    const result = {
      workflowId: "gated",
      version: "2",
      apply: { outcome: "applied", status, validation: { errors: [] } },
    };
    expect(publishReceipt(result)).toBe("workflow-published:gated@2/applied/g-2");
    expect(publishReceipt({ ...result, version: "two words" })).toBeUndefined();
    expect(publishReceipt({ workflowId: "gated" })).toBeUndefined();
    expect(parsePublishReceipt("workflow-draft:gated@x")).toBeUndefined();
    expect(parsePublishReceipt(undefined)).toBeUndefined();
  });

  describe("through the gateway", () => {
    const target = { workspaceId: randomUUID(), instanceId: randomUUID() };
    const discovery = {
      target,
      protocol: { major: 2, minor: 85 },
      orreryVersion: "test",
      principalId: "laptop",
      authentication: "credential",
      scope: { runs: "all", workflows: "*", permissions: ["config.read", "config.write", "coordinator.use"] },
      operations: ["workflowDrafts.publish", "workflowDrafts.review", "workflowDrafts.open"],
      collections: [],
      asOf: "2026-12-11T00:00:00.000Z",
    };
    const actor = { principalId: "laptop", credentialId: "c" };
    const via = { coordinator: "cth_1", action: "act_9" };
    const call = { workflowId: "gated", expectedRevision: 1, reviewToken: "tok" };
    const approved = { ...call, [COORDINATOR_REVIEWED_KEY]: reviewedPublish };
    const result = {
      workflowId: "gated",
      version: "2",
      apply: {
        outcome: "applied",
        status: {
          savedRevision: "r",
          activeGeneration: "g-2",
          activeRevision: "r",
          state: "active",
          restartRequired: [],
        },
        validation: { errors: [] },
      },
    };
    type Check = ((d: typeof boundary | undefined) => void) | undefined;
    function gateway(
      execute: (method: string, params: unknown, check: Check) => Promise<unknown>,
      mayAct = () => true,
    ) {
      return new CoordinatorGateway({
        invoke: async (_actor, method) => {
          if (method === "operator.discover") return discovery;
          throw new Error(`unexpected ${method}`);
        },
        approvals: () => ({ read: "allow", mutate: "ask" }),
        mayAct,
        execute: async (_actor, method, params, _via, due, check) => {
          if (!due()) throw new CoordinatorDispatchLapsed();
          return execute(method, params, check);
        },
      });
    }

    it("makes the agent's call alone, bound by the check, and fails closed without the review or the check", async () => {
      const seen: unknown[] = [];
      const g = gateway(async (method, params, check) => {
        seen.push([method, params]);
        check?.(boundary);
        return result;
      });
      expect(await g.execute(actor, "publish_workflow_draft", approved, via, () => true)).toMatchObject({
        outcome: "ok",
        made: true,
        receipt: "workflow-published:gated@2/applied/g-2",
      });
      // The daemon's review never reaches the method; the agent's arguments do.
      expect(seen).toEqual([["workflowDrafts.publish", call]]);
      // No review, or one for another token: never made.
      for (const args of [call, { ...approved, reviewToken: "other" }])
        expect(await g.execute(actor, "publish_workflow_draft", args, via, () => true)).toMatchObject({
          outcome: "failed",
          made: false,
          code: "NOT_EXECUTABLE",
        });
      expect(seen).toHaveLength(1);
      // A publish that answered without asking the check is never ok.
      const unbound = gateway(async () => result);
      expect(await unbound.execute(actor, "publish_workflow_draft", approved, via, () => true)).toMatchObject({
        outcome: "unknown",
        code: "unbound",
      });
    });

    it("refuses at the boundary with nothing made when the draft, the review or the authority changed", async () => {
      let allowed = true;
      for (const [draft, code] of [
        [{ ...boundary, reviewToken: "new" }, "REVIEW_CHANGED"],
        [{ ...boundary, createdAt: "2026-12-11T00:00:09.000Z" }, "DRAFT_REPLACED"],
        [undefined, "DRAFT_REPLACED"],
      ] as const) {
        const g = gateway(async (_m, _p, check) => {
          check?.(draft);
          return result;
        });
        expect(await g.execute(actor, "publish_workflow_draft", approved, via, () => true)).toMatchObject({
          outcome: "failed",
          made: false,
          code,
        });
      }
      const revoked = gateway(
        async (_m, _p, check) => {
          allowed = false;
          check?.(boundary);
          return result;
        },
        () => allowed,
      );
      expect(await revoked.execute(actor, "publish_workflow_draft", approved, via, () => true)).toMatchObject({
        outcome: "failed",
        made: false,
        code: "AUTH_FORBIDDEN",
      });
      let due = true;
      const lapsing = gateway(async (_m, _p, check) => {
        due = false;
        check?.(boundary);
        return result;
      });
      expect(await lapsing.execute(actor, "publish_workflow_draft", approved, via, () => due)).toMatchObject({
        outcome: "failed",
        made: false,
        code: "lapsed",
      });
    });

    it("proposes only through a covered review that matches the agent's token", async () => {
      const grant = { actionId: "act_1", workflowId: "gated", createdAt: boundary.createdAt };
      const scope: CoordinatorCallScope = {
        threadId: "cth_1",
        draftGrant: (id) => (id === "gated" ? grant : undefined),
      };
      const reviewResult = {
        revision: 1,
        baseVersion: "1",
        nextVersion: "2",
        baseText: reviewedPublish.baseText,
        text: reviewedPublish.text,
        reviewToken: "tok",
        writes: reviewedPublish.writes,
      };
      const methods: string[] = [];
      const g = gateway(async (method, _params, check) => {
        methods.push(method);
        check?.(boundary);
        return reviewResult;
      });
      const gated = await g.call(actor, "publish_workflow_draft", call, scope);
      expect(gated).toMatchObject({ outcome: "gated", tool: "publish_workflow_draft", effect: "mutate" });
      expect((gated as { args: Record<string, unknown> }).args).toEqual(approved);
      // Only the review was made: publishing waits for the person.
      expect(methods).toEqual(["workflowDrafts.review"]);
      // The agent cannot supply the review itself.
      expect(await g.call(actor, "publish_workflow_draft", approved, scope)).toMatchObject({
        outcome: "error",
        code: "PROTOCOL_MESSAGE",
      });
      // Another token, or no approval in this thread: refused.
      expect(await g.call(actor, "publish_workflow_draft", { ...call, reviewToken: "old" }, scope)).toMatchObject({
        outcome: "error",
        code: "CONFIG_STALE",
      });
      expect(
        await g.call(actor, "publish_workflow_draft", call, { threadId: "cth_1", draftGrant: () => undefined }),
      ).toMatchObject({ outcome: "denied", code: "AUTH_FORBIDDEN" });
      // A diff too large for a card is published in the editor instead.
      const huge = gateway(async (_m, _p, check) => {
        check?.(boundary);
        return { ...reviewResult, text: "x".repeat(70 * 1024) };
      });
      expect(await huge.call(actor, "publish_workflow_draft", call, scope)).toMatchObject({
        outcome: "denied",
        code: "PUBLISH_IN_APP",
      });
      // More new templates than a card draws: published in the editor, never on a partial card.
      const many = gateway(async (_m, _p, check) => {
        check?.(boundary);
        const template = reviewedPublish.writes.templates[0]!;
        return {
          ...reviewResult,
          writes: {
            ...reviewedPublish.writes,
            templates: Array.from({ length: 17 }, (_, i) => ({ ...template, id: `mine/t${i}`, path: `t/${i}.md` })),
          },
        };
      });
      expect(await many.call(actor, "publish_workflow_draft", call, scope)).toMatchObject({
        outcome: "denied",
        code: "PUBLISH_IN_APP",
      });
      // A review that does not say what else publish writes is never proposed.
      const { writes: _unsaid, ...withoutWrites } = reviewResult;
      const silent = gateway(async (_m, _p, check) => {
        check?.(boundary);
        return withoutWrites;
      });
      expect(await silent.call(actor, "publish_workflow_draft", call, scope)).toMatchObject({
        outcome: "error",
        code: "PROTOCOL_MESSAGE",
      });
    });
  });
});
