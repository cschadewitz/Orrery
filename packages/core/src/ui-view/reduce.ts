/**
 * Folding a view's journal into the view a reader sees (#1966, incubating flag `agent-ui`).
 *
 * Pure and copy-on-write, as the memory reducer is (memory/reduce.ts): `applyUiViewEvent` never
 * changes the state it is given, and an event that does not apply to the state it follows throws
 * `UI_VIEW_INVALID` with a `reason` (`UiViewRefusal`). The store checks an event this way before
 * appending it, so a journal on disk replays cleanly.
 *
 * What the reducer holds, whoever calls it:
 * - A view's journal is written by its owner. A `person` or `agent` event from another principal
 *   is refused.
 * - Only a person's own event keeps a draft, moves the current revision, pins, unpins, renames,
 *   comments or resolves. An `agent` event can create a draft or add a revision, and a revision
 *   never becomes current by itself. The `system` can only delete a draft nobody kept.
 * - A view holds `UI_VIEW_LIMITS.revisions` revisions; a new one past that drops the oldest that
 *   is neither current nor the latest.
 *
 * Two rewrites leave `view.redacted` events behind, and both replay to the state the journal had:
 * - A **compaction** empties the revisions the quota already dropped. While a compacted journal
 *   replays, such a revision is *hollow*: its number is counted, so the same revisions are dropped
 *   at the same events, and it has no spec. Every hollow revision is dropped again by the end.
 * - A **purge** of a deleted view empties everything that held text. From its redacted
 *   `view.created` to its `view.deleted` the view is a placeholder (id, owner, created) that the
 *   events in between only step past: what they said was checked when they were appended, and a
 *   deleted view has no state left for them to change.
 */
import { OrreryError } from "../errors.js";
import {
  UI_VIEW_LIMITS,
  type UiView,
  type UiViewAuthor,
  type UiViewEvent,
  type UiViewFeedback,
  type UiViewRevision,
} from "../model/ui-view.js";
import { checkUiSpec } from "./spec.js";

/** Why the reducer refused an event: `details.reason` of a `UI_VIEW_INVALID`. */
export type UiViewRefusal =
  /** Not the sequence number the journal expects next. */
  | "sequence"
  /** No view yet: a journal starts with `view.created`. */
  | "missing"
  /** The view, or a comment under that id, already exists. */
  | "exists"
  /** The view was deleted; nothing follows a `view.deleted`. */
  | "deleted"
  /** A redacted event where no rewrite could have left one, or a new change to a purged journal. */
  | "redacted"
  /** The event's author may not write it: not the owner, or not a person. */
  | "author"
  /** The spec is not canonical JSON of an object, or its digest is not its sha256. */
  | "spec"
  /** Over a bound in `UI_VIEW_LIMITS`. */
  | "quota"
  /** The revision number is not the latest plus one. `details` has `latestRevision` and `currentRevision`. */
  | "revision-stale"
  /** The view holds no such revision. */
  | "revision-missing"
  /** The view holds no such comment, or it is already resolved where an open one is needed. */
  | "feedback-missing"
  /** The event would change nothing (already kept, pinned, current, resolved, or the same title). */
  | "unchanged"
  /** A purge of a view that is not deleted. */
  | "not-deleted";

/** What remains of a deleted view: never its title, specs or comments. */
export interface UiViewTombstone {
  readonly id: string;
  readonly owner: string;
  readonly createdAt: string;
  readonly deletedAt: string;
  readonly deletedBy: UiViewAuthor;
  readonly reason?: "expired";
}

/** A purged view between its redacted `view.created` and its `view.deleted`, while its journal replays. */
export interface UiViewPlaceholder {
  readonly id: string;
  readonly owner: string;
  readonly createdAt: string;
}

export interface UiViewState {
  /** The `seq` the next event must carry. */
  readonly nextSeq: number;
  /** The view, while it exists. Its `revisions` are whole: each has its spec. */
  readonly view?: UiView;
  /**
   * Revision numbers a compaction emptied that this replay has not dropped yet, ascending. Empty
   * once a journal is whole: a view whose `currentRevision` is still listed here was damaged by
   * hand, and a reader treats it as unreadable.
   */
  readonly hollow: readonly number[];
  /** A purged journal's view, until its `view.deleted` replays. */
  readonly purged?: UiViewPlaceholder;
  readonly deleted?: UiViewTombstone;
}

export const EMPTY_UI_VIEW_STATE: UiViewState = Object.freeze({ nextSeq: 0, hollow: Object.freeze([]) });

/** Fold `events` onto `state` (the empty state by default). */
export function reduceUiView(events: Iterable<UiViewEvent>, state: UiViewState = EMPTY_UI_VIEW_STATE): UiViewState {
  let next = state;
  for (const event of events) next = applyUiViewEvent(next, event);
  return next;
}

/** The `reason` of a reducer refusal, or `undefined` for any other error. */
export function uiViewRefusal(error: unknown): UiViewRefusal | undefined {
  if (!(error instanceof OrreryError) || error.code !== "UI_VIEW_INVALID") return undefined;
  const reason = error.details?.["reason"];
  return typeof reason === "string" ? (reason as UiViewRefusal) : undefined;
}

/** The revision `number` of `view`, when the view still holds it. */
export function uiViewRevision(view: UiView, number: number): UiViewRevision | undefined {
  return view.revisions.find((revision) => revision.number === number);
}

/** The comments on `view` nobody resolved yet, oldest first. */
export function openUiViewFeedback(view: UiView): UiViewFeedback[] {
  return view.feedback.filter((item) => item.resolvedAt === undefined);
}

/** The events a purged journal steps past: they hold no text and a deleted view has nothing to change. */
const STRUCTURAL: ReadonlySet<UiViewEvent["type"]> = new Set([
  "view.activated",
  "view.kept",
  "view.pinned",
  "view.unpinned",
  "view.feedback.resolved",
]);

export function applyUiViewEvent(state: UiViewState, event: UiViewEvent): UiViewState {
  const refuse = (reason: UiViewRefusal, message: string, details: Record<string, unknown> = {}): never => {
    throw new OrreryError("UI_VIEW_INVALID", `view journal #${event.seq} (${event.type}): ${message}`, {
      reason,
      seq: event.seq,
      type: event.type,
      ...details,
    });
  };
  if (event.seq !== state.nextSeq) refuse("sequence", `expected sequence number ${state.nextSeq}`);
  if (state.deleted) refuse("deleted", `view ${state.deleted.id} was deleted`, { viewId: state.deleted.id });

  const nextSeq = state.nextSeq + 1;
  const { at, author } = event;
  const tombstone = (
    held: { id: string; owner: string; createdAt: string },
    reason: "expired" | undefined,
  ): UiViewState => ({
    nextSeq,
    hollow: EMPTY_UI_VIEW_STATE.hollow,
    deleted: {
      id: held.id,
      owner: held.owner,
      createdAt: held.createdAt,
      deletedAt: at,
      deletedBy: author,
      ...(reason ? { reason } : {}),
    },
  });

  if (state.purged) {
    if (event.type === "view.deleted") return tombstone(state.purged, event.payload.reason);
    const stepsPast =
      STRUCTURAL.has(event.type) || (event.type === "view.redacted" && event.payload.was !== "view.created");
    if (!stepsPast)
      refuse("redacted", "this journal was purged; only its deletion follows", { viewId: state.purged.id });
    return { ...state, nextSeq };
  }

  /** The owner's own event, written for the person or for an agent that proposes for them. */
  const ownedBy = (owner: string, kinds: readonly UiViewAuthor["kind"][], what: string) => {
    if (!kinds.includes(author.kind)) refuse("author", `only ${what}`);
    if (author.kind !== "system" && author.principal !== owner)
      refuse("author", `a view's journal is written by its owner, ${owner}`);
  };
  const sealed = (spec: string, digest: string) => {
    const problem = checkUiSpec(spec, digest);
    if (problem) refuse(problem.reason, problem.message);
  };

  if (!state.view) {
    if (event.type === "view.created") {
      const { viewId, owner, title, spec, digest, note } = event.payload;
      ownedBy(owner, ["person", "agent"], "a person or an agent creates a view");
      sealed(spec, digest);
      const first: UiViewRevision = { number: 1, spec, digest, author, at, ...(note ? { note } : {}), addresses: [] };
      return {
        nextSeq,
        hollow: state.hollow,
        view: {
          id: viewId,
          owner,
          title,
          status: "draft",
          pinned: false,
          currentRevision: 1,
          latestRevision: 1,
          revisions: [first],
          feedback: [],
          createdAt: at,
          updatedAt: at,
        },
      };
    }
    if (event.type === "view.redacted" && event.payload.was === "view.created") {
      const { viewId, owner, title } = event.payload;
      ownedBy(owner, ["person", "agent"], "a person or an agent creates a view");
      // Without its title the view was purged; with it, only revision 1 was compacted away.
      if (title === undefined) return { nextSeq, hollow: state.hollow, purged: { id: viewId, owner, createdAt: at } };
      return {
        nextSeq,
        hollow: [1],
        view: {
          id: viewId,
          owner,
          title,
          status: "draft",
          pinned: false,
          currentRevision: 1,
          latestRevision: 1,
          revisions: [],
          feedback: [],
          createdAt: at,
          updatedAt: at,
        },
      };
    }
    return refuse("missing", "a view's journal starts with view.created");
  }

  const view = state.view;
  const viewId = view.id;
  const person = (what: string) => ownedBy(view.owner, ["person"], `a person ${what}`);
  const holds = (number: number) =>
    state.hollow.includes(number) || view.revisions.some((revision) => revision.number === number);
  const changed = (changes: Partial<UiView>, hollow: readonly number[] = state.hollow): UiViewState => ({
    nextSeq,
    hollow,
    view: { ...view, ...changes, updatedAt: at },
  });

  /** A new revision, whole or hollow: every check and change that does not need its spec. */
  const revise = (number: number, addresses: readonly string[], whole: UiViewRevision | undefined): UiViewState => {
    ownedBy(view.owner, ["person", "agent"], "a person or an agent adds a revision");
    if (number !== view.latestRevision + 1)
      refuse("revision-stale", `revision ${number} does not follow the latest, ${view.latestRevision}`, {
        viewId,
        latestRevision: view.latestRevision,
        currentRevision: view.currentRevision,
      });
    if (new Set(addresses).size !== addresses.length) refuse("feedback-missing", "a revision addresses a comment once");
    const addressed = new Set(addresses);
    for (const id of addressed) {
      const item = view.feedback.find((candidate) => candidate.id === id);
      if (!item || item.resolvedAt !== undefined)
        refuse("feedback-missing", `no open comment ${id} to address`, { viewId, feedbackId: id });
    }
    const feedback = addressed.size
      ? view.feedback.map((item) => (addressed.has(item.id) ? { ...item, addressedIn: number } : item))
      : view.feedback;
    let revisions = whole ? [...view.revisions, whole] : view.revisions;
    let hollow = whole ? state.hollow : [...state.hollow, number];
    // The quota: drop the oldest that is neither current nor the one just written.
    while (revisions.length + hollow.length > UI_VIEW_LIMITS.revisions) {
      const oldest = [...revisions.map((revision) => revision.number), ...hollow]
        .filter((candidate) => candidate !== view.currentRevision && candidate !== number)
        .reduce((least, candidate) => Math.min(least, candidate), Infinity);
      if (!Number.isFinite(oldest)) break;
      revisions = revisions.filter((revision) => revision.number !== oldest);
      hollow = hollow.filter((candidate) => candidate !== oldest);
    }
    return changed({ latestRevision: number, revisions, feedback }, hollow);
  };

  switch (event.type) {
    case "view.created":
      return refuse("exists", `view ${viewId} already exists`, { viewId });
    case "view.revised": {
      const { number, spec, digest, note, addresses = [] } = event.payload;
      sealed(spec, digest);
      return revise(number, addresses, { number, spec, digest, author, at, ...(note ? { note } : {}), addresses });
    }
    case "view.activated": {
      person("chooses the current revision");
      const { revision } = event.payload;
      if (!holds(revision))
        refuse("revision-missing", `view ${viewId} holds no revision ${revision}`, { viewId, revision });
      if (revision === view.currentRevision && view.status === "kept")
        refuse("unchanged", `revision ${revision} is already current`, { viewId, revision });
      return changed({ currentRevision: revision, status: "kept" });
    }
    case "view.kept":
      person("keeps a view");
      if (view.status === "kept") refuse("unchanged", `view ${viewId} is already kept`, { viewId });
      return changed({ status: "kept" });
    case "view.pinned":
      person("pins a view");
      if (view.pinned) refuse("unchanged", `view ${viewId} is already pinned`, { viewId });
      return changed({ pinned: true, status: "kept" });
    case "view.unpinned":
      person("unpins a view");
      if (!view.pinned) refuse("unchanged", `view ${viewId} is not pinned`, { viewId });
      return changed({ pinned: false });
    case "view.renamed":
      person("renames a view");
      if (event.payload.title === view.title) refuse("unchanged", "that is already the title", { viewId });
      return changed({ title: event.payload.title });
    case "view.feedback.added": {
      person("comments on a view");
      const { revision, nodeId, text } = event.payload;
      if (!holds(revision))
        refuse("revision-missing", `view ${viewId} holds no revision ${revision}`, { viewId, revision });
      if (view.feedback.some((item) => item.id === event.id))
        refuse("exists", `comment ${event.id} already exists`, { viewId, feedbackId: event.id });
      let feedback = view.feedback;
      if (feedback.length >= UI_VIEW_LIMITS.feedback) {
        const oldestResolved = feedback.find((item) => item.resolvedAt !== undefined);
        if (!oldestResolved)
          return refuse("quota", `view ${viewId} already holds ${UI_VIEW_LIMITS.feedback} open comments`, { viewId });
        feedback = feedback.filter((item) => item !== oldestResolved);
      }
      const item: UiViewFeedback = { id: event.id, revision, ...(nodeId ? { nodeId } : {}), text, author, at };
      return changed({ feedback: [...feedback, item] });
    }
    case "view.feedback.resolved": {
      person("resolves a comment");
      const { feedbackId } = event.payload;
      const item = view.feedback.find((candidate) => candidate.id === feedbackId);
      if (!item)
        return refuse("feedback-missing", `view ${viewId} holds no comment ${feedbackId}`, { viewId, feedbackId });
      if (item.resolvedAt !== undefined) refuse("unchanged", `comment ${feedbackId} is already resolved`, { viewId });
      return changed({
        feedback: view.feedback.map((candidate) => (candidate === item ? { ...item, resolvedAt: at } : candidate)),
      });
    }
    case "view.deleted":
      // The daemon removes a draft nobody kept; anything a person kept is theirs to delete.
      ownedBy(
        view.owner,
        view.status === "draft" ? ["person", "system"] : ["person"],
        view.status === "draft" ? "a person or the daemon deletes a draft" : "a person deletes a kept view",
      );
      return tombstone(view, event.payload.reason);
    case "view.redacted": {
      const payload = event.payload;
      // A live view's journal holds only compacted revisions; anything else redacted is a purge's.
      if (payload.was !== "view.revised")
        return refuse("redacted", `a redacted ${payload.was} belongs to a purged journal`, { viewId });
      return revise(payload.number, payload.addresses ?? [], undefined);
    }
  }
}

type Redacted = Extract<UiViewEvent, { type: "view.redacted" }>;

const redacted = (event: UiViewEvent, payload: Redacted["payload"]): UiViewEvent => ({
  id: event.id,
  seq: event.seq,
  at: event.at,
  type: "view.redacted",
  author: event.author,
  payload,
});

/**
 * A deleted view's journal with everything that held text emptied (#1966): its title, every spec,
 * digest and change note, every comment's text and anchor. Ids, numbers, times and authors stay,
 * so the purged journal replays to the same tombstone. `undefined` when nothing is left to empty.
 * A view that is not deleted is refused with `UI_VIEW_INVALID`, reason `not-deleted`.
 */
export function purgeUiViewEvents(events: readonly UiViewEvent[], purgedAt: string): UiViewEvent[] | undefined {
  const state = reduceUiView(events);
  if (!state.deleted)
    throw new OrreryError("UI_VIEW_INVALID", "a view is deleted before its journal is purged", {
      reason: "not-deleted" satisfies UiViewRefusal,
      ...(state.view ? { viewId: state.view.id } : {}),
    });
  let count = 0;
  const purged = events.map((event) => {
    const emptied = purgedEvent(event, purgedAt);
    if (emptied) count++;
    return emptied ?? event;
  });
  return count ? purged : undefined;
}

function purgedEvent(event: UiViewEvent, purgedAt: string): UiViewEvent | undefined {
  switch (event.type) {
    case "view.created": {
      const { viewId, owner } = event.payload;
      return redacted(event, { was: "view.created", viewId, owner, purgedAt });
    }
    case "view.revised": {
      const { number, addresses } = event.payload;
      return redacted(event, { was: "view.revised", number, ...(addresses ? { addresses } : {}), purgedAt });
    }
    case "view.renamed":
      return redacted(event, { was: "view.renamed", purgedAt });
    case "view.feedback.added":
      return redacted(event, { was: "view.feedback.added", revision: event.payload.revision, purgedAt });
    case "view.redacted": {
      // A compaction kept the title, because the view was still there. A purge does not.
      const payload = event.payload;
      if (payload.was !== "view.created" || payload.title === undefined) return undefined;
      const { viewId, owner } = payload;
      return redacted(event, { was: "view.created", viewId, owner, purgedAt: payload.purgedAt });
    }
    default:
      return undefined;
  }
}

/**
 * A live view's journal with the specs of the revisions it no longer holds emptied (#1966): the
 * quota dropped them from the view, and this drops their text from the log. It replays to the same
 * state. `undefined` when there is nothing to empty, or no live view (a deleted one is purged).
 */
export function compactUiViewEvents(events: readonly UiViewEvent[], compactedAt: string): UiViewEvent[] | undefined {
  const view = reduceUiView(events).view;
  if (!view) return undefined;
  const held = new Set(view.revisions.map((revision) => revision.number));
  let count = 0;
  const compacted = events.map((event) => {
    if (event.type === "view.created" && !held.has(1)) {
      const { viewId, owner, title } = event.payload;
      count++;
      return redacted(event, { was: "view.created", viewId, owner, title, purgedAt: compactedAt });
    }
    if (event.type === "view.revised" && !held.has(event.payload.number)) {
      const { number, addresses } = event.payload;
      count++;
      return redacted(event, {
        was: "view.revised",
        number,
        ...(addresses ? { addresses } : {}),
        purgedAt: compactedAt,
      });
    }
    return event;
  });
  return count ? compacted : undefined;
}
