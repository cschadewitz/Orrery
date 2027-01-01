/**
 * `ui.data.query` through the real transports, guard and credential store (#1968): a stored
 * revision of the caller's own view, each binding read as the caller. Synthetic credentials only.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { newId, sealUiSpec, type UiViewAuthor } from "@orrery/core";
import {
  DISCOVERY_ADDED_AFTER_2_36,
  PROTOCOL_VERSION,
  UI_DATA_LIMITS,
  UI_DATA_METHODS,
  UI_DATA_QUERY_METHOD,
  UI_DATA_QUERY_REFUSALS,
  UI_EXAMPLE_SPEC,
  UI_METHODS,
  UI_METHOD_GRANTS,
  UI_PROPOSER_GRANTS,
  UI_READ_METHODS,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_SAVE_METHOD,
  UI_VIEW_REFUSALS,
  UiDataQueryResultSchema,
  type UiBindingResult,
  type UiDataQueryResult,
} from "@orrery/protocol";
import { InMemoryUiViewJournal } from "@orrery/store";
import { methodsFor, startDaemon, type MethodContext } from "@orrery/daemon";
import {
  CredentialStore,
  OPERATIONS,
  PRESETS,
  UI_OWNER_PERMISSIONS,
  UI_PROPOSER_PERMISSIONS,
  authInvalid,
  bindPrincipal,
  type Principal,
} from "../src/auth/index.js";
import { UiViewService } from "../src/ui/index.js";
import { UiDataRateLimiter, uiDataAccess } from "../src/ui/data/index.js";
import { uiDataFixture } from "./ui-data-fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message?: string; details?: Record<string, unknown> };
};

const fixtureSpec = (file: string): string =>
  readFileSync(fileURLToPath(new URL(`../../protocol/fixtures/agent-ui-v1/valid/${file}`, import.meta.url)), "utf8");
/** The run-detail fixture, about `runId`. */
const runDetail = (runId: string): unknown =>
  JSON.parse(fixtureSpec("run-detail.json").replaceAll("run_01JABCDEFGHJKMNPQRSTVWXYZ0", runId));
const person = (principal: string): UiViewAuthor => ({ kind: "person", principal });

const closers: (() => Promise<void> | void)[] = [];
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { flag?: boolean; views?: boolean; stored?: { owner: string; spec: unknown }[] } = {}) {
  // The flag decides what an owner credential is issued with, so it is set before any is.
  vi.stubEnv("ORRERY_EXPERIMENTAL", options.flag === false ? "" : "agent-ui");
  const f = await uiDataFixture();
  const journal = new InMemoryUiViewJournal({ clock: f.clock });
  // What a journal may hold that no save would write: put there before the daemon reads it.
  const stored: string[] = [];
  for (const { owner, spec } of options.stored ?? []) {
    const viewId = newId("view", f.clock.now());
    await journal.append(viewId, {
      type: "view.created",
      author: person(owner),
      payload: { viewId, owner, title: "A view", ...sealUiSpec(spec) },
    });
    stored.push(viewId);
  }
  const credentials = new CredentialStore();
  const issue = async (principal: string, permissions: readonly string[], scope = PRESETS.viewer.scope) =>
    credentials.issue({ principal, permissions: [...permissions] as never, scope });
  const VIEWS = ["ui.read", "ui.propose", "ui.manage", "ui.data.read"];
  const issued = {
    owner: await credentials.issue({ principal: "owner", preset: "owner" }),
    /**
     * The owner's agent: the same principal, every read a view could show, and of the view grants
     * only a proposer's. It may read specs and propose, and may not have a view resolved.
     */
    proposer: await issue("owner", [...PRESETS.viewer.permissions, ...UI_PROPOSER_PERMISSIONS]),
    /** Another person who may read everything, and has views of their own. */
    other: await issue("other", [...PRESETS.viewer.permissions, ...VIEWS]),
    /** Its own runs only, and views. */
    alice: await issue("alice", [...PRESETS.client.permissions, ...VIEWS], PRESETS.client.scope),
    /** Views and nothing they could show. */
    designer: await issue("designer", VIEWS, { workflows: ["gated"], runs: "owned" }),
    /** Everything a view could show, but not views. */
    viewer: await credentials.issue({ principal: "viewer", preset: "viewer" }),
  };
  const tokens = Object.fromEntries(Object.entries(issued).map(([name, value]) => [name, value.token])) as Record<
    keyof typeof issued,
    string
  >;
  const daemon = await startDaemon({
    capabilities: ["runs.read", "plan.read"],
    orreryVersion: "test",
    reads: f.ctx.reads,
    agents: f.ctx.agents,
    source: f.orchestrator,
    auth: { mode: "token", credentials, ownership: f.ownership, resolver: f.authorizer.resolver, audit: f.audit },
    // The fixture has no control model; its views are still written, through `ui.views.save`.
    // On the fixture's clock, as its journal is: by the real one, a draft stored here expires 14 days on.
    ...(options.views === false
      ? {}
      : { uiViewSource: { journal, readOnly: false, now: () => new Date(f.clock.now()) } }),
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
  const query = async (
    token: string,
    viewId: string,
    revision = 1,
    bindings?: string[],
  ): Promise<UiDataQueryResult> => {
    const answer = await call(token, UI_DATA_QUERY_METHOD, { viewId, revision, ...(bindings ? { bindings } : {}) });
    expect(answer.error).toBeUndefined();
    return UiDataQueryResultSchema.parse(answer.result);
  };
  /** A view `token`'s principal saved, whose first revision is `spec`. */
  const save = async (token: string, spec: unknown): Promise<string> => {
    const answer = await call(token, UI_VIEWS_SAVE_METHOD, { spec });
    expect(answer.error).toBeUndefined();
    return (answer.result!["view"] as { id: string }).id;
  };
  return { f, journal, credentials, issued, tokens, call, query, save, daemon, stored };
}

const ok = (result: UiBindingResult | undefined): UiBindingResult & { state: "ok" } => {
  expect(result).toMatchObject({ state: "ok" });
  return result as UiBindingResult & { state: "ok" };
};
const runIds = (result: UiBindingResult | undefined): string[] =>
  ok(result)
    .rows!.items.map((row) => (row["run"] as { id: string }).id)
    .sort();

describe("the method", () => {
  it("is declared a read under its own grant, ui.data.read, with no resource of its own", () => {
    expect(UI_DATA_METHODS).toEqual(["ui.data.query"]);
    expect(UI_READ_METHODS).toContain(UI_DATA_QUERY_METHOD);
    expect(UI_METHODS).toContain(UI_DATA_QUERY_METHOD);
    expect(OPERATIONS[UI_DATA_QUERY_METHOD]).toEqual({ permission: "ui.data.read", resource: "none" });
    // The viewer's grant is not the designer's: no method shares it, and a proposer does not hold it.
    expect(UI_METHOD_GRANTS["ui.data.read"]).toEqual(["ui.data.query"]);
    expect(UI_METHOD_GRANTS["ui.read"]).not.toContain(UI_DATA_QUERY_METHOD);
    expect(UI_PROPOSER_GRANTS).not.toContain("ui.data.read");
    expect(UI_PROPOSER_PERMISSIONS).not.toContain("ui.data.read");
    expect(UI_OWNER_PERMISSIONS).toContain("ui.data.read");
    for (const [grant, granted] of Object.entries(UI_METHOD_GRANTS))
      for (const method of granted) expect(OPERATIONS[method]!.permission, method).toBe(grant);
    expect(DISCOVERY_ADDED_AFTER_2_36).toContain(UI_DATA_QUERY_METHOD);
    // Arrived in 2.142; the spine PRs after it move the minor on.
    expect(PROTOCOL_VERSION.major).toBe(2);
    expect(PROTOCOL_VERSION.minor).toBeGreaterThanOrEqual(142);
    // Every reason a whole call is refused for is one a client can branch on.
    expect(UI_DATA_QUERY_REFUSALS).toEqual(["missing", "revision-missing", "spec", "binding-missing"]);
    for (const reason of UI_DATA_QUERY_REFUSALS.slice(0, 3)) expect(UI_VIEW_REFUSALS).toContain(reason);
  });

  it("is answered only with the flag on, by a daemon that stores views", async () => {
    const on = await setup();
    const hello = async (s: Awaited<ReturnType<typeof setup>>) =>
      (await s.call(s.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION })).result!
        .methods as string[];
    expect(await hello(on)).toContain(UI_DATA_QUERY_METHOD);
    for (const close of closers.splice(0).reverse()) await close();

    const noViews = await setup({ views: false });
    expect(await hello(noViews)).not.toContain(UI_DATA_QUERY_METHOD);
    for (const close of closers.splice(0).reverse()) await close();

    const off = await setup({ flag: false });
    expect(await hello(off)).not.toContain(UI_DATA_QUERY_METHOD);
    const viewId = newId("view");
    // The owner credential was issued without the grant, so the guard refuses before dispatch.
    expect((await off.call(off.tokens.owner, UI_DATA_QUERY_METHOD, { viewId, revision: 1 })).error!.code).toBe(
      "AUTH_FORBIDDEN",
    );
    // A credential that holds the grant by name reaches a method this daemon does not answer.
    expect((await off.call(off.tokens.other, UI_DATA_QUERY_METHOD, { viewId, revision: 1 })).ok).toBe(false);
    // A table built with the flag off has no such method, whatever the context holds.
    const table = methodsFor({ ...off.f.ctx, uiData: {} as never });
    expect(Object.keys(table)).not.toContain(UI_DATA_QUERY_METHOD);
  });

  it("takes a view, a revision and binding ids, and nothing a caller could read with", async () => {
    const { call, tokens, save } = await setup();
    const viewId = await save(tokens.owner, UI_EXAMPLE_SPEC);
    for (const params of [
      { viewId, revision: 1, source: "runs.list" },
      { viewId, revision: 1, params: { status: ["failed"] } },
      { viewId, revision: 1, bindings: [{ source: "runs.list" }] },
      { viewId, revision: 1, data: { all: { source: "runs.list" } } },
      { viewId, revision: 0 },
      { viewId },
      { revision: 1 },
    ]) {
      const answer = await call(tokens.owner, UI_DATA_QUERY_METHOD, params);
      expect(answer.ok, JSON.stringify(params)).toBe(false);
      expect(answer.error!.code).toBe("PROTOCOL_MESSAGE");
    }
  });
});

describe("a view's data, for its owner", () => {
  it("answers every binding of the stored revision as the caller's own calls would", async () => {
    const { f, call, query, tokens, save } = await setup();
    const viewId = await save(tokens.owner, UI_EXAMPLE_SPEC);
    const result = await query(tokens.owner, viewId);
    expect(result).toMatchObject({ viewId, revision: 1 });
    expect(Object.keys(result.bindings).sort()).toEqual(Object.keys(UI_EXAMPLE_SPEC.data).sort());
    for (const answer of Object.values(result.bindings)) expect(answer.state).toBe("ok");

    const direct = (
      await call(tokens.owner, "runs.list", { status: ["running", "waiting", "blocked", "held"], roots: true })
    ).result as { runs: { id: string }[]; total: number };
    expect(runIds(result.bindings["active"])).toEqual(direct.runs.map((run) => run.id).sort());
    expect(ok(result.bindings["active"]).rows!.total).toBe(direct.total);
    expect(runIds(result.bindings["active"])).toEqual(
      [f.runs.alice, f.runs.aliceOther, f.runs.bob, f.runs.legacy].sort(),
    );
    expect(ok(result.bindings["active"]).refreshOn.length).toBeGreaterThan(0);
  });

  it("answers the same over the socket", async () => {
    const { daemon, tokens, save } = await setup();
    const viewId = await save(tokens.owner, UI_EXAMPLE_SPEC);
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], {
      headers: { authorization: `Bearer ${tokens.owner}` },
    });
    closers.push(() => socket.close());
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    const answer = await new Promise<Answer>((resolve) => {
      socket.on("message", (bytes: Buffer) => {
        const frame = JSON.parse(bytes.toString("utf8")) as Answer & { kind: string; id?: number };
        if (frame.kind === "response" && frame.id === 7) resolve(frame);
      });
      socket.send(
        JSON.stringify({ kind: "request", id: 7, method: UI_DATA_QUERY_METHOD, params: { viewId, revision: 1 } }),
      );
    });
    const result = UiDataQueryResultSchema.parse(answer.result);
    expect(Object.values(result.bindings).map((binding) => binding.state)).toEqual(Array(7).fill("ok"));
  });

  it("answers only the bindings asked for, and refuses one the revision does not declare", async () => {
    const { call, query, tokens, save } = await setup();
    const viewId = await save(tokens.owner, UI_EXAMPLE_SPEC);
    const some = await query(tokens.owner, viewId, 1, ["slots", "failed"]);
    expect(Object.keys(some.bindings).sort()).toEqual(["failed", "slots"]);
    const undeclared = await call(tokens.owner, UI_DATA_QUERY_METHOD, {
      viewId,
      revision: 1,
      bindings: ["slots", "secrets"],
    });
    expect(undeclared.ok).toBe(false);
    expect(undeclared.error).toMatchObject({ code: "UI_VIEW_INVALID", details: { reason: "binding-missing" } });
  });

  it("reads the revision named, not the newest", async () => {
    const { call, query, tokens, save } = await setup();
    const viewId = await save(tokens.owner, UI_EXAMPLE_SPEC);
    const revised = await call(tokens.owner, UI_VIEWS_SAVE_METHOD, {
      viewId,
      expectedRevision: 1,
      spec: JSON.parse(fixtureSpec("minimal.json")),
    });
    expect(revised.result).toMatchObject({ revision: 2 });
    expect(Object.keys((await query(tokens.owner, viewId, 1)).bindings)).toHaveLength(7);
    expect((await query(tokens.owner, viewId, 2)).bindings).toEqual({});
  });
});

describe("a view that is not the caller's to read", () => {
  it("answers one not-found for another person's view, an unknown id and a deleted view", async () => {
    const { call, tokens, save } = await setup();
    const theirs = await save(tokens.other, UI_EXAMPLE_SPEC);
    const mine = await save(tokens.owner, UI_EXAMPLE_SPEC);
    const gone = await save(tokens.owner, UI_EXAMPLE_SPEC);
    expect((await call(tokens.owner, UI_VIEWS_DELETE_METHOD, { viewId: gone })).ok).toBe(true);
    const never = newId("view");
    // The answer is built from the id the caller sent and nothing else: with the id taken out,
    // nothing tells one case from another.
    const refusal = async (token: string, viewId: string): Promise<string> => {
      const answer = await call(token, UI_DATA_QUERY_METHOD, { viewId, revision: 1 });
      expect(answer.ok).toBe(false);
      expect(answer.error).toMatchObject({ code: "UI_VIEW_INVALID", details: { reason: "missing" } });
      return JSON.stringify(answer.error).replaceAll(viewId, "<id>");
    };
    const unknown = await refusal(tokens.owner, never);
    expect(await refusal(tokens.owner, theirs)).toBe(unknown);
    expect(await refusal(tokens.owner, gone)).toBe(unknown);
    expect(await refusal(tokens.other, mine)).toBe(unknown);
    // An id is also a file name: anything but its one spelling is not a view id at all.
    for (const viewId of ["../../credentials", mine.toLowerCase(), `${mine}/../${theirs}`]) {
      const answer = await call(tokens.owner, UI_DATA_QUERY_METHOD, { viewId, revision: 1 });
      expect(answer.ok, viewId).toBe(false);
      expect(JSON.stringify(answer)).not.toContain("Active work");
    }
    // The owner of the daemon is no exception: a view belongs to the person it was saved for.
    expect((await call(tokens.other, UI_DATA_QUERY_METHOD, { viewId: theirs, revision: 1 })).ok).toBe(true);
    // A revision the caller's own view does not hold is said plainly, to its owner only.
    const missing = await call(tokens.owner, UI_DATA_QUERY_METHOD, { viewId: mine, revision: 2 });
    expect(missing.error).toMatchObject({ code: "UI_VIEW_INVALID", details: { reason: "revision-missing" } });
    expect(
      (await call(tokens.other, UI_DATA_QUERY_METHOD, { viewId: mine, revision: 2 })).error!.details!["reason"],
    ).toBe("missing");
  });

  it("is refused to a credential without ui.data.read, whatever else it may read", async () => {
    const { call, tokens, stored } = await setup({ stored: [{ owner: "viewer", spec: UI_EXAMPLE_SPEC }] });
    const answer = await call(tokens.viewer, UI_DATA_QUERY_METHOD, { viewId: stored[0], revision: 1 });
    expect(answer.error!.code).toBe("AUTH_FORBIDDEN");
  });

  it("is refused to a proposer at the outer method: it reads the spec and never what the view shows", async () => {
    const { f, call, query, save, tokens, issued } = await setup();
    // The person's view, and a draft the proposer saved itself: both are the same principal's.
    const mine = await save(tokens.owner, UI_EXAMPLE_SPEC);
    const proposed = await save(tokens.proposer, { ...UI_EXAMPLE_SPEC, title: "Proposed" });
    // It holds `ui.read`: the spec, with the queries it names, is its to read.
    for (const viewId of [mine, proposed])
      expect((await call(tokens.proposer, "ui.views.get", { viewId })).result!["revision"]).toMatchObject({
        spec: { data: UI_EXAMPLE_SPEC.data },
      });
    // It holds every grant the bindings need, so a direct read of the same rows is its own to make.
    expect((await call(tokens.proposer, "runs.list", {})).ok).toBe(true);
    const hello = await call(tokens.proposer, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!["methods"]).not.toContain(UI_DATA_QUERY_METHOD);
    expect(hello.result!["methods"]).toEqual(expect.arrayContaining(["ui.views.get", "ui.views.save", "runs.list"]));
    // The view's data is not: refused before the view is looked for, for any id, and audited.
    for (const viewId of [mine, proposed, newId("view", f.clock.now())]) {
      const from = f.audit.records.length;
      const answer = await call(tokens.proposer, UI_DATA_QUERY_METHOD, { viewId, revision: 1 });
      expect(answer.error, viewId).toMatchObject({ code: "AUTH_FORBIDDEN" });
      expect(JSON.stringify(answer.error)).not.toContain(viewId);
      const written = f.audit.records.slice(from);
      expect(written).toHaveLength(1);
      expect(written[0]).toMatchObject({
        event: "authz.denied",
        operation: UI_DATA_QUERY_METHOD,
        reason: "missing-permission:ui.data.read",
        actor: { principal: "owner", credential: issued.proposer.credential.id },
      });
    }
    // The person looking at the agent's draft gets its data: the grant is the viewer's.
    expect(ok((await query(tokens.owner, proposed)).bindings["active"]).rows!.items.length).toBeGreaterThan(0);
  });

  it("does not trust what was stored: a revision that is not a valid spec reads nothing", async () => {
    const { f, call, tokens, stored } = await setup({
      stored: [
        { ...UI_EXAMPLE_SPEC, data: { all: { source: "events.list" } } },
        {
          ...UI_EXAMPLE_SPEC,
          data: { ...UI_EXAMPLE_SPEC.data, active: { source: "runs.list", params: { vars: true } } },
        },
        { title: "Not a spec" },
        { spec: { major: 9, minor: 0 }, title: "From another major", data: {}, root: { id: "root", kind: "stack" } },
      ].map((spec) => ({ owner: "owner", spec })),
    });
    expect(stored).toHaveLength(4);
    for (const viewId of stored) {
      const before = f.audit.records.length;
      const answer = await call(tokens.owner, UI_DATA_QUERY_METHOD, { viewId, revision: 1 });
      expect(answer.error).toMatchObject({ code: "UI_VIEW_INVALID", details: { reason: "spec" } });
      expect(f.audit.records.length).toBe(before);
    }
  });
});

describe("a spec can never widen access", () => {
  it("shows a scoped caller's view only that caller's rows, whoever designed it", async () => {
    const { f, call, query, tokens, save } = await setup();
    const viewId = await save(tokens.alice, UI_EXAMPLE_SPEC);
    const result = await query(tokens.alice, viewId);
    expect(runIds(result.bindings["active"])).toEqual([f.runs.alice, f.runs.aliceOther].sort());
    const direct = (
      await call(tokens.alice, "runs.list", { status: ["running", "waiting", "blocked", "held"], roots: true })
    ).result as { total: number };
    expect(ok(result.bindings["active"]).rows!.total).toBe(direct.total);
    const counted = ok(result.bindings["byWorkflow"]).groups!.items.reduce(
      (sum, group) => sum + (group["count"] as number),
      0,
    );
    expect(counted).toBe(2);
    expect(JSON.stringify(result)).not.toContain(f.runs.bob);
    // What the client preset may not read is that binding's answer, and the others still answer.
    expect(result.bindings["agents"]).toEqual({ state: "forbidden", permission: "agents.read" });
    expect(result.bindings["slots"]).toEqual({ state: "forbidden", permission: "agents.read" });
  });

  it("answers a run outside the caller's scope exactly as a run that does not exist", async () => {
    const { f, query, tokens, save } = await setup();
    const bobs = await query(tokens.alice, await save(tokens.alice, runDetail(f.runs.bob)));
    const nobodys = await query(tokens.alice, await save(tokens.alice, runDetail("run_01JZZZZZZZZZZZZZZZZZZZZZZZ")));
    expect(bobs.bindings["steps"]).toEqual({ state: "not-found" });
    expect(bobs.bindings["steps"]).toEqual(nobodys.bindings["steps"]);
    expect(bobs.bindings["inputs"]).toEqual(nobodys.bindings["inputs"]);
    expect(bobs.bindings["children"]).toEqual(nobodys.bindings["children"]);
    // Her own run answers.
    const hers = await query(tokens.alice, await save(tokens.alice, runDetail(f.runs.alice)));
    expect(ok(hers.bindings["steps"]).rows!.items.length).toBeGreaterThan(0);
  });

  it("gives a credential that holds only the view grants a view with nothing in it", async () => {
    const { f, query, tokens, save } = await setup();
    const viewId = await save(tokens.designer, UI_EXAMPLE_SPEC);
    const before = f.audit.records.length;
    const result = await query(tokens.designer, viewId);
    for (const [id, answer] of Object.entries(result.bindings)) {
      expect(answer.state, id).toBe("forbidden");
      expect((answer as { permission?: string }).permission).toMatch(/^(runs|agents)\.read$/);
    }
    // Nothing was called, so nothing was denied: a view a person may not fill is not an attack.
    expect(f.audit.records.length).toBe(before);
  });
});

describe("the rate limit", () => {
  it("answers a typed, retryable refusal past 60 calls a minute, to that principal only", async () => {
    const { call, tokens, save } = await setup();
    const mine = await save(tokens.owner, JSON.parse(fixtureSpec("minimal.json")));
    const theirs = await save(tokens.other, JSON.parse(fixtureSpec("minimal.json")));
    const answers: Answer[] = [];
    for (let i = 0; i < UI_DATA_LIMITS.callsPerMinute + 10; i += 1)
      answers.push(await call(tokens.owner, UI_DATA_QUERY_METHOD, { viewId: mine, revision: 1 }));
    expect(answers.slice(0, UI_DATA_LIMITS.callsPerMinute).every((answer) => answer.ok)).toBe(true);
    const refused = answers.filter((answer) => !answer.ok);
    expect(refused.length).toBeGreaterThan(0);
    for (const answer of refused) {
      expect(answer.error).toMatchObject({
        code: "UI_RATE_LIMITED",
        details: { retryable: true, limit: UI_DATA_LIMITS.callsPerMinute },
      });
      const wait = answer.error!.details!["retryAfterMs"] as number;
      expect(wait).toBeGreaterThan(0);
      expect(wait).toBeLessThanOrEqual(60_000 / UI_DATA_LIMITS.callsPerMinute);
    }
    // A refusal says nothing about the view, and is the same for one that does not exist.
    const probe = await call(tokens.owner, UI_DATA_QUERY_METHOD, { viewId: theirs, revision: 1 });
    if (!probe.ok && probe.error!.code === "UI_RATE_LIMITED")
      expect(Object.keys(probe.error!.details!).sort()).toEqual(["limit", "retryAfterMs", "retryable"]);
    expect((await call(tokens.other, UI_DATA_QUERY_METHOD, { viewId: theirs, revision: 1 })).ok).toBe(true);
  });
});

describe("authority that changes while a view is being answered", () => {
  /** The method over the fixture's guarded table, with a credential the test can change under it. */
  async function live(start: Principal) {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
    const f = await uiDataFixture();
    const journal = new InMemoryUiViewJournal({ clock: f.clock });
    const viewId = newId("view", f.clock.now());
    await journal.append(viewId, {
      type: "view.created",
      author: person(start.id),
      payload: { viewId, owner: start.id, title: "A view", ...sealUiSpec(UI_EXAMPLE_SPEC) },
    });
    const state: { current: () => Principal; reads: string[] } = { current: () => start, reads: [] };
    const table = f.authorizer.guard(
      methodsFor({
        ...f.ctx,
        uiData: {
          views: new UiViewService({ journal, readOnly: true, now: () => new Date(f.clock.now()) }),
          limiter: new UiDataRateLimiter(),
          now: () => new Date(f.clock.now()),
          access: uiDataAccess({
            base: f.ctx,
            methods: () =>
              Object.fromEntries(
                Object.entries(table).map(([name, method]) => [
                  name,
                  {
                    params: method.params,
                    handle: (params: unknown, ctx: MethodContext) => {
                      state.reads.push(name);
                      return method.handle(params, ctx);
                    },
                  },
                ]),
              ),
            authorizer: f.authorizer,
            current: () => state.current(),
          }),
        },
      }),
    );
    const run = (transport: "socket" | "coordinator" = "socket") =>
      table[UI_DATA_QUERY_METHOD]!.handle(
        { viewId, revision: 1 },
        bindPrincipal(f.ctx, start, { transport }),
      ) as Promise<UiDataQueryResult>;
    return { f, state, run };
  }
  const withUi = (principal: Principal, permissions: readonly string[] = [...principal.permissions]): Principal => ({
    ...principal,
    permissions: new Set([...permissions, "ui.read", "ui.data.read"]) as never,
  });

  it("never answers the coordinator's gateway, even for a principal that holds the viewer's grant", async () => {
    const base = (await uiDataFixture()).principals.owner;
    const { state, run } = await live(withUi(base));
    await expect(run("coordinator")).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    // Nothing was read for it, and the same principal's own client is answered.
    expect(state.reads).toEqual([]);
    expect(Object.keys((await run()).bindings).length).toBeGreaterThan(0);
  });

  it("stops reading when the credential is revoked, and answers nothing read so far", async () => {
    const base = (await uiDataFixture()).principals.owner;
    const { state, run } = await live(withUi(base));
    state.current = () => {
      if (state.reads.length >= 2) throw authInvalid();
      return withUi(base);
    };
    await expect(run()).rejects.toMatchObject({ code: "AUTH_INVALID" });
    expect(state.reads.length).toBe(2);
  });

  it("reads each binding with the grants the credential holds at that moment", async () => {
    const base = (await uiDataFixture()).principals.owner;
    const { state, run } = await live(withUi(base));
    // After the first read the credential keeps its views and loses everything they show.
    state.current = () => (state.reads.length >= 1 ? withUi(base, []) : withUi(base));
    const result = await run();
    const states = Object.values(result.bindings).map((binding) => binding.state);
    expect(states.filter((s) => s === "ok")).toHaveLength(1);
    expect(states.filter((s) => s === "forbidden")).toHaveLength(states.length - 1);
    expect(state.reads).toHaveLength(1);
  });

  it("ends the call when the credential loses ui.data.read or comes to name someone else", async () => {
    const base = (await uiDataFixture()).principals.owner;
    const lost = await live(withUi(base));
    lost.state.current = () => (lost.state.reads.length >= 1 ? base : withUi(base));
    await expect(lost.run()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    // Narrowed to a proposer's grants under the call: `ui.read` alone does not keep it going.
    const narrowed = await live(withUi(base));
    const proposer = { ...base, permissions: new Set([...base.permissions, "ui.read", "ui.propose"]) as never };
    narrowed.state.current = () => (narrowed.state.reads.length >= 1 ? proposer : withUi(base));
    await expect(narrowed.run()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    const renamed = await live(withUi(base));
    renamed.state.current = () =>
      renamed.state.reads.length >= 1 ? { ...withUi(base), id: "somebody-else" } : withUi(base);
    await expect(renamed.run()).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
  });

  it("never carries the outer call's scope into a read: each read is bound from the daemon's own context", async () => {
    const f0 = await uiDataFixture();
    const alice = withUi(f0.principals.client);
    const { f, state, run } = await live(alice);
    const result = await run();
    expect(runIds(result.bindings["active"])).toEqual([f.runs.alice, f.runs.aliceOther].sort());
    // The same principal, widened between two calls, sees more: nothing was remembered.
    state.current = () => withUi({ ...alice, scope: PRESETS.viewer.scope }, PRESETS.viewer.permissions);
    const wider = await run();
    expect(runIds(wider.bindings["active"])).toContain(f.runs.bob);
  });
});
