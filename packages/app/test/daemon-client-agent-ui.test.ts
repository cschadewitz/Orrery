/**
 * Agent-designed views on `DaemonClient` (#1970, #1971): `ui.data.query` sends a stored
 * revision's id as given and parses the answer against the protocol's schema, and each
 * `ui.views.*` call the app makes goes out under its own method name with the params it was
 * given. Tested at the client's `call` seam: the daemon's own methods are tested in
 * `@orrery/daemon`.
 */
import { describe, expect, it, vi } from "vitest";
import {
  UI_DATA_QUERY_METHOD,
  UI_VIEWS_ACTIVATE_METHOD,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_GET_METHOD,
  UI_VIEWS_LIST_METHOD,
  UI_VIEWS_PIN_METHOD,
  UI_VIEWS_RENAME_METHOD,
  UI_VIEWS_UNPIN_METHOD,
} from "@orrery/protocol";
import { DaemonClient } from "../src/client/daemon-client.js";

const asOf = "2026-12-10T14:02:00.000Z";

describe("ui.data.query", () => {
  it("sends the revision and the bindings asked for, parsed against the protocol's schema", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    let answer: unknown = {
      viewId: "view_1",
      revision: 2,
      asOf,
      bindings: {
        slots: {
          state: "ok",
          record: { fields: { inUse: { type: "count" } }, values: { inUse: 3 } },
          asOf,
          refreshOn: ["agent.changed"],
        },
        week: { state: "forbidden", permission: "runs.read" },
      },
    };
    const seen: { method: string; params: unknown }[] = [];
    const call = vi
      .spyOn(client, "call")
      .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answer) : answer));
      });

    const result = await client.uiDataQuery({ viewId: "view_1", revision: 2, bindings: ["slots", "week"] });
    expect(result.bindings["slots"]).toMatchObject({ state: "ok", refreshOn: ["agent.changed"] });
    expect(result.bindings["week"]).toEqual({ state: "forbidden", permission: "runs.read" });
    expect(seen).toEqual([
      { method: UI_DATA_QUERY_METHOD, params: { viewId: "view_1", revision: 2, bindings: ["slots", "week"] } },
    ]);

    // A malformed answer is refused by the schema, not handed to the renderer.
    answer = { viewId: "view_1", revision: 2, asOf, bindings: { slots: { state: "ok", rows: "no" } } };
    await expect(client.uiDataQuery({ viewId: "view_1", revision: 2 })).rejects.toThrow();
    call.mockRestore();
  });
});

describe("ui.views.*", () => {
  const viewId = "view_01M4M899VKJZRZSBHNDY5M579G";
  const author = { kind: "agent", principal: "local-client" };
  const view = {
    id: viewId,
    title: "Active work",
    status: "draft",
    pinned: false,
    currentRevision: 1,
    latestRevision: 2,
    latest: { author, at: asOf },
    seq: 3,
    createdAt: asOf,
    updatedAt: asOf,
    expiresAt: "2026-12-24T14:02:00.000Z",
  };
  const revision = { number: 1, digest: `sha256:${"a".repeat(64)}`, author, at: asOf };

  it("sends each call under its own method and parses what comes back", async () => {
    const client = new DaemonClient("ws://127.0.0.1:1");
    const answers: Record<string, unknown> = {
      [UI_VIEWS_LIST_METHOD]: { views: [view], quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 }, asOf },
      [UI_VIEWS_GET_METHOD]: {
        view,
        revision: { ...revision, spec: { title: "Active work" } },
        history: [revision],
        asOf,
      },
      [UI_VIEWS_ACTIVATE_METHOD]: { view: { ...view, status: "kept", currentRevision: 2 }, asOf },
      [UI_VIEWS_PIN_METHOD]: { view: { ...view, status: "kept", pinned: true }, asOf },
      [UI_VIEWS_UNPIN_METHOD]: { view: { ...view, status: "kept" }, asOf },
      [UI_VIEWS_RENAME_METHOD]: { view: { ...view, title: "What is running" }, asOf },
      [UI_VIEWS_DELETE_METHOD]: { viewId, purged: 3, remains: ["backups"], asOf },
    };
    const seen: { method: string; params: unknown }[] = [];
    const call = vi
      .spyOn(client, "call")
      .mockImplementation((method: string, params: unknown, schema?: { parse: (v: unknown) => unknown }) => {
        seen.push({ method, params });
        return Promise.resolve().then(() => (schema ? schema.parse(answers[method]) : answers[method]));
      });

    expect((await client.uiViewsList()).views.map((listed) => listed.id)).toEqual([viewId]);
    expect((await client.uiViewsList({ pinned: true })).quotas.drafts).toBe(20);
    const got = await client.uiViewsGet({ viewId, revision: 1 });
    expect(got.revision.spec).toEqual({ title: "Active work" });
    expect(got.history.map((entry) => entry.number)).toEqual([1]);
    expect((await client.uiViewsActivate({ viewId, revision: 2 })).view.currentRevision).toBe(2);
    expect((await client.uiViewsPin({ viewId })).view.pinned).toBe(true);
    expect((await client.uiViewsUnpin({ viewId })).view.pinned).toBe(false);
    expect((await client.uiViewsRename({ viewId, title: "What is running" })).view.title).toBe("What is running");
    expect(await client.uiViewsDelete({ viewId })).toMatchObject({ viewId, purged: 3, remains: ["backups"] });

    expect(seen).toEqual([
      { method: UI_VIEWS_LIST_METHOD, params: {} },
      { method: UI_VIEWS_LIST_METHOD, params: { pinned: true } },
      { method: UI_VIEWS_GET_METHOD, params: { viewId, revision: 1 } },
      { method: UI_VIEWS_ACTIVATE_METHOD, params: { viewId, revision: 2 } },
      { method: UI_VIEWS_PIN_METHOD, params: { viewId } },
      { method: UI_VIEWS_UNPIN_METHOD, params: { viewId } },
      { method: UI_VIEWS_RENAME_METHOD, params: { viewId, title: "What is running" } },
      { method: UI_VIEWS_DELETE_METHOD, params: { viewId } },
    ]);

    // A view whose summary is not the protocol's is refused here, not handed to the renderer.
    answers[UI_VIEWS_LIST_METHOD] = { views: [{ ...view, currentRevision: 0 }], quotas: {}, asOf };
    await expect(client.uiViewsList()).rejects.toThrow();
    call.mockRestore();
  });
});
