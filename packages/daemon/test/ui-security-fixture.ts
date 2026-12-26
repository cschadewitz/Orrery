/**
 * The agent-ui security suite's daemon (#1975): the read side of `ui-data-fixture.ts` with
 * hostile text planted wherever a person, an agent or a repository names something a view can
 * show, optionally a store large enough to meet every bound, and one credential for each
 * preset and each kind of restricted scope, all of which may hold views.
 *
 * Every viewer is a person: their credential holds all four view grants. Each also has an
 * agent: a second credential for the same principal with the same reads and scope and, of the
 * view grants, only a proposer's (`ui.read`, `ui.propose`).
 */
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, vi } from "vitest";
import { newId, parseWorkflow, sealUiSpec, type PlanOrigin } from "@orrery/core";
import {
  UI_DATA_QUERY_METHOD,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_SAVE_METHOD,
  UiDataQueryResultSchema,
  type UiDataQueryResult,
} from "@orrery/protocol";
import { InMemoryUiViewJournal } from "@orrery/store";
import { startDaemon } from "@orrery/daemon";
import {
  CredentialStore,
  PRESETS,
  UI_PERMISSIONS,
  UI_PROPOSER_PERMISSIONS,
  type Permission,
  type ResourceScope,
} from "../src/auth/index.js";
import { HOSTILE_TEXTS } from "../../testing/src/agent-ui/index.js";
import { uiDataFixture, type UiDataFixture } from "./ui-data-fixture.js";

export const FIXTURES = fileURLToPath(new URL("../../protocol/fixtures/agent-ui-v1/", import.meta.url));
export const readFixture = (file: string): unknown => JSON.parse(readFileSync(join(FIXTURES, file), "utf8"));
export const fixtureFiles = (dir: string): string[] =>
  readdirSync(join(FIXTURES, dir))
    .filter((name) => name.endsWith(".json"))
    .map((name) => `${dir}/${name}`)
    .sort();

export type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message?: string; details?: Record<string, unknown> };
};

const PLANNER: PlanOrigin = { kind: "decomposition", actor: "planner" };
/** A person's own view grants: read, propose, manage, and have a view's data resolved. */
const VIEWS = UI_PERMISSIONS;
/** What a credential with a restricted scope may be issued of the viewer preset: no workspace-wide grant. */
const SCOPED_READS = ["runs.read", "artifacts.read", "workflows.read"] as const;

/**
 * Who looks at the fixture views: each preset as it is issued, and each kind of restricted
 * scope the scope matrix of #1968 names. Every one may read and write views; what a view shows
 * each of them is the rest of its grants.
 */
export const VIEWERS: Readonly<
  Record<string, { principal: string; permissions: readonly string[]; scope: ResourceScope }>
> = {
  owner: { principal: "owner", permissions: [...PRESETS.owner.permissions], scope: PRESETS.owner.scope },
  operator: { principal: "operator", permissions: [...PRESETS.operator.permissions], scope: PRESETS.operator.scope },
  viewer: { principal: "viewer", permissions: [...PRESETS.viewer.permissions], scope: PRESETS.viewer.scope },
  client: { principal: "alice", permissions: [...PRESETS.client.permissions], scope: PRESETS.client.scope },
  workflowScoped: {
    principal: "auditor",
    permissions: [...SCOPED_READS],
    scope: { workflows: ["gated"], runs: "all" },
  },
  ownedRuns: { principal: "bob", permissions: [...SCOPED_READS], scope: { workflows: "*", runs: "owned" } },
  planScoped: {
    principal: "carol",
    permissions: [...PRESETS.client.permissions, "plan.read"],
    scope: { workflows: "*", runs: "owned", plans: ["sso"] },
  },
  runsOnly: { principal: "reader", permissions: ["runs.read"], scope: { workflows: "*", runs: "all" } },
  nothing: { principal: "nobody", permissions: [], scope: { workflows: "*", runs: "all" } },
};
export type ViewerName = keyof typeof VIEWERS;

const slug = (name: string): string => name.toLowerCase();

/**
 * Plant every hostile text where the engine records a name: a workflow's name and its gate's
 * question (one open gate each), a plan's title, a work item's title, and so a run's name.
 */
export async function plantHostile(f: UiDataFixture): Promise<{ runs: string[]; planId: string }> {
  const runs: string[] = [];
  const owners = ["alice", "bob", undefined];
  for (const [index, [name, text]] of Object.entries(HOSTILE_TEXTS).entries()) {
    f.workflows.register(
      parseWorkflow(`
id: hostile-${slug(name)}
name: ${JSON.stringify(text)}
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: ${JSON.stringify(text)}, options: [ship, hold] }
  shipped: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped }
`),
    );
    f.clock.advance(1000);
    const { run } = await f.orchestrator.startAndRun({ workflowId: `hostile-${slug(name)}`, vars: {} });
    const owner = owners[index % owners.length];
    if (owner) f.ownership.record(run.id, owner);
    runs.push(run.id);
  }
  const plan = await f.plan.ensurePlan({ key: "hostile", name: HOSTILE_TEXTS.fakeGate, requestId: "req-h" }, PLANNER);
  const registered = await f.plan.registerWorkItems(
    plan.id,
    {
      requestId: "req-h",
      items: Object.entries(HOSTILE_TEXTS).map(([name, text]) => ({ slug: `h-${slug(name)}`, title: text })),
    },
    PLANNER,
  );
  // A run about each item: its name in every list is the item's title.
  for (const [index, item] of registered.items.entries()) {
    const runId = `run-hostile-${index}`;
    f.clock.advance(1000);
    await f.append({
      type: "run.created",
      runId,
      payload: {
        workflowId: "gated",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: "/tmp" },
        vars: {},
        workItemId: item.id,
        requestId: "req-h",
      },
    } as never);
    await f.append({ type: "run.started", runId, payload: {} });
    const owner = owners[index % owners.length];
    if (owner) f.ownership.record(runId, owner);
    runs.push(runId);
  }
  return { runs, planId: plan.id };
}

/** `count` finished runs over the two workflows, owned in turn by alice, bob and nobody. */
export async function plantMany(f: UiDataFixture, count: number): Promise<void> {
  const owners = ["alice", "bob", undefined];
  for (let index = 0; index < count; index++) {
    const runId = `run-bulk-${String(index).padStart(5, "0")}`;
    f.clock.advance(1000);
    await f.append({
      type: "run.created",
      runId,
      payload: {
        workflowId: index % 2 ? "gated" : "other",
        workflowVersion: "1",
        workspace: { hostId: "local", cwd: "/tmp" },
        vars: {},
      },
    });
    await f.append({ type: "run.started", runId, payload: {} });
    await f.append(
      index % 5 === 0
        ? { type: "run.failed", runId, payload: { error: { code: "AGENT_TRANSPORT", message: "x" } } }
        : { type: "run.completed", runId, payload: { outcome: "success" } },
    );
    const owner = owners[index % owners.length];
    if (owner) f.ownership.record(runId, owner);
  }
}

export interface SecurityDaemonOptions {
  /** Plant the hostile names. On unless `false`. */
  hostile?: boolean;
  /** Finished runs to add, for the load cases. */
  runs?: number;
  /** What a journal may hold that no save would write: put there before the daemon reads it. */
  stored?: { owner: string; spec: unknown }[];
}

export type SecurityDaemon = Awaited<ReturnType<typeof securityDaemon>>;

export async function securityDaemon(closers: (() => Promise<void> | void)[], options: SecurityDaemonOptions = {}) {
  // The flag decides what an owner credential is issued with, so it is set before any is.
  vi.stubEnv("ORRERY_EXPERIMENTAL", "agent-ui");
  const f = await uiDataFixture();
  const planted = options.hostile === false ? undefined : await plantHostile(f);
  if (options.runs) await plantMany(f, options.runs);

  const journal = new InMemoryUiViewJournal({ clock: f.clock });
  const stored: string[] = [];
  for (const { owner, spec } of options.stored ?? []) {
    const viewId = newId("view", f.clock.now());
    await journal.append(viewId, {
      type: "view.created",
      author: { kind: "person", principal: owner },
      payload: { viewId, owner, title: "A view", ...sealUiSpec(spec) },
    });
    stored.push(viewId);
  }

  const credentials = new CredentialStore();
  const tokens = {} as Record<ViewerName, string>;
  /** Each viewer's agent: the same principal, reads and scope, and only a proposer's view grants. */
  const agents = {} as Record<ViewerName, string>;
  for (const [name, viewer] of Object.entries(VIEWERS)) {
    const reads = viewer.permissions.filter((permission) => !permission.startsWith("ui."));
    const permissions = [...new Set([...reads, ...VIEWS])] as Permission[];
    tokens[name] = (await credentials.issue({ principal: viewer.principal, permissions, scope: viewer.scope })).token;
    agents[name] = (
      await credentials.issue({
        principal: viewer.principal,
        permissions: [...new Set([...reads, ...UI_PROPOSER_PERMISSIONS])] as Permission[],
        scope: viewer.scope,
      })
    ).token;
  }
  const daemon = await startDaemon({
    capabilities: ["runs.read", "plan.read"],
    orreryVersion: "test",
    reads: f.ctx.reads,
    agents: f.ctx.agents,
    source: f.orchestrator,
    auth: { mode: "token", credentials, ownership: f.ownership, resolver: f.authorizer.resolver, audit: f.audit },
    // On the fixture's clock, as its journal is: by the real one, a draft stored here expires 14 days on.
    uiViewSource: { journal, readOnly: false, now: () => new Date(f.clock.now()) },
  });
  closers.push(() => daemon.close());

  const send = (token: string, body: string): Promise<Response> =>
    fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body,
    });
  /** A raw request body as `who`: what any client on the network can send. */
  const post = (who: ViewerName, body: string): Promise<Response> => send(tokens[who]!, body);
  const call = async (who: ViewerName, method: string, params: unknown = {}): Promise<Answer> =>
    (await (await post(who, JSON.stringify({ kind: "request", id: 1, method, params }))).json()) as Answer;
  /** The same call on `who`'s agent credential: a caller that may only propose. */
  const agent = async (who: ViewerName, method: string, params: unknown = {}): Promise<Answer> =>
    (await (await send(agents[who]!, JSON.stringify({ kind: "request", id: 1, method, params }))).json()) as Answer;
  /** A view `who`'s agent proposed, whose first revision is `spec`. */
  const propose = async (who: ViewerName, spec: unknown, extra: Record<string, unknown> = {}): Promise<string> => {
    const answer = await agent(who, UI_VIEWS_SAVE_METHOD, { spec, ...extra });
    expect(answer.error).toBeUndefined();
    return (answer.result!["view"] as { id: string }).id;
  };
  /** A view `who` saved themselves, whose first revision is `spec`. */
  const save = async (who: ViewerName, spec: unknown, extra: Record<string, unknown> = {}): Promise<string> => {
    const answer = await call(who, UI_VIEWS_SAVE_METHOD, { spec, ...extra });
    expect(answer.error).toBeUndefined();
    return (answer.result!["view"] as { id: string }).id;
  };
  const remove = async (who: ViewerName, viewId: string): Promise<void> => {
    expect((await call(who, UI_VIEWS_DELETE_METHOD, { viewId })).error).toBeUndefined();
  };
  const query = async (who: ViewerName, viewId: string, revision = 1): Promise<UiDataQueryResult> => {
    const answer = await call(who, UI_DATA_QUERY_METHOD, { viewId, revision });
    expect(answer.error).toBeUndefined();
    return UiDataQueryResultSchema.parse(answer.result);
  };
  /** Save `spec` as `who`, read its data, and remove it again (a person holds few drafts). */
  const shown = async (who: ViewerName, spec: unknown): Promise<UiDataQueryResult> => {
    const viewId = await save(who, spec);
    const result = await query(who, viewId);
    await remove(who, viewId);
    return result;
  };
  return {
    f,
    planted,
    journal,
    credentials,
    tokens,
    agents,
    daemon,
    stored,
    post,
    call,
    agent,
    propose,
    save,
    remove,
    query,
    shown,
  };
}
