/**
 * The wire shapes of a person's own views (#1967, protocol 2.141): the eight `ui.views.*`
 * methods and `ui.changed`. What the daemon does with them is tested where it lives
 * (packages/daemon/test/ui-views-1967.test.ts).
 */
import { describe, expect, it } from "vitest";
import {
  DISCOVERY_ADDED_AFTER_2_36,
  NOTIFICATION_METHODS,
  NOTIFICATION_PARAMS,
  PROTOCOL_VERSION,
  UI_CATALOG_METHODS,
  UI_DATA_METHODS,
  UI_CHANGED,
  UI_EXAMPLE_SPEC,
  UI_FEEDBACK_READ_METHODS,
  UI_FEEDBACK_WRITE_METHODS,
  UI_METHODS,
  UI_READ_METHODS,
  UI_VIEW_QUOTAS,
  UI_VIEW_READ_METHODS,
  UI_VIEW_REFUSALS,
  UI_WRITE_METHODS,
  UiViewNoteParamSchema,
  UiViewSummarySchema,
  UiViewTitleParamSchema,
  UiViewsActivateParamsSchema,
  UiViewsDeleteParamsSchema,
  UiViewsGetParamsSchema,
  UiViewsGetResultSchema,
  UiViewsListParamsSchema,
  UiViewsPinParamsSchema,
  UiViewsRenameParamsSchema,
  UiViewsSaveParamsSchema,
  UI_GRANTS,
  UI_MANAGE_METHODS,
  UI_METHOD_GRANTS,
  UI_PROPOSE_METHODS,
  UI_PROPOSER_GRANTS,
  legacyOperations,
  parseNotification,
} from "@orrery/protocol";

const VIEW = "view_01JZ0000000000000000000000";
const accepts = (schema: { safeParse(value: unknown): { success: boolean } }, value: unknown) =>
  schema.safeParse(value).success;

describe("the view methods", () => {
  it("are ten ui methods at 2.141, four reads, one proposal and five decisions, with the data query of 2.142 and the feedback methods of 2.143 beside them", () => {
    // Landed on main below 2.160 (the block keeps its numbers), so the version is main's.
    expect(PROTOCOL_VERSION).toEqual({ major: 2, minor: 176 });
    expect(UI_VIEW_READ_METHODS).toEqual(["ui.views.list", "ui.views.get"]);
    expect(UI_DATA_METHODS).toEqual(["ui.data.query"]);
    expect(UI_FEEDBACK_READ_METHODS).toEqual(["ui.feedback.list"]);
    expect(UI_FEEDBACK_WRITE_METHODS).toEqual(["ui.feedback.add", "ui.feedback.resolve"]);
    expect(UI_READ_METHODS).toEqual([
      ...UI_CATALOG_METHODS,
      ...UI_VIEW_READ_METHODS,
      ...UI_DATA_METHODS,
      ...UI_FEEDBACK_READ_METHODS,
    ]);
    expect(UI_WRITE_METHODS).toEqual([
      "ui.views.save",
      "ui.views.activate",
      "ui.views.pin",
      "ui.views.unpin",
      "ui.views.rename",
      "ui.views.delete",
      "ui.feedback.add",
      "ui.feedback.resolve",
    ]);
    expect(UI_METHODS).toEqual([...UI_READ_METHODS, ...UI_WRITE_METHODS]);
    expect(new Set(UI_METHODS).size).toBe(14);
    // Each method needs exactly one grant, and proposing is not keeping (ADR 0016, "Authority").
    expect(UI_PROPOSE_METHODS).toEqual(["ui.views.save"]);
    expect(UI_MANAGE_METHODS).toEqual(UI_WRITE_METHODS.filter((method) => method !== "ui.views.save"));
    // A person's own words are a decision too (2.143): a proposer reads comments and writes none.
    expect(UI_MANAGE_METHODS).toEqual(expect.arrayContaining(["ui.feedback.add", "ui.feedback.resolve"]));
    expect(UI_METHOD_GRANTS["ui.read"]).toContain("ui.feedback.list");
    expect(UI_GRANTS).toEqual(["ui.read", "ui.propose", "ui.manage", "ui.data.read"]);
    expect(Object.values(UI_METHOD_GRANTS).flat().sort()).toEqual([...UI_METHODS].sort());
    expect(UI_PROPOSER_GRANTS).toEqual(["ui.read", "ui.propose"]);
    const proposer = UI_PROPOSER_GRANTS.flatMap((grant) => [...UI_METHOD_GRANTS[grant]]);
    for (const method of UI_MANAGE_METHODS) expect(proposer).not.toContain(method);
    // None is in the list a client from before 2.37 is given.
    expect(legacyOperations([...UI_METHODS])).toEqual([]);
    for (const method of UI_METHODS) expect(DISCOVERY_ADDED_AFTER_2_36).toContain(method);
  });

  it("name a view by its id in one spelling, and never an owner", () => {
    for (const schema of [UiViewsGetParamsSchema, UiViewsPinParamsSchema, UiViewsDeleteParamsSchema]) {
      expect(accepts(schema, { viewId: VIEW })).toBe(true);
      for (const viewId of [VIEW.toLowerCase(), "view_1", "../x", "mem_01JZ0000000000000000000000", "", 7])
        expect(accepts(schema, { viewId })).toBe(false);
      for (const extra of [{ owner: "casey" }, { principal: "casey" }, { principalId: "casey" }])
        expect(accepts(schema, { viewId: VIEW, ...extra })).toBe(false);
      expect(accepts(schema, {})).toBe(false);
    }
    expect(accepts(UiViewsListParamsSchema, {})).toBe(true);
    expect(accepts(UiViewsListParamsSchema, { status: "draft", pinned: false })).toBe(true);
    expect(accepts(UiViewsListParamsSchema, { status: "deleted" })).toBe(false);
    expect(accepts(UiViewsListParamsSchema, { owner: "casey" })).toBe(false);
    expect(accepts(UiViewsGetParamsSchema, { viewId: VIEW, revision: 3 })).toBe(true);
    for (const revision of [0, -1, 1.5, "1"])
      expect(accepts(UiViewsActivateParamsSchema, { viewId: VIEW, revision })).toBe(false);
    expect(accepts(UiViewsActivateParamsSchema, { viewId: VIEW })).toBe(false);
  });

  it("take a save as a new view or as a revision over the one the writer read", () => {
    const spec = UI_EXAMPLE_SPEC;
    expect(accepts(UiViewsSaveParamsSchema, { spec })).toBe(true);
    expect(accepts(UiViewsSaveParamsSchema, { spec, note: "First cut." })).toBe(true);
    expect(accepts(UiViewsSaveParamsSchema, { viewId: VIEW, expectedRevision: 2, spec })).toBe(true);
    // One without the other is neither.
    expect(accepts(UiViewsSaveParamsSchema, { viewId: VIEW, spec })).toBe(false);
    expect(accepts(UiViewsSaveParamsSchema, { expectedRevision: 2, spec })).toBe(false);
    // The spec is whatever JSON arrives: the validator decides, not the params schema.
    expect(accepts(UiViewsSaveParamsSchema, { spec: { anything: true } })).toBe(true);
    // No author, owner, activation, surface, route or authority rides along: who saved it is the
    // daemon's to read from the call it verified.
    for (const extra of [
      { author: { kind: "person" } },
      { owner: "casey" },
      { activate: true },
      { title: "x" },
      { surface: "tool" },
      { surface: "person" },
      { authority: "owner" },
      { credentialId: "cred" },
      { via: { threadId: "t" } },
    ])
      expect(accepts(UiViewsSaveParamsSchema, { spec, ...extra })).toBe(false);
  });

  it("hold a title and a note to the spec's text rules", () => {
    expect(accepts(UiViewTitleParamSchema, "What is running")).toBe(true);
    expect(accepts(UiViewTitleParamSchema, "x".repeat(80))).toBe(true);
    for (const title of ["", "x".repeat(81), " padded", "two\nlines", "a​b", "‮gnp.exe", "é"])
      expect(accepts(UiViewTitleParamSchema, title)).toBe(false);
    expect(accepts(UiViewsRenameParamsSchema, { viewId: VIEW, title: "Notes" })).toBe(true);
    expect(accepts(UiViewsRenameParamsSchema, { viewId: VIEW })).toBe(false);
    expect(accepts(UiViewNoteParamSchema, "Adds a column.\nDrops the chart.")).toBe(true);
    expect(accepts(UiViewNoteParamSchema, "x".repeat(UI_VIEW_QUOTAS.noteChars))).toBe(true);
    for (const note of ["", "x".repeat(UI_VIEW_QUOTAS.noteChars + 1), "a⁦b", "tab\there"])
      expect(accepts(UiViewNoteParamSchema, note)).toBe(false);
  });

  it("answer a view without its spec in a list, and one revision's spec in a get", () => {
    const at = "2026-12-10T00:00:00.000Z";
    const author = { kind: "agent", principal: "casey" };
    const view = {
      id: VIEW,
      title: "Active work",
      status: "draft",
      pinned: false,
      currentRevision: 1,
      latestRevision: 2,
      latest: { author, at },
      seq: 1,
      createdAt: at,
      updatedAt: at,
      expiresAt: "2026-12-24T00:00:00.000Z",
    };
    expect(UiViewSummarySchema.parse(view)).toEqual(view);
    expect(Object.keys(UiViewSummarySchema.shape)).not.toContain("spec");
    expect(Object.keys(UiViewSummarySchema.shape)).not.toContain("owner");
    const digest = `sha256:${"0".repeat(64)}`;
    const revision = { number: 1, digest, author: { kind: "person", principal: "casey" }, at };
    const result = { view, revision: { ...revision, spec: UI_EXAMPLE_SPEC }, history: [revision], asOf: at };
    expect(accepts(UiViewsGetResultSchema, result)).toBe(true);
    expect(accepts(UiViewsGetResultSchema, { ...result, revision })).toBe(false);
    expect(accepts(UiViewsGetResultSchema, { ...result, revision: { ...result.revision, digest: "md5:0" } })).toBe(
      false,
    );
  });

  it("bound what a person keeps, and name every refusal", () => {
    expect(UI_VIEW_QUOTAS).toEqual({
      views: 100,
      drafts: 20,
      revisions: 50,
      draftDays: 14,
      noteChars: 500,
      feedbackChars: 1000,
      feedback: 200,
      addresses: 50,
    });
    expect(UI_VIEW_REFUSALS).toEqual([
      "missing",
      "spec",
      "revision-stale",
      "revision-missing",
      "quota",
      "unchanged",
      "feedback-missing",
    ]);
  });
});

describe("ui.changed", () => {
  it("is a notification that names a view and its journal's sequence, and nothing of its content", () => {
    expect(UI_CHANGED).toBe("ui.changed");
    expect(NOTIFICATION_METHODS).toContain(UI_CHANGED);
    expect(Object.keys(NOTIFICATION_PARAMS[UI_CHANGED].shape).sort()).toEqual([
      "at",
      "seq",
      "subscriptionId",
      "viewId",
    ]);
    const params = { subscriptionId: "sub-1", viewId: VIEW, seq: 4, at: "2026-12-10T00:00:00.000Z" };
    expect(parseNotification({ method: UI_CHANGED, params })).toEqual({ method: UI_CHANGED, params });
    // Anything more a daemon sent is dropped by the parse, never passed on.
    expect(parseNotification({ method: UI_CHANGED, params: { ...params, title: "Secret plan" } })).toEqual({
      method: UI_CHANGED,
      params,
    });
    expect(parseNotification({ method: UI_CHANGED, params: { ...params, seq: -1 } })).toBeUndefined();
    expect(parseNotification({ method: UI_CHANGED, params: { subscriptionId: "sub-1" } })).toBeUndefined();
  });
});
