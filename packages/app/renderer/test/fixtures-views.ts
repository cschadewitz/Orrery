/**
 * A person's views, as a daemon with the `agent-ui` flag on would keep them (#1971): a small
 * store scripted over the fake bridge's `ui.*` methods, for the Views surface's tests.
 *
 * It behaves as `packages/daemon/src/ui/view-service.ts` does where the surface can tell: a
 * view that is not there answers `UI_VIEW_INVALID` with `details.reason: "missing"`, activating
 * keeps a draft and moves the current revision, pinning keeps a draft, a change that would
 * change nothing is refused as `unchanged`, every write bumps the view's `seq` and pushes
 * `ui.changed`, and a delete says where copies may remain. The specs are the protocol's own
 * fixtures (`packages/protocol/fixtures/agent-ui-v1/`), and data is the preview's sample answer
 * for each binding.
 *
 * Comments (#1972) behave as `packages/daemon/src/ui/feedback.ts` does where the surface can
 * tell: a comment is anchored to a revision the view holds and to a node of that revision's
 * spec, the daemon mints its id and records the person as its author, resolving one twice is
 * `unchanged`, nothing reopens one, each write bumps `seq` and pushes `ui.changed`, and the
 * summary's `openFeedback` counts what nobody resolved. `seedCommented` holds the protocol's
 * own canned comments (`feedback/active-work.json`) on three revisions built from its
 * `valid/active-work.json`.
 */
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  UI_METHODS,
  type UiDataQueryResult,
  type UiViewFeedbackItem,
  type UiViewRevisionInfo,
  type UiViewSummary,
  type UiViewsGetResult,
} from "@orrery/protocol";
import type { ProtocolError } from "@orrery/protocol";
import type { BridgeResult, ConnectionSnapshot } from "../../src/bridge.js";
import { sampleAnswers } from "../src/preview/view-sample-data.js";
import type { FakeBridge } from "./fake-bridge.js";

// `node:path`, not `new URL(relative, import.meta.url)`: the happy-dom trap `type-notes.ts` documents.
const fixtures = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "protocol", "fixtures", "agent-ui-v1");

/** One of the protocol's own view specs, as plain JSON. */
export function specFixture(name: string): Record<string, unknown> {
  return JSON.parse(readFileSync(join(fixtures, name), "utf8")) as Record<string, unknown>;
}

export const VIEWS_AS_OF = "2026-12-10T14:02:00.000Z";

export const PERSON = { kind: "person", principal: "local-client" } as const;
export const AGENT = { kind: "agent", principal: "local-client" } as const;
export const COORDINATOR = {
  kind: "agent",
  principal: "local-client",
  via: { route: "coordinator", threadId: "thr_1" },
} as const;

export const ACTIVE_ID = "view_01M4M9J2Q7T3ZC5H8XN4W6KD2B";
export const DRAFT_ID = "view_01M4M9J2Q7T3ZC5H8XN4W6KD3C";
export const PLAN_ID = "view_01M4M9J2Q7T3ZC5H8XN4W6KD4D";

interface StoredRevision extends UiViewRevisionInfo {
  spec: Record<string, unknown>;
  issues?: UiViewsGetResult["revision"]["issues"];
}

export interface StoredView {
  summary: UiViewSummary;
  revisions: StoredRevision[];
  /** The comments on the view, oldest first; absent on a view nobody commented on. */
  feedback?: UiViewFeedbackItem[];
}

const digest = (n: number): string => `sha256:${String(n).padStart(64, "0")}`;

function stored(
  id: string,
  title: string,
  revisions: readonly Omit<StoredRevision, "number" | "digest" | "at">[],
  patch: Partial<UiViewSummary> = {},
): StoredView {
  const held = revisions.map((revision, index) => ({
    ...revision,
    number: index + 1,
    digest: digest(index + 1),
    at: `2026-12-10T1${index}:00:00.000Z`,
  }));
  const latest = held.at(-1)!;
  return {
    revisions: held,
    summary: {
      id,
      title,
      status: "kept",
      pinned: false,
      currentRevision: 1,
      latestRevision: latest.number,
      latest: { author: latest.author, at: latest.at },
      seq: held.length,
      createdAt: held[0]!.at,
      updatedAt: latest.at,
      ...patch,
    },
  };
}

/**
 * Three views, one of each kind the list groups: a pinned one the person kept, with a newer
 * revision from the coordinator waiting; a draft an agent saved, with a change note; and a kept
 * one of the person's own.
 */
export function seedViews(): StoredView[] {
  return [
    stored(
      ACTIVE_ID,
      "Active work",
      [
        { author: COORDINATOR, spec: specFixture("valid/active-work.json") },
        { author: COORDINATOR, spec: specFixture("valid/run-detail.json"), note: "Adds the steps of the newest run." },
      ],
      { pinned: true },
    ),
    stored(DRAFT_ID, "A note", [{ author: AGENT, spec: specFixture("valid/minimal.json"), note: "A first sketch." }], {
      status: "draft",
      expiresAt: "2026-12-24T10:00:00.000Z",
    }),
    stored(PLAN_ID, "Plan board", [{ author: PERSON, spec: specFixture("valid/plan-board.json") }]),
  ];
}

type Json = Record<string, unknown>;
const childrenOf = (node: Json): Json[] => (node["children"] as Json[] | undefined) ?? [];
function nodeById(node: Json, id: string): Json | undefined {
  if (node["id"] === id) return node;
  for (const child of childrenOf(node)) {
    const found = nodeById(child, id);
    if (found !== undefined) return found;
  }
  return undefined;
}

/**
 * Three revisions of "Active work" that the protocol's canned comments fit:
 *
 * 1. the fixture with a `queue-chart` bar list at its end, which later revisions do not have;
 * 2. the fixture as it is;
 * 3. the fixture with the table's Workflow column dropped and a `failed-stat` figure added
 *    before the note, which is what revision 3 says it did about the comment on the table.
 */
export function commentedSpecs(): { first: Json; second: Json; third: Json } {
  const second = specFixture("valid/active-work.json");
  const first = structuredClone(second);
  childrenOf(first["root"] as Json).push({
    id: "queue-chart",
    kind: "bar-list",
    data: "byWorkflow",
    label: { field: "workflowId", as: "machine" },
    value: { field: "count" },
  });
  const third = structuredClone(second);
  const table = nodeById(third["root"] as Json, "active-table")!;
  table["columns"] = (table["columns"] as Json[]).filter((column) => column["field"] !== "workflowId");
  childrenOf(nodeById(third["root"] as Json, "failed-section")!).unshift({
    id: "failed-stat",
    kind: "stat",
    label: "Failed today",
    value: { data: "failed", field: "$count" },
    noun: "run",
  });
  return { first, second, third };
}

/** The protocol's canned `ui.feedback.list` answer: four comments, three of them open. */
export function feedbackFixture(): UiViewFeedbackItem[] {
  return (specFixture("feedback/active-work.json") as { feedback: UiViewFeedbackItem[] }).feedback;
}

/**
 * The commented view, then the two others: "Active work" with three revisions (the person sees
 * the second, the coordinator proposed the third and says it addresses one comment) and the
 * protocol's four comments on it.
 */
export function seedCommented(): StoredView[] {
  const { first, second, third } = commentedSpecs();
  const feedback = feedbackFixture();
  const view = stored(
    ACTIVE_ID,
    "Active work",
    [
      { author: COORDINATOR, spec: first },
      { author: COORDINATOR, spec: second, note: "Drops the queue chart." },
      {
        author: COORDINATOR,
        spec: third,
        note: "Narrows the table and counts the failures.",
        addresses: ["vev_01JZ0000000000000000000003"],
      },
    ],
    { pinned: true, currentRevision: 2, openFeedback: feedback.filter((item) => item.resolvedAt === undefined).length },
  );
  return [{ ...view, feedback }, ...seedViews().slice(1)];
}

export interface ViewStore {
  /** The views as they stand, in list order. */
  readonly views: readonly StoredView[];
  find: (id: string) => StoredView | undefined;
  /** Another client's change: append a revision as an agent and push `ui.changed`. */
  propose: (id: string, spec: Record<string, unknown>, note?: string) => void;
  /** Another client's delete: gone, and `ui.changed` pushed. */
  drop: (id: string) => void;
  /** The person's comment from another window: kept, and `ui.changed` pushed. */
  comment: (id: string, comment: { revision: number; nodeId?: string; text: string }) => UiViewFeedbackItem;
  /**
   * Make one `ui.*` method answer with an error while `when` says so for the call's params
   * (always, without `when`), or stop with `undefined`. Everything else keeps answering.
   */
  refuse: (
    method: string,
    error: ProtocolError | undefined,
    when?: (params: Record<string, unknown>) => boolean,
  ) => void;
}

const refuse = (reason: string, message: string): BridgeResult<never> => ({
  ok: false,
  error: { code: "UI_VIEW_INVALID", message, details: { reason } },
});

const stillOpen = (item: UiViewFeedbackItem): boolean => item.resolvedAt === undefined;

/**
 * A live connection whose daemon lists the `ui.*` methods: the flag is on. Under a grant, as a
 * daemon that answers always is (the first, unless the snapshot already names one): a view's
 * read names the connection it is for, and without a grant there is none to name.
 */
export function connectionWithViews(fake: FakeBridge, methods: readonly string[] = UI_METHODS): ConnectionSnapshot {
  return { authority: 1, ...fake.connection, methods: [...(fake.connection.methods ?? []), ...methods] };
}

/** Script `fake` to keep `seed`, and list the `ui.*` methods on its connection. */
export function installViews(fake: FakeBridge, seed: StoredView[] = seedViews()): ViewStore {
  let views = seed;
  const find = (id: string): StoredView | undefined => views.find((view) => view.summary.id === id);
  const changed = (view: StoredView): void => {
    view.summary = {
      ...view.summary,
      seq: view.summary.seq + 1,
      updatedAt: VIEWS_AS_OF,
      ...(view.feedback === undefined ? {} : { openFeedback: view.feedback.filter(stillOpen).length }),
    };
    fake.notify({
      kind: "notification",
      method: "ui.changed",
      params: { subscriptionId: "sub_1", viewId: view.summary.id, seq: view.summary.seq, at: VIEWS_AS_OF },
    });
  };
  const write = (
    id: string,
    change: (view: StoredView) => Partial<UiViewSummary> | undefined,
  ): BridgeResult<{ view: UiViewSummary; asOf: string }> => {
    const view = find(id);
    if (view === undefined) return refuse("missing", `no view ${id}`);
    const patch = change(view);
    if (patch === undefined) return refuse("unchanged", "nothing would change");
    view.summary = { ...view.summary, ...patch };
    changed(view);
    return { ok: true, result: { view: view.summary, asOf: VIEWS_AS_OF } };
  };
  const kept = (view: StoredView): Partial<UiViewSummary> => {
    const { expiresAt: _gone, ...rest } = view.summary;
    view.summary = rest;
    return { status: "kept" };
  };

  let minted = 100;
  const keep = (
    view: StoredView,
    comment: { revision: number; nodeId?: string | undefined; text: string },
  ): UiViewFeedbackItem => {
    minted += 1;
    const item: UiViewFeedbackItem = {
      id: `vev_01JZ${String(minted).padStart(22, "0")}`,
      revision: comment.revision,
      ...(comment.nodeId === undefined ? {} : { nodeId: comment.nodeId }),
      text: comment.text,
      author: PERSON,
      at: VIEWS_AS_OF,
    };
    view.feedback = [...(view.feedback ?? []), item];
    changed(view);
    return item;
  };

  const refusals = new Map<string, { error: ProtocolError; when: (params: Record<string, unknown>) => boolean }>();
  type Handler = (params: Record<string, unknown>) => unknown;
  /** Each scripted answer, behind the refusal a test asked for. */
  const guarded = <T extends object>(handlers: T): T =>
    Object.fromEntries(
      Object.entries(handlers).map(([method, handler]) => [
        method,
        (params: Record<string, unknown>) => {
          const refusal = refusals.get(method);
          return refusal !== undefined && refusal.when(params)
            ? { ok: false, error: refusal.error }
            : (handler as Handler)(params);
        },
      ]),
    ) as T;

  fake.connect(connectionWithViews(fake));
  const script: Parameters<FakeBridge["script"]>[0] = {
    "ui.views.list": (params) => ({
      ok: true,
      result: {
        views: views
          .map((view) => view.summary)
          .filter((view) => params.pinned === undefined || view.pinned === params.pinned)
          .filter((view) => params.status === undefined || view.status === params.status),
        quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 },
        asOf: VIEWS_AS_OF,
      },
    }),
    "ui.views.get": ({ viewId, revision }) => {
      const view = find(viewId);
      if (view === undefined) return refuse("missing", `no view ${viewId}`);
      const number = revision ?? view.summary.currentRevision;
      const found = view.revisions.find((held) => held.number === number);
      if (found === undefined) return refuse("revision-missing", `view ${viewId} holds no revision ${number}`);
      return {
        ok: true,
        result: {
          view: view.summary,
          revision: found,
          history: view.revisions.map(({ spec: _spec, issues: _issues, ...info }) => info),
          asOf: VIEWS_AS_OF,
        },
      };
    },
    "ui.views.activate": ({ viewId, revision }) =>
      write(viewId, (view) => {
        if (!view.revisions.some((held) => held.number === revision)) return undefined;
        if (view.summary.currentRevision === revision && view.summary.status === "kept") return undefined;
        return { ...kept(view), currentRevision: revision };
      }),
    "ui.views.pin": ({ viewId }) =>
      write(viewId, (view) => (view.summary.pinned ? undefined : { ...kept(view), pinned: true })),
    "ui.views.unpin": ({ viewId }) => write(viewId, (view) => (view.summary.pinned ? { pinned: false } : undefined)),
    "ui.views.rename": ({ viewId, title }) =>
      write(viewId, (view) => (view.summary.title === title ? undefined : { title })),
    "ui.views.delete": ({ viewId }) => {
      const view = find(viewId);
      if (view === undefined) return refuse("missing", `no view ${viewId}`);
      views = views.filter((held) => held !== view);
      changed(view);
      return {
        ok: true,
        result: {
          viewId,
          purged: view.revisions.length + 1,
          remains: ["backups", "exported-copies"],
          asOf: VIEWS_AS_OF,
        },
      };
    },
    "ui.feedback.list": ({ viewId, open }) => {
      const view = find(viewId);
      if (view === undefined) return refuse("missing", `no view ${viewId}`);
      const feedback = (view.feedback ?? []).filter((item) => open === undefined || stillOpen(item) === open);
      return { ok: true, result: { view: view.summary, feedback, asOf: VIEWS_AS_OF } };
    },
    "ui.feedback.add": ({ viewId, revision, nodeId, text }) => {
      const view = find(viewId);
      if (view === undefined) return refuse("missing", `no view ${viewId}`);
      const held = view.revisions.find((entry) => entry.number === revision);
      if (held === undefined) return refuse("revision-missing", `view ${viewId} holds no revision ${revision}`);
      if (nodeId !== undefined && nodeById(held.spec["root"] as Json, nodeId) === undefined) {
        return refuse("node-missing", `revision ${revision} has no node ${nodeId}`);
      }
      const feedback = keep(view, { revision, nodeId, text });
      return { ok: true, result: { feedback, view: view.summary, asOf: VIEWS_AS_OF } };
    },
    "ui.feedback.resolve": ({ viewId, feedbackId }) => {
      const view = find(viewId);
      if (view === undefined) return refuse("missing", `no view ${viewId}`);
      const item = view.feedback?.find((had) => had.id === feedbackId);
      if (item === undefined) return refuse("feedback-missing", `no comment ${feedbackId}`);
      if (!stillOpen(item)) return refuse("unchanged", "the comment is already resolved");
      const feedback = { ...item, resolvedAt: VIEWS_AS_OF };
      view.feedback = view.feedback!.map((had) => (had === item ? feedback : had));
      changed(view);
      return { ok: true, result: { feedback, view: view.summary, asOf: VIEWS_AS_OF } };
    },
    "ui.data.query": ({ viewId, revision, bindings }) => {
      const found = find(viewId)?.revisions.find((held) => held.number === revision);
      if (found === undefined) return refuse("missing", `no view ${viewId}`);
      const declared = (found.spec["data"] ?? {}) as Record<string, { source: string }>;
      const answers = sampleAnswers(declared);
      const asked = bindings ?? Object.keys(declared);
      const result: UiDataQueryResult = {
        viewId,
        revision,
        asOf: VIEWS_AS_OF,
        bindings: Object.fromEntries(asked.map((id) => [id, answers[id]!])),
      };
      return { ok: true, result };
    },
  };
  fake.script(guarded(script));

  return {
    get views() {
      return views;
    },
    find,
    propose(id, spec, note) {
      const view = find(id)!;
      const number = view.summary.latestRevision + 1;
      view.revisions.push({
        number,
        digest: digest(number),
        author: COORDINATOR,
        at: VIEWS_AS_OF,
        spec,
        ...(note === undefined ? {} : { note }),
      });
      view.summary = { ...view.summary, latestRevision: number, latest: { author: COORDINATOR, at: VIEWS_AS_OF } };
      changed(view);
    },
    drop(id) {
      const view = find(id)!;
      views = views.filter((held) => held !== view);
      changed(view);
    },
    comment(id, comment) {
      return keep(find(id)!, comment);
    },
    refuse(method, error, when = () => true) {
      if (error === undefined) refusals.delete(method);
      else refusals.set(method, { error, when });
    },
  };
}
