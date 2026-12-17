/**
 * The wire shapes of a person's comments on a view (#1972, protocol 2.143): the three
 * `ui.feedback.*` methods, `addresses` on a save and on a revision, and the open count on a view
 * summary. What the daemon does with them is tested where it lives
 * (packages/daemon/test/ui-feedback-1972.test.ts).
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  DISCOVERY_ADDED_AFTER_2_36,
  UI_EXAMPLE_SPEC,
  UI_FEEDBACK_ADD_METHOD,
  UI_FEEDBACK_LIST_METHOD,
  UI_FEEDBACK_READ_METHODS,
  UI_FEEDBACK_REFUSALS,
  UI_FEEDBACK_RESOLVE_METHOD,
  UI_FEEDBACK_WRITE_METHODS,
  UI_LIMITS,
  UI_MANAGE_METHODS,
  UI_METHOD_GRANTS,
  UI_PROPOSER_GRANTS,
  UI_READ_METHODS,
  UI_VIEW_QUOTAS,
  UI_VIEW_REFUSALS,
  UI_WRITE_METHODS,
  UiFeedbackAddParamsSchema,
  UiFeedbackIdSchema,
  UiFeedbackListParamsSchema,
  UiFeedbackListResultSchema,
  UiFeedbackResolveParamsSchema,
  UiFeedbackResultSchema,
  UiFeedbackTextParamSchema,
  UiViewRevisionInfoSchema,
  UiViewSummarySchema,
  UiViewsSaveParamsSchema,
  legacyOperations,
  uiNodes,
  validateUiSpec,
} from "@orrery/protocol";

const VIEW = "view_01JZ0000000000000000000000";
const FEEDBACK = "vev_01JZ0000000000000000000001";
const OTHER = "vev_01JZ0000000000000000000002";
const accepts = (schema: { safeParse(value: unknown): { success: boolean } }, value: unknown) =>
  schema.safeParse(value).success;

describe("the feedback methods", () => {
  it("are one read under ui.read and two writes under ui.manage, all discovered by name", () => {
    expect([UI_FEEDBACK_LIST_METHOD, UI_FEEDBACK_ADD_METHOD, UI_FEEDBACK_RESOLVE_METHOD]).toEqual([
      "ui.feedback.list",
      "ui.feedback.add",
      "ui.feedback.resolve",
    ]);
    for (const method of UI_FEEDBACK_READ_METHODS) expect(UI_READ_METHODS).toContain(method);
    for (const method of UI_FEEDBACK_WRITE_METHODS) expect(UI_WRITE_METHODS).toContain(method);
    // The grants: a proposer (`ui.read`, `ui.propose`) reads the comments and writes none.
    expect(UI_METHOD_GRANTS["ui.read"]).toContain(UI_FEEDBACK_LIST_METHOD);
    for (const method of UI_FEEDBACK_WRITE_METHODS) {
      expect(UI_MANAGE_METHODS).toContain(method);
      expect(UI_METHOD_GRANTS["ui.manage"]).toContain(method);
      for (const grant of UI_PROPOSER_GRANTS) expect(UI_METHOD_GRANTS[grant]).not.toContain(method);
    }
    for (const method of [...UI_FEEDBACK_READ_METHODS, ...UI_FEEDBACK_WRITE_METHODS])
      expect(DISCOVERY_ADDED_AFTER_2_36).toContain(method);
    expect(legacyOperations([...UI_FEEDBACK_READ_METHODS, ...UI_FEEDBACK_WRITE_METHODS])).toEqual([]);
  });

  it("name every refusal, and only node-missing is not a view method's own", () => {
    expect(UI_FEEDBACK_REFUSALS).toEqual([
      "missing",
      "revision-missing",
      "node-missing",
      "feedback-missing",
      "quota",
      "unchanged",
    ]);
    const views: readonly string[] = UI_VIEW_REFUSALS;
    expect(UI_FEEDBACK_REFUSALS.filter((reason) => !views.includes(reason))).toEqual(["node-missing"]);
  });

  it("anchor a comment to a view, a revision it holds and optionally one node, and never an author", () => {
    const base = { viewId: VIEW, revision: 2, text: "The table hides the failed runs." };
    expect(accepts(UiFeedbackAddParamsSchema, base)).toBe(true);
    expect(accepts(UiFeedbackAddParamsSchema, { ...base, nodeId: "active-table" })).toBe(true);
    for (const nodeId of ["", "1table", "a b", "a.b", "x".repeat(65), 7, null])
      expect(accepts(UiFeedbackAddParamsSchema, { ...base, nodeId })).toBe(false);
    for (const revision of [0, -1, 1.5, "2", undefined])
      expect(accepts(UiFeedbackAddParamsSchema, { ...base, revision })).toBe(false);
    for (const viewId of [VIEW.toLowerCase(), "view_1", "../x", FEEDBACK])
      expect(accepts(UiFeedbackAddParamsSchema, { ...base, viewId })).toBe(false);
    expect(accepts(UiFeedbackAddParamsSchema, { viewId: VIEW, revision: 2 })).toBe(false);
    // Who wrote it, and whether it is resolved or addressed, are the daemon's to record.
    for (const extra of [
      { author: { kind: "person", principal: "casey" } },
      { owner: "casey" },
      { principal: "casey" },
      { surface: "tool" },
      { resolvedAt: "2026-12-10T00:00:00.000Z" },
      { addressedIn: 3 },
      { id: FEEDBACK },
    ])
      expect(accepts(UiFeedbackAddParamsSchema, { ...base, ...extra })).toBe(false);
  });

  it("hold a comment's text to the spec's text rules, a thousand characters and eight lines", () => {
    expect(UI_VIEW_QUOTAS.feedbackChars).toBe(1000);
    expect(accepts(UiFeedbackTextParamSchema, "Too wide.\nDrop the workflow column.")).toBe(true);
    expect(accepts(UiFeedbackTextParamSchema, "x".repeat(1000))).toBe(true);
    expect(accepts(UiFeedbackTextParamSchema, Array(UI_LIMITS.noteLines).fill("line").join("\n"))).toBe(true);
    for (const text of [
      "",
      "x".repeat(1001),
      " padded",
      "trailing\n",
      "tab\there",
      "carriage\r\nreturn",
      // Zero-width, bidi override, a tag character and a variation selector: text a person cannot see.
      "a​b",
      "‮gnp.exe",
      "ok\u{e0041}",
      "heart️",
      // Not NFC.
      "é",
      Array(UI_LIMITS.noteLines + 1)
        .fill("line")
        .join("\n"),
    ])
      expect(accepts(UiFeedbackTextParamSchema, text), JSON.stringify(text)).toBe(false);
  });

  it("list by view, optionally only the open or only the resolved ones", () => {
    expect(accepts(UiFeedbackListParamsSchema, { viewId: VIEW })).toBe(true);
    expect(accepts(UiFeedbackListParamsSchema, { viewId: VIEW, open: true })).toBe(true);
    expect(accepts(UiFeedbackListParamsSchema, { viewId: VIEW, open: false })).toBe(true);
    expect(accepts(UiFeedbackListParamsSchema, {})).toBe(false);
    for (const extra of [{ open: "true" }, { owner: "casey" }, { revision: 2 }, { nodeId: "root" }])
      expect(accepts(UiFeedbackListParamsSchema, { viewId: VIEW, ...extra })).toBe(false);
  });

  it("resolve by the id the daemon minted, in one spelling", () => {
    expect(accepts(UiFeedbackIdSchema, FEEDBACK)).toBe(true);
    expect(accepts(UiFeedbackResolveParamsSchema, { viewId: VIEW, feedbackId: FEEDBACK })).toBe(true);
    for (const feedbackId of [FEEDBACK.toLowerCase(), "vev_1", VIEW, "", "../x", 3])
      expect(accepts(UiFeedbackResolveParamsSchema, { viewId: VIEW, feedbackId })).toBe(false);
    expect(accepts(UiFeedbackResolveParamsSchema, { viewId: VIEW })).toBe(false);
    expect(accepts(UiFeedbackResolveParamsSchema, { feedbackId: FEEDBACK })).toBe(false);
    expect(accepts(UiFeedbackResolveParamsSchema, { viewId: VIEW, feedbackId: FEEDBACK, reopen: true })).toBe(false);
  });

  it("answer a comment with its anchor, its author and where it stands", () => {
    const at = "2026-12-10T00:00:00.000Z";
    const view = {
      id: VIEW,
      title: "Active work",
      status: "kept",
      pinned: false,
      currentRevision: 2,
      latestRevision: 3,
      latest: { author: { kind: "agent", principal: "casey" }, at },
      seq: 5,
      createdAt: at,
      updatedAt: at,
      openFeedback: 1,
    };
    const open = {
      id: FEEDBACK,
      revision: 2,
      nodeId: "active-table",
      text: "Too wide.",
      author: { kind: "person", principal: "casey" },
      at,
      addressedIn: 3,
    };
    const resolved = { id: OTHER, revision: 1, text: "Wrong title.", author: open.author, at, resolvedAt: at };
    expect(UiFeedbackListResultSchema.parse({ view, feedback: [resolved, open], asOf: at }).feedback).toEqual([
      resolved,
      open,
    ]);
    expect(UiFeedbackResultSchema.parse({ feedback: open, view, asOf: at }).view.openFeedback).toBe(1);
    expect(accepts(UiFeedbackResultSchema, { feedback: { ...open, text: undefined }, view, asOf: at })).toBe(false);
    expect(accepts(UiFeedbackResultSchema, { feedback: { ...open, addressedIn: 0 }, view, asOf: at })).toBe(false);
    expect(accepts(UiFeedbackListResultSchema, { view, feedback: Array(201).fill(open), asOf: at })).toBe(false);
  });
});

describe("what 2.143 adds to the view methods", () => {
  it("lets a new revision name the open comments it addresses, each once, and a new view none", () => {
    const spec = UI_EXAMPLE_SPEC;
    const revision = { viewId: VIEW, expectedRevision: 2, spec };
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: [FEEDBACK] })).toBe(true);
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: [FEEDBACK, OTHER] })).toBe(true);
    // Who nominates is read from the verified call: no field rides along to say.
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: [FEEDBACK], surface: "tool" })).toBe(false);
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: [] })).toBe(false);
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: [FEEDBACK, FEEDBACK] })).toBe(false);
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: ["active-table"] })).toBe(false);
    expect(accepts(UiViewsSaveParamsSchema, { ...revision, addresses: Array(51).fill(FEEDBACK) })).toBe(false);
    expect(accepts(UiViewsSaveParamsSchema, { spec, addresses: [FEEDBACK] })).toBe(false);
    expect(UI_VIEW_QUOTAS.addresses).toBe(50);
  });

  it("keeps the new fields optional, so a 2.142 answer still parses", () => {
    const at = "2026-12-10T00:00:00.000Z";
    const author = { kind: "person", principal: "casey" };
    const summary = {
      id: VIEW,
      title: "Active work",
      status: "draft",
      pinned: false,
      currentRevision: 1,
      latestRevision: 1,
      latest: { author, at },
      seq: 0,
      createdAt: at,
      updatedAt: at,
    };
    expect(UiViewSummarySchema.parse(summary).openFeedback).toBeUndefined();
    expect(UiViewSummarySchema.parse({ ...summary, openFeedback: 0 }).openFeedback).toBe(0);
    expect(accepts(UiViewSummarySchema, { ...summary, openFeedback: -1 })).toBe(false);
    const info = { number: 2, digest: `sha256:${"0".repeat(64)}`, author, at };
    expect(UiViewRevisionInfoSchema.parse(info).addresses).toBeUndefined();
    expect(UiViewRevisionInfoSchema.parse({ ...info, addresses: [FEEDBACK] }).addresses).toEqual([FEEDBACK]);
  });
});

describe("the agent-ui-v1 feedback fixtures", () => {
  const ROOT = fileURLToPath(new URL("../fixtures/agent-ui-v1/", import.meta.url));
  const read = (file: string): unknown => JSON.parse(readFileSync(join(ROOT, file), "utf8"));
  const manifest = read("manifest.json") as {
    feedback: { file: string; spec: string; open: number; unanchored: string[] }[];
  };

  it.each(manifest.feedback)("$file is a ui.feedback.list result over $spec", ({ file, spec, open, unanchored }) => {
    const raw = read(file);
    const result = UiFeedbackListResultSchema.parse(raw);
    // Nothing in the fixture is beyond the contract: the parse drops no key.
    expect(result).toEqual(raw);
    expect(result.view.openFeedback).toBe(open);
    expect(result.feedback.filter((item) => item.resolvedAt === undefined)).toHaveLength(open);
    for (const item of result.feedback) {
      expect(accepts(UiFeedbackIdSchema, item.id), item.id).toBe(true);
      expect(item.author.kind).toBe("person");
      expect(accepts(UiFeedbackTextParamSchema, item.text), item.text).toBe(true);
    }
    // What a renderer does with an anchor: the node of the same id, or the view when there is none.
    const checked = validateUiSpec(read(spec));
    if (!checked.ok) throw new Error(`${spec} does not validate`);
    const nodes = new Set([...uiNodes(checked.spec)].map(({ node }) => node.id));
    const fallsBack = result.feedback
      .filter((item) => item.nodeId !== undefined && !nodes.has(item.nodeId))
      .map((item) => item.id);
    expect(fallsBack).toEqual(unanchored);
    expect(result.feedback.some((item) => item.nodeId !== undefined && nodes.has(item.nodeId))).toBe(true);
    expect(result.feedback.some((item) => item.nodeId === undefined)).toBe(true);
  });
});
