/**
 * From tracker items to plan items (#348, first part of #349): what an import would do, worked out
 * and shown without doing it. Pure: it reads no tracker and changes no plan.
 *
 * `planTrackerImport` folds what was read into the mappings held so far (`foldTrackerItems`) and
 * returns the new mappings with every change they mean (`trackerChanges`). The same observations
 * again change nothing, and an item read earlier but delivered later never replaces a newer state of
 * itself. When the update times cannot say which of two states is newer, neither is chosen until the
 * item is looked up. One item has one mapping for
 * good, and its slug never changes, because branches and artifacts are named after it.
 */
import { z } from "zod";
import {
  TRACKER_FIELDS,
  TrackerItemSchema,
  trackerItemKey,
  type TrackerField,
  type TrackerItem,
  type TrackerItemRef,
  type TrackerLookup,
  type TrackerNote,
  type TrackerRelation,
} from "../model/trackers.js";
import { PlanKeySchema, SLUG_MAX_LENGTH } from "../model/plan.js";
import type { WorkItem } from "../model/request.js";
import { slugify } from "../plan/signals.js";
import { sha256 } from "../util/hash.js";
import { sameFieldValue } from "./ownership.js";

/** The one link between a tracker item and Orrery's work item for it. */
export const TrackerMappingSchema = z.strictObject({
  /** `trackerItemKey(item.ref)`. */
  key: z.string().min(1),
  slug: PlanKeySchema,
  /** Whether the tracker still has it here; see `TrackerLookup`. The last item read is kept. */
  presence: z.enum(["present", "moved", "gone", "not-visible"]),
  /** Where it moved to. */
  movedTo: z.string().url().optional(),
  /**
   * Two different states of it were read with one update time, so which is newer cannot be told.
   * `item` is the one read first. A `lookup` settles it: see `unsettledMappings`.
   */
  unsettled: z.literal(true).optional(),
  item: TrackerItemSchema,
});
export type TrackerMapping = z.infer<typeof TrackerMappingSchema>;

/** One thing read from the tracker: an item, or what a lookup of a mapped one said. */
export type TrackerObservation =
  { kind: "item"; item: TrackerItem } | { kind: "lookup"; ref: TrackerItemRef; lookup: TrackerLookup };

/** The work item a tracker item stands for. People own every field of it, in the tracker. */
export interface PlanItemProposal extends Pick<
  WorkItem,
  "slug" | "title" | "description" | "kind" | "priority" | "status"
> {
  /** References in the plan's own grammar (`parseDependencyRef`). */
  dependsOn: string[];
  /** The parent's slug. */
  parent?: string;
  releaseGroups: string[];
  labels: string[];
  assignees: string[];
  source: { key: string; displayId: string; url: string };
  /** What the plan item leaves out or could not tell. Shown, never dropped. */
  notes: TrackerNote[];
}

/**
 * What an import would do with one item.
 * - `add`: a tracker item with no mapping yet.
 * - `update`: `fields` differ. A close or a reopen is an update of `state`.
 * - `moved`, `gone`, `not-visible`: the tracker no longer has it here. The plan item is left alone
 *   for a person to decide; nothing is removed.
 * - `returned`: it is here again after one of those.
 */
export interface TrackerImportChange {
  action: "add" | "update" | "moved" | "gone" | "not-visible" | "returned";
  key: string;
  proposal: PlanItemProposal;
  /** The fields that differ, on `update` and `returned`. */
  fields: TrackerField[];
  movedTo?: string;
}

export interface TrackerImportPlan {
  /** Every mapping after the import, those that did not change included, in the order first seen. */
  mappings: TrackerMapping[];
  /** One per item that changed, in the same order. */
  changes: TrackerImportChange[];
}

export function planTrackerImport(
  held: readonly TrackerMapping[],
  observations: readonly TrackerObservation[],
  options: TrackerFoldOptions = {},
): TrackerImportPlan {
  const mappings = foldTrackerItems(held, observations, options);
  return { mappings, changes: trackerChanges(held, mappings) };
}

export interface TrackerFoldOptions {
  /** Slugs already used for other work. */
  takenSlugs?: Iterable<string>;
}

/** `held` with what was read folded in: known mappings in their order, then new ones as first seen. */
export function foldTrackerItems(
  held: readonly TrackerMapping[],
  observations: readonly TrackerObservation[],
  options: TrackerFoldOptions = {},
): TrackerMapping[] {
  const after = new Map(held.map((mapping) => [mapping.key, mapping]));
  const slugs = new Set([...(options.takenSlugs ?? []), ...held.map((mapping) => mapping.slug)]);

  for (const observation of observations) {
    const read =
      observation.kind === "item"
        ? observation.item
        : observation.lookup.state === "present"
          ? observation.lookup.item
          : undefined;
    if (read) {
      const key = trackerItemKey(read.ref);
      const known = after.get(key);
      // A page read earlier may arrive later. An older state never replaces a newer one.
      if (known && Date.parse(read.updatedAt) < Date.parse(known.item.updatedAt)) continue;
      const tied = known && Date.parse(read.updatedAt) === Date.parse(known.item.updatedAt);
      if (tied && observation.kind === "item" && (known.unsettled || read.revision !== known.item.revision)) {
        after.set(key, { ...known, unsettled: true });
        continue;
      }
      const slug = known?.slug ?? freeSlug(read, slugs);
      slugs.add(slug);
      after.set(key, { key, slug, presence: "present", item: known ? keepUnread(known.item, read) : read });
    } else if (observation.kind === "lookup" && observation.lookup.state !== "present") {
      const known = after.get(trackerItemKey(observation.ref));
      if (!known) continue;
      const { movedTo: _was, unsettled: _settled, ...rest } = known;
      const { lookup } = observation;
      after.set(known.key, {
        ...rest,
        presence: lookup.state,
        ...(lookup.state === "moved" ? { movedTo: lookup.url } : {}),
      });
    }
  }
  return [...after.values()];
}

/** What differs between two states of the mappings, in the order of `now`. */
export function trackerChanges(held: readonly TrackerMapping[], now: readonly TrackerMapping[]): TrackerImportChange[] {
  const before = new Map(held.map((mapping) => [mapping.key, mapping]));
  const after = new Map(now.map((mapping) => [mapping.key, mapping]));
  const changes: TrackerImportChange[] = [];
  for (const mapping of after.values()) {
    const old = before.get(mapping.key);
    const proposal = proposePlanItem(mapping, after);
    const change = { key: mapping.key, proposal, ...(mapping.movedTo ? { movedTo: mapping.movedTo } : {}) };
    if (!old) {
      // Seen and lost between two reads: there is nothing left to add.
      if (mapping.presence === "present") changes.push({ ...change, action: "add", fields: [] });
      continue;
    }
    if (mapping.presence !== "present") {
      if (mapping.presence !== old.presence || mapping.movedTo !== old.movedTo)
        changes.push({ ...change, action: mapping.presence, fields: [] });
      continue;
    }
    const fields = changedFields(proposePlanItem(old, before), proposal);
    if (old.presence !== "present") changes.push({ ...change, action: "returned", fields });
    else if (fields.length > 0) changes.push({ ...change, action: "update", fields });
  }
  return changes;
}

/**
 * The mappings whose newest state is not known, to `lookup` one by one. A lookup asked for after the
 * reads that disagree is newer than both, so its answer is taken. An import is not finished before.
 */
export function unsettledMappings(mappings: readonly TrackerMapping[]): TrackerMapping[] {
  return mappings.filter((mapping) => mapping.unsettled);
}

/**
 * The mappings a full scan did not come across, to `lookup` one by one. A scan that missed an item
 * is not evidence that it is gone.
 */
export function unseenMappings(
  mappings: readonly TrackerMapping[],
  seen: readonly TrackerItem[],
  source: string,
): TrackerMapping[] {
  const keys = new Set(seen.map((item) => trackerItemKey(item.ref)));
  return mappings.filter(
    (mapping) => mapping.presence === "present" && mapping.key.startsWith(`${source}:`) && !keys.has(mapping.key),
  );
}

/** The plan item for one mapping, given every mapping its relations may point at. */
export function proposePlanItem(
  mapping: TrackerMapping,
  mappings: ReadonlyMap<string, TrackerMapping>,
): PlanItemProposal {
  const { item, slug } = mapping;
  const notes = [...item.notes];
  const unresolved = (field: TrackerField, native: string, message: string) =>
    notes.push({ code: "relation-unresolved", field, message, native });
  const find = (relation: TrackerRelation) =>
    relation.kind === "item" ? mappings.get(trackerItemKey(relation.ref)) : undefined;

  const dependsOn = item.dependencies.map((relation) => {
    const target = find(relation);
    if (target) return target.slug;
    const native = relationText(relation);
    unresolved(
      "dependencies",
      native,
      "It waits for an item that is not imported. The plan shows it as an external dependency.",
    );
    return `external:${trackerExternalKey(relation)}`;
  });
  const parent = item.parent && find(item.parent);
  if (item.parent && !parent)
    unresolved("parent", relationText(item.parent), "Its parent is not imported, so the plan item has no parent.");

  return {
    slug,
    title: item.title,
    description: item.body,
    kind: item.hasChildren ? "epic" : "task",
    priority: item.priority ?? "normal",
    status: planStatus(item.state),
    dependsOn: [...new Set(dependsOn)].sort(),
    ...(parent ? { parent: parent.slug } : {}),
    releaseGroups: [...item.releaseGroups].sort(),
    labels: [...item.labels].sort(),
    assignees: item.assignees.map((assignee) => assignee.name).sort(),
    source: { key: mapping.key, displayId: item.displayId, url: item.url },
    notes,
  };
}

/** Closed without a reason counts as done: it is what closing means where a tracker keeps no reason. */
function planStatus(state: TrackerItem["state"]): PlanItemProposal["status"] {
  if (state.status === "open") return "pending";
  return state.reason === undefined || state.reason === "completed" ? "done" : "cancelled";
}

/** The proposal's own fields for each planning field, to compare two proposals by. */
const PROPOSED: Record<TrackerField, (proposal: PlanItemProposal) => unknown> = {
  title: (p) => p.title,
  body: (p) => p.description,
  state: (p) => p.status,
  labels: (p) => p.labels,
  dependencies: (p) => p.dependsOn,
  parent: (p) => [p.parent ?? null, p.kind],
  assignee: (p) => p.assignees,
  priority: (p) => p.priority,
  "release-group": (p) => p.releaseGroups,
};

function changedFields(before: PlanItemProposal, after: PlanItemProposal): TrackerField[] {
  return TRACKER_FIELDS.filter((field) => !sameFieldValue(PROPOSED[field](before), PROPOSED[field](after)));
}

/** Where an item keeps each planning field. */
const HELD_IN: Record<TrackerField, readonly (keyof TrackerItem)[]> = {
  title: ["title"],
  body: ["body"],
  state: ["state"],
  labels: ["labels"],
  dependencies: ["dependencies"],
  parent: ["parent", "hasChildren"],
  assignee: ["assignees"],
  priority: ["priority"],
  "release-group": ["releaseGroups"],
};

/** `read`, with what an earlier read knew about the fields this one could not read. */
function keepUnread(known: TrackerItem, read: TrackerItem): TrackerItem {
  const kept = read.unread.filter((field) => !known.unread.includes(field));
  if (kept.length === 0) return read;
  const keys = kept.flatMap((field) => HELD_IN[field]);
  return TrackerItemSchema.parse({
    ...read,
    ...Object.fromEntries(keys.map((key) => [key, known[key]])),
    unread: read.unread.filter((field) => !kept.includes(field)),
  });
}

const relationText = (relation: TrackerRelation) =>
  relation.kind === "item" ? trackerItemKey(relation.ref) : relation.url;

/**
 * What a plan calls a tracker item that it waits for and does not have: readable, the same each time,
 * and different for each item. The `/` keeps it apart from every slug, so no other work can be taken
 * for the item.
 */
export function trackerExternalKey(relation: TrackerRelation): string {
  const text =
    relation.kind === "item"
      ? `${relation.ref.source.provider} ${relation.ref.source.namespace} ${relation.ref.nativeId}`
      : relation.url.replace(/^https?:\/\//, "");
  return `tracker/${slugify(text)}-${sha256(relationText(relation)).slice(0, 16)}`;
}

function freeSlug(item: TrackerItem, taken: ReadonlySet<string>): string {
  const base = slugify(`${item.displayId} ${item.title}`);
  for (let n = 1; ; n++) {
    const suffix = n === 1 ? "" : `-${n}`;
    const slug = `${base.slice(0, SLUG_MAX_LENGTH - suffix.length).replace(/-$/, "")}${suffix}`;
    if (!taken.has(slug)) return slug;
  }
}
