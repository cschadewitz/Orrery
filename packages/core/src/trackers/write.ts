/**
 * Making one intended tracker write (#348), so that a crash or a lost answer never makes it twice.
 *
 * The caller stores the intent first, then calls `runTrackerWrite` and stores what it returns. An
 * intent found without a settled outcome may already have been carried out, so it is run again as
 * `open`: the tracker is read before anything is written, and what cannot be told is held for a
 * person instead of tried again. Stores nothing and waits for nothing itself.
 */
import {
  DEFAULT_TRACKER_OWNERSHIP,
  TrackerError,
  draftFields,
  trackerItemKey,
  trackerSourceKey,
  type TrackerAdapter,
  type TrackerCallOptions,
  type TrackerDraft,
  type TrackerField,
  type TrackerItem,
  type TrackerItemRef,
  type TrackerOwnership,
  type TrackerSource,
  type TrackerWriteIntent,
  type TrackerWriteOutcome,
} from "../model/trackers.js";
import { sha256 } from "../util/hash.js";
import { sameFieldValue } from "./ownership.js";

/**
 * The effect id of creating the item for one piece of Orrery's work. `operationKey` names that work
 * for good, such as its work item id: one key is one item in the tracker, whatever the text says by
 * the time it is written.
 */
export function trackerCreateEffectId(source: TrackerSource, operationKey: string): string {
  return `trk_${sha256(JSON.stringify(["create", trackerSourceKey(source), operationKey]))}`;
}

/** The effect id of changing `fields` of an item that was at `expectedRevision`. */
export function trackerUpdateEffectId(ref: TrackerItemRef, expectedRevision: string, fields: TrackerDraft): string {
  const values = draftFields(fields).map((field) => [field, fields[field]]);
  return `trk_${sha256(JSON.stringify(["update", trackerItemKey(ref), expectedRevision, values]))}`;
}

/** The value of `field` on an item, in the shape a draft gives it. */
export function trackerFieldValue(item: TrackerItem, field: TrackerField): unknown {
  switch (field) {
    case "assignee":
      return item.assignees.map((assignee) => assignee.id);
    case "release-group":
      return item.releaseGroups;
    case "dependencies":
      return item.dependencies.map((relation) => (relation.kind === "item" ? relation.ref : relation));
    case "parent":
      return item.parent?.kind === "item" ? item.parent.ref : item.parent;
    default:
      return item[field];
  }
}

const holds = (item: TrackerItem, fields: TrackerDraft) =>
  draftFields(fields).every(
    (field) => !item.unread.includes(field) && sameFieldValue(trackerFieldValue(item, field), fields[field]),
  );

export type TrackerWriteResult =
  /** Store this outcome. An `uncertain` one is run again later as `open`. */
  | { state: "recorded"; outcome: TrackerWriteOutcome }
  /**
   * This call wrote nothing. Run it again with the same `attempt`, not before `retryAt`
   * (milliseconds) when there is one. After a restart the attempt is `open`, as always.
   */
  | { state: "retry-later"; retryAt?: number };

export interface TrackerWriteOptions extends TrackerCallOptions {
  /** `new` only straight after the intent was stored for the first time; otherwise `open`. */
  attempt: "new" | "open";
  ownership?: TrackerOwnership;
  now?: () => number;
}

export async function runTrackerWrite(
  adapter: TrackerAdapter,
  intent: TrackerWriteIntent,
  options: TrackerWriteOptions,
): Promise<TrackerWriteResult> {
  const { attempt, ownership = DEFAULT_TRACKER_OWNERSHIP, now = Date.now } = options;
  const call: TrackerCallOptions = options.signal ? { signal: options.signal } : {};
  const record = (
    outcome: TrackerWriteOutcome["outcome"],
    rest: Pick<TrackerWriteOutcome, "reason" | "fields" | "ref" | "revision"> = {},
  ): TrackerWriteResult => ({
    state: "recorded",
    outcome: { effectId: intent.effectId, kind: intent.kind, outcome, at: new Date(now()).toISOString(), ...rest },
  });
  const written = (item: TrackerItem) => record("success", { ref: item.ref, revision: item.revision });

  const source = intent.kind === "tracker-create" ? intent.source : intent.ref.source;
  if (trackerSourceKey(source) !== trackerSourceKey(adapter.source))
    throw new TrackerError("invalid", "the intent is for another tracker source");

  const fields = draftFields(intent.fields);
  const unwritable = fields.filter((field) => !adapter.capabilities.fields[field].write);
  if (unwritable.length > 0) return record("failed", { reason: "unsupported", fields: unwritable });
  if (intent.kind === "tracker-update") {
    // A new item starts with whatever Orrery gives it; afterwards only its own fields are its to change.
    const notOwned = fields.filter((field) => ownership[field] === "human");
    if (notOwned.length > 0) return record("failed", { reason: "field-not-owned", fields: notOwned });
  }

  try {
    if (intent.kind === "tracker-create") {
      if (!adapter.capabilities.create || !adapter.create) return record("failed", { reason: "unsupported" });
      if (attempt === "open") {
        if (!adapter.capabilities.correlation || !adapter.findByCorrelation)
          return record("held", { reason: "cannot-tell" });
        const { items, conclusive } = await adapter.findByCorrelation(intent.effectId, call);
        const found = new Map(items.map((item) => [trackerItemKey(item.ref), item]));
        if (found.size > 1) return record("held", { reason: "duplicates" });
        const [item] = found.values();
        if (item) return written(item);
        if (!conclusive) return record("uncertain", { reason: "not-found-yet" });
      }
      return written(await adapter.create(intent.fields, intent.effectId, call));
    }

    const target = { ref: intent.ref, displayId: intent.displayId };
    if (!adapter.capabilities.update || !adapter.update || adapter.capabilities.precondition === "none")
      return record("failed", { reason: "unsupported" });
    if (attempt === "open") {
      const seen = await adapter.lookup(target, call);
      if (seen.state !== "present") return record("failed", { reason: "item-unavailable" });
      if (holds(seen.item, intent.fields)) return written(seen.item);
      if (seen.item.revision !== intent.expectedRevision) return record("held", { reason: "conflict" });
    }
    return written(await adapter.update(target, intent.fields, intent.expectedRevision, call));
  } catch (error) {
    if (!(error instanceof TrackerError)) throw error;
    switch (error.kind) {
      case "retry-later":
        return {
          state: "retry-later",
          ...(error.details.retryAt === undefined ? {} : { retryAt: error.details.retryAt }),
        };
      case "uncertain":
        return record("uncertain", { reason: "no-answer" });
      case "conflict":
        return record("held", { reason: "conflict" });
      case "refused":
      case "unsupported":
        return record("failed", {
          reason: error.kind,
          ...(error.details.fields ? { fields: [...error.details.fields] } : {}),
        });
      case "invalid":
        throw error;
    }
  }
}
