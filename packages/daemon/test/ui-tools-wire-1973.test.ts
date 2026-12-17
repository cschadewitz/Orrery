/**
 * #1973, the wire half: how a revision arrived, and which coordinator thread a view belongs to.
 *
 * Both are the daemon's own record of the call it verified (ADR 0016, "Authority"). An agent's
 * revision carries the route (`credential`, `coordinator`), and the thread only when the daemon's
 * coordinator gateway made the call for that thread's session. No request field names a surface,
 * a route, a thread or an approval, so a caller cannot make a view belong to a thread, and a
 * thread is never read as proof that anything was approved. Synthetic credentials only.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  PROTOCOL_VERSION,
  UI_EXAMPLE_SPEC,
  UI_VIEW_ROUTES,
  UiProposeViewParamsSchema,
  UiViewsGetResultSchema,
  UiViewsListParamsSchema,
  UiViewsListResultSchema,
  UiViewsSaveParamsSchema,
  UiViewsSaveResultSchema,
  UiViewSummarySchema,
} from "@orrery/protocol";
import { UiViewAuthorSchema } from "@orrery/core";
import { InMemoryUiViewJournal } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, uiCaller, UiViewService, type UiCaller } from "../src/index.js";
import {
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  UI_PERMISSIONS,
  UI_PROPOSER_PERMISSIONS,
  bindPrincipal,
  orchestratorResolver,
  type Permission,
  type Principal,
  type RequestMeta,
} from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

const EXAMPLE = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
const titled = (title: string) => ({ ...EXAMPLE, title });
const THREAD_A = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";
const THREAD_B = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00B";

/** Verified callers as `uiCaller` builds them: the person, an outside agent, a thread's session. */
const person = (principalId: string): UiCaller => ({ actor: { principalId }, authority: "owner" });
const agent = (principalId: string): UiCaller => ({
  actor: { principalId, credentialId: "cred_agent001" },
  authority: "proposer",
  via: { route: "credential" },
});
const session = (principalId: string, threadId: string): UiCaller => ({
  actor: { principalId, credentialId: "cred_owner001" },
  authority: "proposer",
  via: { route: "coordinator", threadId },
});

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

describe("how a revision arrived (#1973)", () => {
  it("is read from the guard's binding: the route always, a thread only from the coordinator's gateway", () => {
    const principal = (permissions: readonly Permission[]): Principal => ({
      id: "casey",
      kind: "credential",
      credentialId: "cred_x001",
      permissions: new Set(permissions),
      scope: { workflows: "*", runs: "all" },
    });
    const bound = (who: Principal, meta: RequestMeta) =>
      uiCaller(bindPrincipal({ orreryVersion: "test", capabilities: [] }, who, meta));
    const proposer = principal(UI_PROPOSER_PERMISSIONS);
    const owner = principal(UI_PERMISSIONS);

    // The person's own call has no route: it is not a proposal.
    expect(bound(owner, { transport: "http" })).not.toHaveProperty("via");
    expect(bound(owner, { transport: "socket" })).not.toHaveProperty("via");
    // A credential that may only propose, over either transport: the route, and never a thread.
    for (const transport of ["http", "socket"] as const)
      expect(bound(proposer, { transport })).toEqual({
        actor: { principalId: "casey", credentialId: "cred_x001" },
        authority: "proposer",
        via: { route: "credential" },
      });
    // The gateway, for a thread's session: the thread it bound, whatever the principal holds.
    for (const who of [owner, proposer])
      expect(bound(who, { transport: "coordinator", coordinator: { threadId: THREAD_A } })).toEqual({
        actor: { principalId: "casey", credentialId: "cred_x001" },
        authority: "proposer",
        via: { route: "coordinator", threadId: THREAD_A },
      });
    // The gateway with no session behind the call binds no thread.
    expect(bound(owner, { transport: "coordinator" }).via).toEqual({ route: "coordinator" });
    expect(UI_VIEW_ROUTES).toEqual(["credential", "coordinator"]);
  });

  it("records the verified route and thread on the revision's author, and the view follows the thread", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const reader = { principalId: "casey" };
    const first = await views.save({ spec: EXAMPLE }, agent("casey"));
    const outside = { kind: "agent", principal: "casey", credentialId: "cred_agent001", via: { route: "credential" } };
    expect(first.view.latest.author).toEqual(outside);
    // An outside agent's proposal belongs to no thread.
    expect(first.view).not.toHaveProperty("threadId");

    const proposed = await views.save(
      { viewId: first.view.id, expectedRevision: 1, spec: titled("Second") },
      session("casey", THREAD_A),
    );
    const fromThread = {
      kind: "agent",
      principal: "casey",
      credentialId: "cred_owner001",
      via: { route: "coordinator", threadId: THREAD_A },
    };
    expect(proposed.view.latest.author).toEqual(fromThread);
    // It belongs to the thread now, and the proposal still did not become current.
    expect(proposed.view).toMatchObject({ threadId: THREAD_A, currentRevision: 1, latestRevision: 2 });
    const got = UiViewsGetResultSchema.parse(await views.get({ viewId: first.view.id, revision: 2 }, reader));
    expect(got.revision.author).toEqual(fromThread);
    expect(got.history.map((revision) => revision.author)).toEqual([outside, fromThread]);
    expect(UiViewSummarySchema.safeParse(proposed.view).success).toBe(true);

    // A person's own save says nothing about a route.
    const mine = await views.save({ spec: titled("Mine") }, person("casey"));
    expect(mine.view.latest.author).toEqual({ kind: "person", principal: "casey" });
    expect(mine.view).not.toHaveProperty("threadId");
  });

  it("takes no surface, route, thread, author or approval from a save's params", () => {
    for (const extra of [
      { surface: "tool" },
      { surface: "person" },
      { via: { route: "coordinator" } },
      { via: { route: "coordinator", threadId: THREAD_A } },
      { via: { route: "coordinator", threadId: THREAD_A, actionId: "act_7" } },
      { via: { route: "credential" } },
      { surface: "tool", via: { route: "coordinator", threadId: THREAD_A } },
      { threadId: THREAD_A },
      { actionId: "act_7" },
      { approved: true },
      { author: { kind: "agent", principal: "casey", via: { route: "coordinator", threadId: THREAD_A } } },
      { author: { kind: "person", principal: "casey" } },
    ]) {
      expect(UiViewsSaveParamsSchema.safeParse({ spec: EXAMPLE, ...extra }).success, JSON.stringify(extra)).toBe(false);
      // The tool's own arguments are the same strict shape: a model cannot say it either.
      expect(UiProposeViewParamsSchema.safeParse({ spec: EXAMPLE, ...extra }).success, JSON.stringify(extra)).toBe(
        false,
      );
    }
    // A reader takes a route it does not know, so a later route does not break an older client.
    expect(
      UiViewAuthorSchema.safeParse({ kind: "agent", principal: "casey", via: { route: "peer-agent" } }).success,
    ).toBe(true);
    expect(
      UiViewAuthorSchema.safeParse({ kind: "agent", principal: "casey", via: { route: "Not A Route" } }).success,
    ).toBe(false);
  });

  it("lists the views of one thread: the caller's own only, by the newest revision the gateway saved", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const casey = { principalId: "casey" };
    const robin = { principalId: "robin" };
    const a = await views.save({ spec: titled("A") }, session("casey", THREAD_A));
    const b = await views.save({ spec: titled("B") }, session("casey", THREAD_B));
    const plain = await views.save({ spec: titled("Plain") }, person("casey"));
    const outside = await views.save({ spec: titled("Outside") }, agent("casey"));
    const theirs = await views.save({ spec: titled("Theirs") }, session("robin", THREAD_A));
    const ids = async (threadId: string | undefined, actor = casey) =>
      UiViewsListResultSchema.parse(await views.list(threadId === undefined ? {} : { threadId }, actor))
        .views.map((view) => view.id)
        .sort();
    expect(await ids(THREAD_A)).toEqual([a.view.id]);
    expect(await ids(THREAD_B)).toEqual([b.view.id]);
    expect(await ids("thr_none")).toEqual([]);
    expect(await ids(undefined)).toEqual([a.view.id, b.view.id, plain.view.id, outside.view.id].sort());
    // Naming a thread shows nothing of another principal's, whoever's thread id it is.
    expect(await ids(THREAD_A, robin)).toEqual([theirs.view.id]);

    // Another thread's session revises A: the view follows the newest revision a gateway saved.
    await views.save({ viewId: a.view.id, expectedRevision: 1, spec: titled("A2") }, session("casey", THREAD_B));
    expect(await ids(THREAD_A)).toEqual([]);
    expect(await ids(THREAD_B)).toEqual([a.view.id, b.view.id].sort());
    // A person's own revision, and an outside agent's, leave it where it was and move no other view.
    await views.save({ viewId: a.view.id, expectedRevision: 2, spec: titled("A3") }, person("casey"));
    await views.save({ viewId: a.view.id, expectedRevision: 3, spec: titled("A4") }, agent("casey"));
    expect(await ids(THREAD_B)).toEqual([a.view.id, b.view.id].sort());
    // A thread a journal names by any other route is not a binding: only the gateway's is read.
    const forged = await views.save(
      { spec: titled("Forged") },
      {
        actor: { principalId: "casey", credentialId: "cred_agent001" },
        authority: "proposer",
        via: { route: "credential", threadId: THREAD_A },
      },
    );
    expect(forged.view).not.toHaveProperty("threadId");
    expect(await ids(THREAD_A)).toEqual([]);
    expect(UiViewsListParamsSchema.safeParse({ threadId: "thr a" }).success).toBe(false);
    expect(UiViewsListParamsSchema.safeParse({ threadId: THREAD_B, status: "draft" }).success).toBe(true);
  });
});

describe("over the daemon's own transports (#1973)", () => {
  type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string } };

  async function setup() {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
    const { orchestrator: orc } = emptyFixture();
    const reads = new ReadModel({ orchestrator: orc });
    const credentials = new CredentialStore();
    const audit = new MemoryAuditSink();
    const tokens = {
      owner: (await credentials.issue({ principal: "casey", preset: "owner" })).token,
      // The person's agent: their principal, and a proposer's two grants.
      proposer: (
        await credentials.issue({
          principal: "casey",
          permissions: [...UI_PROPOSER_PERMISSIONS],
          scope: { workflows: "*", runs: "all" },
        })
      ).token,
    };
    const daemon = await startDaemon({
      capabilities: ["runs.read", "runs.control"],
      orreryVersion: "test",
      reads,
      source: orc,
      control: new ControlModel({ orchestrator: orc, reads }),
      uiViewSource: { journal: new InMemoryUiViewJournal() },
      auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc), audit },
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
    return { call, tokens };
  }
  const credentialOf = (token: string) => token.split(".")[1]!;

  it("a proposer cannot bind a thread, name a route or claim an approval: the daemon records what it saw", async () => {
    const { call, tokens } = await setup();
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(144);
    // Every attempt to say where a proposal came from is refused whole; nothing is written.
    for (const extra of [
      { via: { route: "coordinator", threadId: THREAD_A } },
      { via: { route: "coordinator", threadId: THREAD_A, actionId: "act_7" } },
      { surface: "tool", via: { route: "coordinator", threadId: THREAD_A } },
      { threadId: THREAD_A },
      { actionId: "act_7" },
      { approved: true },
      { surface: "person" },
      { author: { kind: "person", principal: "casey" } },
    ])
      for (const token of [tokens.proposer, tokens.owner])
        expect(
          (await call(token, "ui.views.save", { spec: EXAMPLE, ...extra })).error?.code,
          JSON.stringify(extra),
        ).toBe("PROTOCOL_MESSAGE");
    expect((await call(tokens.owner, "ui.views.list")).result!["views"]).toEqual([]);

    // What it may do: propose. The record says an agent, the credential, the route, and no thread.
    const saved = UiViewsSaveResultSchema.parse(
      (await call(tokens.proposer, "ui.views.save", { spec: EXAMPLE })).result,
    );
    expect(saved.view.latest.author).toEqual({
      kind: "agent",
      principal: "casey",
      credentialId: credentialOf(tokens.proposer),
      via: { route: "credential" },
    });
    expect(saved.view).not.toHaveProperty("threadId");
    // So the view is in no thread's list, for the proposer or for the person.
    for (const token of [tokens.proposer, tokens.owner]) {
      expect(
        UiViewsListResultSchema.parse((await call(token, "ui.views.list", { threadId: THREAD_A })).result).views,
      ).toEqual([]);
      expect(UiViewsListResultSchema.parse((await call(token, "ui.views.list")).result).views).toHaveLength(1);
    }
    // The person's own save over the same transport is a person's, with no route at all.
    const mine = UiViewsSaveResultSchema.parse(
      (await call(tokens.owner, "ui.views.save", { spec: titled("Mine") })).result,
    );
    expect(mine.view.latest.author).toEqual({
      kind: "person",
      principal: "casey",
      credentialId: credentialOf(tokens.owner),
    });
    expect(mine.view).not.toHaveProperty("threadId");
  });
});
