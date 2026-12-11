/**
 * #1973, the wire half: a tool surface says the route a revision arrived by (`via`) and, for the
 * coordinator, the thread; the view then belongs to that thread, and `ui.views.list` filters by
 * it. None of it is authority: the view is its owner's either way, an agent's revision never
 * becomes current, and a person's own save says nothing about a route.
 */
import { describe, expect, it } from "vitest";
import {
  UI_EXAMPLE_SPEC,
  UI_VIEW_ROUTES,
  UiViewsGetResultSchema,
  UiViewsListParamsSchema,
  UiViewsListResultSchema,
  UiViewsSaveParamsSchema,
  UiViewSummarySchema,
  type UiViewsSaveParams,
} from "@orrery/protocol";
import { UiViewAuthorSchema } from "@orrery/core";
import { InMemoryUiViewJournal } from "@orrery/store";
import { UiViewService } from "../src/index.js";

const EXAMPLE = UI_EXAMPLE_SPEC as unknown as Record<string, unknown>;
const titled = (title: string) => ({ ...EXAMPLE, title });
const casey = { principalId: "casey" };
const robin = { principalId: "robin" };
const tool = (via?: UiViewsSaveParams["via"]) => ({ surface: "tool" as const, ...(via ? { via } : {}) });

describe("how a revision arrived (#1973)", () => {
  it("records the route and the thread a tool surface states, on the revision and its author", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const viaMcp = await views.save({ spec: EXAMPLE, ...tool({ route: "mcp" }) }, casey);
    expect(viaMcp.view.latest.author).toEqual({ kind: "agent", principal: "casey", via: { route: "mcp" } });
    expect(viaMcp.view.threadId).toBeUndefined();

    const via = { route: "coordinator", threadId: "thr_01JF2Q8ZK4M7N9P3R5T7V9X001", actionId: "act_7" } as const;
    const proposed = await views.save(
      { viewId: viaMcp.view.id, expectedRevision: 1, spec: titled("Second"), ...tool(via) },
      casey,
    );
    expect(proposed.view.latest.author).toEqual({ kind: "agent", principal: "casey", via });
    // It belongs to the thread now, and the proposal still did not become current.
    expect(proposed.view).toMatchObject({ threadId: via.threadId, currentRevision: 1, latestRevision: 2 });
    const got = UiViewsGetResultSchema.parse(await views.get({ viewId: viaMcp.view.id, revision: 2 }, casey));
    expect(got.revision.author).toEqual({ kind: "agent", principal: "casey", via });
    expect(got.history.map((revision) => revision.author)).toEqual([
      { kind: "agent", principal: "casey", via: { route: "mcp" } },
      { kind: "agent", principal: "casey", via },
    ]);
    expect(UiViewSummarySchema.safeParse(proposed.view).success).toBe(true);
  });

  it("says nothing about a route for a person's own save, and refuses a route without the surface", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const mine = await views.save({ spec: EXAMPLE }, casey);
    expect(mine.view.latest.author).toEqual({ kind: "person", principal: "casey" });
    expect(mine.view).not.toHaveProperty("threadId");
    // The wire refuses it before the service sees it.
    for (const params of [
      { spec: EXAMPLE, via: { route: "mcp" } },
      { spec: EXAMPLE, surface: "tool", via: { route: "cli" } },
      { spec: EXAMPLE, surface: "tool", via: { route: "MCP" } },
      { spec: EXAMPLE, surface: "tool", via: { threadId: "thr_1" } },
      { spec: EXAMPLE, surface: "tool", via: { route: "mcp", threadId: "a thread" } },
      { spec: EXAMPLE, surface: "tool", via: { route: "mcp", owner: "robin" } },
      { spec: EXAMPLE, surface: "tool", threadId: "thr_1" },
    ])
      expect(UiViewsSaveParamsSchema.safeParse(params).success, JSON.stringify(params)).toBe(false);
    for (const route of UI_VIEW_ROUTES)
      expect(UiViewsSaveParamsSchema.safeParse({ spec: EXAMPLE, surface: "tool", via: { route } }).success).toBe(true);
    expect(UI_VIEW_ROUTES).toEqual(["mcp", "coordinator"]);
    // A reader takes a route it does not know, so a later surface does not break an older client.
    expect(
      UiViewAuthorSchema.safeParse({ kind: "agent", principal: "casey", via: { route: "peer-agent" } }).success,
    ).toBe(true);
    expect(
      UiViewAuthorSchema.safeParse({ kind: "agent", principal: "casey", via: { route: "Not A Route" } }).success,
    ).toBe(false);
  });

  it("lists the views of one thread: the caller's own only, by the newest revision that names one", async () => {
    const views = new UiViewService({ journal: new InMemoryUiViewJournal() });
    const from = (threadId: string) => tool({ route: "coordinator", threadId });
    const a = await views.save({ spec: titled("A"), ...from("thr_a") }, casey);
    const b = await views.save({ spec: titled("B"), ...from("thr_b") }, casey);
    const plain = await views.save({ spec: titled("Plain") }, casey);
    const theirs = await views.save({ spec: titled("Theirs"), ...from("thr_a") }, robin);
    const ids = async (threadId: string | undefined, actor = casey) =>
      UiViewsListResultSchema.parse(await views.list(threadId === undefined ? {} : { threadId }, actor))
        .views.map((view) => view.id)
        .sort();
    expect(await ids("thr_a")).toEqual([a.view.id]);
    expect(await ids("thr_b")).toEqual([b.view.id]);
    expect(await ids("thr_none")).toEqual([]);
    expect(await ids(undefined)).toEqual([a.view.id, b.view.id, plain.view.id].sort());
    // Naming a thread shows nothing of another principal's, whoever's thread id it is.
    expect(await ids("thr_a", robin)).toEqual([theirs.view.id]);

    // Another thread revises A: the view follows the newest revision that names a thread.
    await views.save({ viewId: a.view.id, expectedRevision: 1, spec: titled("A2"), ...from("thr_b") }, casey);
    expect(await ids("thr_a")).toEqual([]);
    expect(await ids("thr_b")).toEqual([a.view.id, b.view.id].sort());
    // A person's own revision, and a tool's with no thread, leave it where it was.
    await views.save({ viewId: a.view.id, expectedRevision: 2, spec: titled("A3") }, casey);
    await views.save({ viewId: a.view.id, expectedRevision: 3, spec: titled("A4"), ...tool({ route: "mcp" }) }, casey);
    expect(await ids("thr_b")).toEqual([a.view.id, b.view.id].sort());
    expect(UiViewsListParamsSchema.safeParse({ threadId: "thr a" }).success).toBe(false);
    expect(UiViewsListParamsSchema.safeParse({ threadId: "thr_b", status: "draft" }).success).toBe(true);
  });
});
