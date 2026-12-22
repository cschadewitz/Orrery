/**
 * The coordinator designs and revises a view (#1974, U2.3; experimental flags `coordinator` and
 * `agent-ui`), end to end through the real daemon, transport, gateway and guard with the scripted
 * stand-in agent: "show me a dashboard of active work" is one card whose arguments carry the
 * daemon's reading of the proposal (`proposed`); approving it saves a draft as the person's own,
 * recorded as an agent's revision from the thread and action; the person comments, the agent reads
 * the comment with `get_ui_feedback` and proposes revision 2, which that one approval covers: no
 * second card, journaled with `coveredBy`. A denied or expired card leaves no view, and the journal
 * and `audit.jsonl` show the approver as the actor and the thread and action as the route.
 * Synthetic credentials.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, FakeClock } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import {
  COORDINATOR_PROPOSED_VIEW_KEY,
  CoordinatorActionsListResultSchema,
  CoordinatorProposedViewSchema,
  CoordinatorThreadResultSchema,
  UI_EXAMPLE_SPEC,
  UiFeedbackListResultSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal, InMemoryUiViewJournal } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorStep } from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  FileAuditSink,
  OwnershipStore,
  UI_PERMISSIONS,
  bindPrincipal,
  orchestratorResolver,
} from "../src/auth/index.js";
import { uiCaller } from "../src/ui/caller.js";
import {
  COORDINATOR_ACTION_PERMISSIONS,
  COORDINATOR_READ_PERMISSIONS,
  parseViewReceipt,
  viewGrant,
  viewReceipt,
} from "../src/coordinator/index.js";
import { fixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message?: string } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator,agent-ui");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
const DASHBOARD = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
/** Revision 2: the same view, its title saying what the person asked for. */
const REVISED = { ...DASHBOARD, title: "Active work, newest first" };
/** The daemon's reading of DASHBOARD, as a card draws it. */
const READ = {
  kind: "new",
  title: "Active work",
  sources: [
    { source: "inputs.list", permission: "runs.read" },
    { source: "agents.sessionSlots", permission: "agents.read" },
    { source: "runs.countByStatus", permission: "runs.read" },
    { source: "runs.list", permission: "runs.read" },
    { source: "runs.countByWorkflow", permission: "runs.read" },
    { source: "agents.list", permission: "agents.read" },
  ],
  notes: 1,
  components: 15,
  addresses: 0,
  specBytes: expect.any(Number),
};
const UI_READS = ["get_ui_catalog", "validate_ui_view", "list_ui_views", "get_ui_view", "get_ui_feedback"];

async function setup(
  turns: ScriptedCoordinatorStep[][],
  opts: {
    actionExpiryMinutes?: number;
    clock?: FakeClock;
    /** The view journal the daemon writes to; a plain in-memory one when absent. */
    uiJournal?: InMemoryUiViewJournal;
    /** The `coordinator.approvals` in force, read afresh at every check, so a test can change them. */
    approvals?: { read: "allow"; message: "ask"; mutate: "ask" | "deny"; run: "ask" };
  } = {},
) {
  const f = await fixture();
  const dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-views-"));
  closers.push(() => rm(dir, { recursive: true, force: true }));
  const auditFile = join(dir, "audit.jsonl");
  const audit = new FileAuditSink(auditFile);
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  // Issued with the flags on: the owner preset holds the ui grants only then.
  const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
  const workspaceId = randomUUID();
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: { prompts: string[]; calls: { tool: string; result: { content: { text: string }[] } }[] }[] = [];
  const factory = scriptedCoordinatorFactory({ turns, onOpen: (record) => records.push(record) });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal(opts.clock ? { clock: opts.clock } : undefined);
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity: { workspaceId, instanceId: randomUUID() },
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    uiViewSource: { journal: opts.uiJournal ?? new InMemoryUiViewJournal() },
    coordinatorSource: {
      service: {
        journal,
        ...(opts.clock ? { clock: opts.clock } : {}),
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: opts.approvals ?? { read: "allow", message: "ask", mutate: "ask", run: "ask" },
          // A mandate never covers a proposal (#1974), even one that is in force.
          mandates: { maxActions: 20, maxHours: 24 },
          ...(opts.actionExpiryMinutes !== undefined ? { actionExpiryMinutes: opts.actionExpiryMinutes } : {}),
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
      resolver: orchestratorResolver(f.orchestrator),
      audit,
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${owner}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const ok = async (method: string, params: unknown = {}) => {
    const answer = await call(method, params);
    expect(answer.ok, `${method}: ${JSON.stringify(answer.error)}`).toBe(true);
    return answer.result!;
  };
  const threadId = ((await ok("coordinator.threads.open", {})) as { thread: { id: string } }).thread.id;
  const thread = async () =>
    CoordinatorThreadResultSchema.parse(await ok("coordinator.threads.get", { threadId })).thread;
  const turn = async (text: string) => {
    await ok("coordinator.send", { threadId, text });
    await vi.waitFor(async () => expect((await thread()).runningTurn).toBeUndefined(), { timeout: 5000 });
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse(await ok("coordinator.actions.list", { threadId })).actions;
  const decide = async (actionId: string, decision: "approve" | "deny") => {
    const action = (await actions()).find((a) => a.id === actionId)!;
    return ok("coordinator.actions.decide", {
      threadId,
      actionId,
      decision,
      ...(decision === "approve" ? { argsDigest: action.argsDigest } : {}),
    });
  };
  /** What the agent was answered for its `n`th call, parsed. */
  const answer = (n: number) =>
    JSON.parse(records.flatMap((r) => r.calls)[n]!.result.content[0]!.text) as Record<string, unknown>;
  const views = async () => UiViewsListResultSchema.parse(await ok("ui.views.list", {})).views;
  const auditRecords = async () => {
    await audit.flush();
    return (await readFile(auditFile, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line) as Record<string, unknown>);
  };
  return { call, ok, threadId, thread, turn, actions, decide, answer, views, journal, records, auditRecords };
}

// A view journal whose appends can be held after the dispatch's own check passed: the covered
// revision's last check must be asked again under the journal's lock, where it now refuses.
class HeldJournal extends InMemoryUiViewJournal {
  hold: Promise<void> | undefined;
  reached: (() => void) | undefined;
  override async append(...args: Parameters<InMemoryUiViewJournal["append"]>) {
    if (this.hold) {
      this.reached?.();
      await this.hold;
    }
    return super.append(...args);
  }
}

/** The view the agent's proposals revise, and the comment it addresses, as the test learns them. */
const state: { viewId?: string; feedbackId?: string } = {};

describe("the coordinator designs and revises a view (#1974)", () => {
  it("offers the ui reads and the proposal, narrowed: no decision about a view, and never under a mandate", async () => {
    const s = await setup([[{ say: "Ready." }]]);
    const tools = ((await s.ok("coordinator.tools.list", { threadId: s.threadId })) as { tools: { name: string }[] })
      .tools;
    const names = tools.map((t) => t.name);
    expect(names).toEqual(expect.arrayContaining([...UI_READS, "propose_ui_view"]));
    expect(names.filter((n) => /ui/.test(n)).sort()).toEqual([...UI_READS, "propose_ui_view"].sort());
    expect(COORDINATOR_READ_PERMISSIONS).toContain("ui.read");
    expect(COORDINATOR_ACTION_PERMISSIONS).toContain("ui.propose");
    for (const p of ["ui.manage", "ui.data.read"]) {
      expect(COORDINATOR_READ_PERMISSIONS as readonly string[]).not.toContain(p);
      expect(COORDINATOR_ACTION_PERMISSIONS as readonly string[]).not.toContain(p);
    }
    // A mandate may not even be asked to cover a proposal.
    const mandate = (tools as { name: string; inputSchema: unknown }[]).find((t) => t.name === "request_mandate");
    expect(JSON.stringify(mandate?.inputSchema)).not.toContain("propose_ui_view");
  });

  it("records the action an approved or covered save was made under, from the daemon's own metadata alone", () => {
    const principal = {
      id: "laptop",
      kind: "credential" as const,
      credentialId: "cred_x001",
      permissions: new Set(UI_PERMISSIONS),
      scope: { workflows: "*" as const, runs: "all" as const },
    };
    const ctx = { orreryVersion: "test", capabilities: [] };
    const threadId = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";
    // The execution path's metadata: the thread and the action, beside `via`.
    expect(
      uiCaller(
        bindPrincipal(ctx, principal, {
          transport: "coordinator",
          via: { coordinator: threadId, action: "act_1" },
          coordinator: { threadId, actionId: "act_1" },
        }),
      ).via,
    ).toEqual({ route: "coordinator", threadId, actionId: "act_1" });
    // A read for a session names the thread only; the person's own client names neither.
    expect(
      uiCaller(bindPrincipal(ctx, principal, { transport: "coordinator", coordinator: { threadId } })).via,
    ).toEqual({ route: "coordinator", threadId });
    expect(uiCaller(bindPrincipal(ctx, principal, { transport: "http" })).via).toBeUndefined();
  });

  it("offers no ui tool with agent-ui off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
    const s = await setup([[{ say: "Ready." }]]);
    const tools = ((await s.ok("coordinator.tools.list", { threadId: s.threadId })) as { tools: { name: string }[] })
      .tools;
    expect(tools.map((t) => t.name).filter((n) => /ui/.test(n))).toEqual([]);
  });

  it("asks once for a dashboard, saves it as the person's draft, and covers the revision that answers their comment", async () => {
    const s = await setup([
      // "Show me a dashboard of active work": read the catalog, check, propose. One card.
      [
        { call: "get_ui_catalog" },
        { call: "validate_ui_view", arguments: { spec: DASHBOARD } },
        { call: "propose_ui_view", arguments: { spec: DASHBOARD } },
        { say: "I proposed a dashboard; approve it to see it." },
      ],
      // "Ask the coordinator to revise": read the open comments, propose revision 2 addressing them.
      [
        { follow: () => [{ call: "get_ui_feedback", arguments: { viewId: state.viewId!, open: true } }] },
        {
          follow: () => [
            {
              call: "propose_ui_view",
              arguments: {
                viewId: state.viewId!,
                expectedRevision: 1,
                spec: REVISED,
                note: "Newest runs first.",
                addresses: [state.feedbackId!],
              },
            },
          ],
        },
        { say: "Revision 2 is ready." },
      ],
      [{ say: "Done." }],
    ]);

    await s.turn("show me a dashboard of active work");
    expect(s.answer(0)).toHaveProperty("components");
    expect(s.answer(1)).toMatchObject({ valid: true });
    const waiting = s.answer(2);
    expect(waiting).toMatchObject({ waiting: true, actionId: expect.stringMatching(/^act_/) });
    // One card, and its arguments carry the daemon's reading of the view beside the agent's.
    const [card] = await s.actions();
    expect(await s.actions()).toHaveLength(1);
    expect(card).toMatchObject({ id: waiting.actionId, tool: "propose_ui_view", status: "proposed" });
    expect(card!.args).toMatchObject({ spec: DASHBOARD, [COORDINATOR_PROPOSED_VIEW_KEY]: READ });
    expect(CoordinatorProposedViewSchema.safeParse(card!.args![COORDINATOR_PROPOSED_VIEW_KEY]).success).toBe(true);
    // Nothing saved before the person decides.
    expect(await s.views()).toEqual([]);

    const decided = (await s.decide(card!.id, "approve")) as {
      action: { id: string; status: string; outcome: string; receipt: string };
    };
    expect(decided.action).toMatchObject({ status: "executed", outcome: "ok" });
    const viewId = parseViewReceipt(decided.action.receipt)!;
    expect(decided.action.receipt).toBe(viewReceipt(viewId));
    state.viewId = viewId;
    // The person's own draft, linked to the thread, recorded as an agent's from this thread and action.
    const via = { route: "coordinator", threadId: s.threadId, actionId: card!.id };
    const [view] = await s.views();
    expect(view).toMatchObject({ id: viewId, status: "draft", currentRevision: 1, latestRevision: 1 });
    expect(view!.threadId).toBe(s.threadId);
    expect(view!.latest.author).toMatchObject({ kind: "agent", principal: "laptop", via });
    // The call's journaled result names the view.
    const journaled = (await s.journal.state(s.threadId)).thread!;
    expect(journaled.toolCalls[card!.callId]?.result?.refs).toContain(viewId);

    // The person comments on its table from their own client.
    const comment = (await s.ok("ui.feedback.add", {
      viewId,
      revision: 1,
      nodeId: "active-table",
      text: "Show the newest runs first.",
    })) as { feedback: { id: string } };
    state.feedbackId = comment.feedback.id;

    await s.turn("revise the dashboard: see my comment");
    // Told at the start of the turn how the card came out, and that it covers revisions.
    const prompt = s.records[0]!.prompts[1]!;
    expect(prompt).toContain(`view ${viewId}`);
    expect(prompt).toContain("Later revisions of this view");
    const feedback = UiFeedbackListResultSchema.parse(s.answer(3));
    expect(feedback.feedback).toEqual([
      expect.objectContaining({ id: state.feedbackId, nodeId: "active-table", text: "Show the newest runs first." }),
    ]);
    // Revision 2 answers at once: no second card.
    expect(s.answer(4)).toMatchObject({ created: false, revision: 2, view: { id: viewId, latestRevision: 2 } });
    expect(await s.actions()).toHaveLength(1);
    const after = (await s.journal.state(s.threadId)).thread!;
    const covered = Object.values(after.toolCalls).filter((c) => c.result?.coveredBy !== undefined);
    expect(covered.map((c) => [c.tool, c.result!.outcome, c.result!.coveredBy])).toEqual([
      ["propose_ui_view", "ok", card!.id],
    ]);
    expect(covered[0]!.result!.refs).toContain(viewId);
    expect(viewGrant(after, viewId)).toEqual({ actionId: card!.id, viewId });

    // The revision waits for the person: it did not become the one they see, and it addressed the comment.
    const got = UiViewsGetResultSchema.parse(await s.ok("ui.views.get", { viewId, revision: 2 }));
    expect(got.view).toMatchObject({ status: "draft", currentRevision: 1, latestRevision: 2, threadId: s.threadId });
    expect(got.revision).toMatchObject({
      number: 2,
      note: "Newest runs first.",
      addresses: [state.feedbackId],
      author: { kind: "agent", principal: "laptop", via },
    });
    // The person compares, uses revision 2 and pins it: their own acts, never the coordinator's.
    await s.ok("ui.views.activate", { viewId, revision: 2 });
    await s.ok("ui.views.pin", { viewId });
    expect((await s.views())[0]).toMatchObject({ status: "kept", pinned: true, currentRevision: 2 });

    // audit.jsonl: both saves made as the approver, through the coordinator, with the thread and action.
    const saves = (await s.auditRecords()).filter((r) => r.operation === "ui.views.save");
    expect(saves).toHaveLength(2);
    for (const record of saves)
      expect(record).toMatchObject({
        transport: "coordinator",
        actor: expect.objectContaining({ principal: "laptop" }),
        outcome: "succeeded",
        via: { coordinator: s.threadId, action: card!.id },
      });
  });

  it("saves no first proposal when the approver's authority is withdrawn while its write waits in line", async () => {
    const uiJournal = new HeldJournal();
    const approvals = {
      read: "allow" as const,
      message: "ask" as const,
      mutate: "ask" as "ask" | "deny",
      run: "ask" as const,
    };
    const s = await setup([[{ call: "propose_ui_view", arguments: { spec: DASHBOARD } }, { say: "Proposed." }]], {
      uiJournal,
      approvals,
    });
    await s.turn("show me a dashboard of active work");
    const [card] = await s.actions();

    let release!: () => void;
    uiJournal.hold = new Promise<void>((resolve) => (release = resolve));
    const reached = new Promise<void>((resolve) => (uiJournal.reached = resolve));
    // The approval passes every check up to the dispatch, then its save waits for the journal.
    const decided = s.decide(card!.id, "approve");
    await reached;
    approvals.mutate = "deny";
    uiJournal.hold = undefined;
    release();
    const action = ((await decided) as { action: { status: string; outcome: string; receipt: string } }).action;

    // No view was written, and the action did not come out ok.
    expect(await uiJournal.list()).toEqual([]);
    expect(await s.views()).toEqual([]);
    expect(action).toMatchObject({ status: "executed", outcome: "failed" });
    expect(parseViewReceipt(action.receipt)).toBeUndefined();
  });

  it("saves no covered revision when the person's authority is withdrawn while its write waits in line", async () => {
    const uiJournal = new HeldJournal();
    const approvals = {
      read: "allow" as const,
      message: "ask" as const,
      mutate: "ask" as "ask" | "deny",
      run: "ask" as const,
    };
    const s = await setup(
      [
        [{ call: "propose_ui_view", arguments: { spec: DASHBOARD } }, { say: "Proposed." }],
        [
          {
            follow: () => [
              { call: "propose_ui_view", arguments: { viewId: state.viewId!, expectedRevision: 1, spec: REVISED } },
            ],
          },
          { say: "Tried." },
        ],
      ],
      { uiJournal, approvals },
    );
    await s.turn("show me a dashboard of active work");
    const [card] = await s.actions();
    const decided = (await s.decide(card!.id, "approve")) as { action: { receipt: string } };
    const viewId = parseViewReceipt(decided.action.receipt)!;
    state.viewId = viewId;
    const eventsBefore = (await uiJournal.read(viewId)).length;

    let release!: () => void;
    uiJournal.hold = new Promise<void>((resolve) => (release = resolve));
    const reached = new Promise<void>((resolve) => (uiJournal.reached = resolve));
    await s.ok("coordinator.send", { threadId: s.threadId, text: "make it newest first" });
    // The covered save passed its dispatch check and now waits for the journal.
    await reached;
    // The person withdraws the coordinator's authority to change anything, then the write goes on.
    approvals.mutate = "deny";
    uiJournal.hold = undefined;
    release();
    await vi.waitFor(async () => expect((await s.thread()).runningTurn).toBeUndefined(), { timeout: 5000 });

    // No revision was written: the journal holds exactly what it held, and the view is still at 1.
    expect(await uiJournal.read(viewId)).toHaveLength(eventsBefore);
    const [view] = await s.views();
    expect(view).toMatchObject({ id: viewId, latestRevision: 1 });
    // The model hears a denial, and the thread records the covered call as denied, not ok.
    expect(s.answer(1)).toMatchObject({
      error: { code: "AUTH_FORBIDDEN", message: expect.stringContaining("the revision was not saved") },
    });
    const after = (await s.journal.state(s.threadId)).thread!;
    const covered = Object.values(after.toolCalls).filter((c) => c.result?.coveredBy !== undefined);
    expect(covered.map((c) => c.result!.outcome)).toEqual(["denied"]);
  });

  it("refuses an invalid spec back to the model with the validator's issues, and proposes nothing", async () => {
    const bad = { ...DASHBOARD, root: { id: "root", kind: "chart" } };
    const s = await setup([[{ call: "propose_ui_view", arguments: { spec: bad } }]]);
    await s.turn("show me a chart");
    const refused = s.answer(0).error as { code: string; message: string };
    expect(refused.code).toBe("UI_VIEW_INVALID");
    expect(refused.message).toContain("root.kind: unknown-kind");
    expect(refused.message).toContain("nothing was proposed");
    expect(await s.actions()).toEqual([]);
    expect(await s.views()).toEqual([]);
  });

  it("never takes `proposed` from the agent", async () => {
    const s = await setup([
      [
        {
          call: "propose_ui_view",
          arguments: { spec: DASHBOARD, [COORDINATOR_PROPOSED_VIEW_KEY]: { ...READ, specBytes: 1, title: "Nothing" } },
        },
      ],
    ]);
    await s.turn("show me a dashboard");
    expect(s.answer(0)).toMatchObject({ error: { code: "PROTOCOL_MESSAGE" } });
    expect(await s.actions()).toEqual([]);
  });

  it("asks again for a view no approval in this thread covers", async () => {
    const s = await setup([
      [
        {
          follow: () => [
            { call: "propose_ui_view", arguments: { viewId: state.viewId!, expectedRevision: 1, spec: REVISED } },
          ],
        },
      ],
    ]);
    // The person's own view: no card in this thread ever covered it.
    const mine = (await s.ok("ui.views.save", { spec: DASHBOARD })) as { view: { id: string } };
    state.viewId = mine.view.id;
    await s.turn("make my dashboard newest-first");
    expect(s.answer(0)).toMatchObject({ waiting: true });
    const [card] = await s.actions();
    expect(card!.args![COORDINATOR_PROPOSED_VIEW_KEY]).toEqual({
      ...READ,
      kind: "revision",
      viewId: mine.view.id,
      expectedRevision: 1,
      title: "Active work, newest first",
      specBytes: expect.any(Number),
    });
    expect((await s.views())[0]).toMatchObject({ latestRevision: 1 });
  });

  it("denied: leaves no view, and the model hears a denial", async () => {
    const s = await setup([[{ call: "propose_ui_view", arguments: { spec: DASHBOARD } }], [{ say: "Understood." }]]);
    await s.turn("show me a dashboard of active work");
    const [card] = await s.actions();
    const decided = (await s.decide(card!.id, "deny")) as { action: { status: string } };
    expect(decided.action.status).toBe("denied");
    expect(await s.views()).toEqual([]);
    await s.turn("ok");
    expect(s.records[0]!.prompts[1]).toContain(`Action ${card!.id} (propose_ui_view`);
    expect(s.records[0]!.prompts[1]).toContain("denied by the person; nothing was done");
    // A denied card covers nothing.
    expect(viewGrant((await s.journal.state(s.threadId)).thread!, "view_01HZZZZZZZZZZZZZZZZZZZZZZZ")).toBeUndefined();
  });

  it("expired: never becomes a yes, and leaves no view", async () => {
    const clock = new FakeClock(Date.now());
    const s = await setup([[{ call: "propose_ui_view", arguments: { spec: DASHBOARD } }], [{ say: "Understood." }]], {
      actionExpiryMinutes: 1,
      clock,
    });
    await s.turn("show me a dashboard of active work");
    const [card] = await s.actions();
    clock.advance(2 * 60_000);
    const late = await s.call("coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: card!.id,
      decision: "approve",
      argsDigest: card!.argsDigest,
    });
    expect(late.ok).toBe(false);
    await vi.waitFor(async () => expect((await s.actions())[0]!.status).toBe("expired"), { timeout: 5000 });
    expect(await s.views()).toEqual([]);
    await s.turn("ok");
    expect(s.records[0]!.prompts[1]).toContain("expired with no decision; nothing was done. It is not a yes.");
  });
});
