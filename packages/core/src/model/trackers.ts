/**
 * The tracker contract (#348, incubating flag `planning-trackers`; design in ADR 0018): what an
 * issue tracker's item looks like to Orrery, how it is identified, who owns each of its fields, and
 * what an adapter for one provider has to do. `trackers/` holds the behaviour built on it.
 *
 * - **Identity** is where the item lives plus the provider's own id for it, never a number, a name
 *   or a URL: those are for display, and they change. Two providers, or two repositories of one,
 *   cannot share an identity (`trackerItemKey`).
 * - **Nothing is dropped quietly.** A field the adapter could not read is listed in `unread`, so an
 *   absent value is never taken for an empty one. A value that has no counterpart here is a note.
 * - **Absence is not deletion.** A list that no longer holds an item proves nothing. Only `lookup`
 *   says what became of it.
 *
 * Schemas and types only, and no Node import: this module is part of the `./schemas` barrel.
 */
import { z } from "zod";
import { WorkItemPrioritySchema } from "./plan.js";

/**
 * The version of this contract. It changes when a guarantee here is weakened or changed; a new
 * optional capability does not change it. An adapter states the version it meets.
 */
export const TRACKER_CONTRACT_VERSION = 1;

/** The incubating flag everything here is behind. */
export const TRACKERS_FLAG = "planning-trackers";

const Short = z.string().min(1).max(500);
const Timestamp = z.string().datetime({ offset: true });
const Url = z.string().url().max(2_000);

// ------------------------------------------------------------------ identity

/** Where a tracker's items live: one repository, project or workspace at one installation. */
export const TrackerSourceSchema = z.strictObject({
  /** The adapter's provider, such as `github`. */
  provider: z.string().regex(/^[a-z][a-z0-9-]{0,49}$/, "a provider is a short kebab-case name"),
  /** Which installation, as its canonical API endpoint: ids repeat between installations. */
  instance: Short,
  /**
   * The organization, workspace, repository or project inside it, by the provider's stable ids and
   * not by name, such as `repository:123`. An adapter always writes the same place the same way.
   */
  namespace: Short,
});
export type TrackerSource = z.infer<typeof TrackerSourceSchema>;

/** One item: its source and the provider's own immutable id for it. */
export const TrackerItemRefSchema = z.strictObject({ source: TrackerSourceSchema, nativeId: Short });
export type TrackerItemRef = z.infer<typeof TrackerItemRefSchema>;

/** Every part escaped, so no part can hold the separator and two sources never share a key. */
export function trackerSourceKey(source: TrackerSource): string {
  return [source.provider, source.instance, source.namespace].map(encodeURIComponent).join(":");
}

/** The item's one canonical key. Equal keys are the same item. */
export function trackerItemKey(ref: TrackerItemRef): string {
  return `${trackerSourceKey(ref.source)}:${encodeURIComponent(ref.nativeId)}`;
}

// -------------------------------------------------------------------- fields

/** The planning fields the contract knows. A provider's other fields are not planning fields here. */
export const TRACKER_FIELDS = [
  "title",
  "body",
  "state",
  "labels",
  "dependencies",
  "parent",
  "assignee",
  "priority",
  "release-group",
] as const;
export const TrackerFieldSchema = z.enum(TRACKER_FIELDS);
export type TrackerField = z.infer<typeof TrackerFieldSchema>;

/**
 * Who decides a field's value after the item exists.
 * - `human`: people do, in the tracker. Orrery reads it and never writes it.
 * - `orrery`: Orrery does. An edit made in the tracker is reported, then replaced by a guarded write.
 * - `reconciled`: either may. One side's change is taken; when both changed, a person decides.
 */
export const TrackerFieldOwnerSchema = z.enum(["human", "orrery", "reconciled"]);
export type TrackerFieldOwner = z.infer<typeof TrackerFieldOwnerSchema>;
export type TrackerOwnership = Readonly<Record<TrackerField, TrackerFieldOwner>>;

/**
 * The ownership matrix of contract version 1: people own every field, so Orrery only reads. An
 * item Orrery creates starts with the values Orrery gave it, and is under the same matrix from then
 * on. Giving Orrery a field is an explicit choice for one source (#350), never a default.
 */
export const DEFAULT_TRACKER_OWNERSHIP: TrackerOwnership = Object.freeze({
  title: "human",
  body: "human",
  state: "human",
  labels: "human",
  dependencies: "human",
  parent: "human",
  assignee: "human",
  priority: "human",
  "release-group": "human",
});

// ---------------------------------------------------------------------- items

/** Another item this one names. `unresolved` when its identity cannot be told; it is still shown. */
export const TrackerRelationSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("item"), ref: TrackerItemRefSchema }),
  z.strictObject({ kind: z.literal("unresolved"), url: Url, reason: z.enum(["other-namespace", "not-visible"]) }),
]);
export type TrackerRelation = z.infer<typeof TrackerRelationSchema>;

/**
 * Something about an item a person should see.
 * - `field-unsupported`: the provider or this installation does not offer the field.
 * - `value-unmapped`: the item has a value with no counterpart here; `native` is the value.
 * - `relation-unresolved`: it names an item whose identity cannot be told, or that is not tracked.
 * - `list-truncated`: the provider holds more values than were read.
 */
export const TrackerNoteSchema = z.strictObject({
  code: z.enum(["field-unsupported", "value-unmapped", "relation-unresolved", "list-truncated"]),
  field: TrackerFieldSchema,
  /** What it means and what to do about it, in a sentence. */
  message: z.string().min(1).max(1_000),
  /** The provider's own value, when there is one. */
  native: z.string().max(2_000).optional(),
});
export type TrackerNote = z.infer<typeof TrackerNoteSchema>;

export const TrackerStateSchema = z.strictObject({
  status: z.enum(["open", "closed"]),
  /** Why it is closed. `other` when the provider gives a reason that has no counterpart here. */
  reason: z.enum(["completed", "not-planned", "duplicate", "other"]).optional(),
});
export type TrackerState = z.infer<typeof TrackerStateSchema>;

/** One item as it was read. */
export const TrackerItemSchema = z.strictObject({
  ref: TrackerItemRefSchema,
  /** What people call it, such as `#348`. Display only. */
  displayId: Short,
  url: Url,
  title: z.string().min(1).max(2_000),
  body: z.string().max(1_000_000),
  state: TrackerStateSchema,
  labels: z.array(Short),
  /** The items that must be finished before this one. */
  dependencies: z.array(TrackerRelationSchema),
  parent: TrackerRelationSchema.optional(),
  /** Whether other items name this one as their parent. */
  hasChildren: z.boolean(),
  assignees: z.array(z.strictObject({ id: Short, name: Short })),
  priority: WorkItemPrioritySchema.optional(),
  /** What ships together with it. Never a date. */
  releaseGroups: z.array(Short),
  /** Fields this read says nothing about: their values above are placeholders, not facts. */
  unread: z.array(TrackerFieldSchema),
  notes: z.array(TrackerNoteSchema),
  createdAt: Timestamp,
  updatedAt: Timestamp,
  /**
   * Changes whenever anything above does, and is what a guarded write names. Opaque: only equality
   * means anything.
   */
  revision: Short,
});
export type TrackerItem = z.infer<typeof TrackerItemSchema>;

/**
 * What became of one item.
 * - `moved`: it is another item now, in another place, perhaps with another id. `url` is where.
 * - `gone`: the provider says it was deleted.
 * - `not-visible`: the provider will not say. It may be deleted, or the account may have lost access.
 */
export type TrackerLookup =
  | { state: "present"; item: TrackerItem }
  | { state: "moved"; url: string }
  | { state: "gone" }
  | { state: "not-visible" };

// ----------------------------------------------------------------- reading

/**
 * How far a source has been read. `cursor` is the adapter's own and means nothing elsewhere. A
 * checkpoint is taken only after the page before it was dealt with, so an interrupted import
 * continues from it: it may read an item again, and skips none that the provider let it see. What a
 * provider does not promise is told by `TrackerCapabilities.incremental`.
 */
export const TrackerCheckpointSchema = z.strictObject({
  contract: z.literal(TRACKER_CONTRACT_VERSION),
  source: TrackerSourceSchema,
  cursor: z.string().max(2_000),
});
export type TrackerCheckpoint = z.infer<typeof TrackerCheckpointSchema>;

export interface TrackerPage {
  /** Changed items, oldest change first. An item may be here twice, and again on a later page. */
  items: TrackerItem[];
  /** Where to go on from once `items` are dealt with. */
  checkpoint: TrackerCheckpoint;
  /** False while more changes are known to wait. */
  caughtUp: boolean;
}

// ------------------------------------------------------------ capabilities

export const TrackerFieldCapabilitySchema = z.strictObject({
  /** `partial`: read by a convention, or not for every item. `detail` says how. */
  read: z.enum(["full", "partial", "none"]),
  write: z.boolean(),
  detail: z.string().max(500).optional(),
});

/** What one adapter can do. A caller asks this instead of trying and failing. */
export const TrackerCapabilitiesSchema = z.strictObject({
  contract: z.literal(TRACKER_CONTRACT_VERSION),
  fields: z.record(TrackerFieldSchema, TrackerFieldCapabilitySchema),
  create: z.boolean(),
  update: z.boolean(),
  /**
   * How an update is kept from overwriting an edit made since the item was read: `atomic` when the
   * provider checks the revision itself, `reread` when the adapter reads just before it writes,
   * which leaves a short gap.
   */
  precondition: z.enum(["atomic", "reread", "none"]),
  /**
   * Whether reading changes from a checkpoint finds every one: `complete` when the provider's own
   * guarantees say so, `best-effort` when it rests on something the provider does not promise. A
   * caller of a `best-effort` adapter has to make a full scan now and then.
   */
  incremental: z.enum(["complete", "best-effort"]),
  /** Whether an item Orrery created can be found again by the correlation it was created with. */
  correlation: z.boolean(),
});
export type TrackerCapabilities = z.infer<typeof TrackerCapabilitiesSchema>;

// ----------------------------------------------------------------- writing

/** The values of a new item, or the fields to change on one. An absent field is left alone. */
export const TrackerDraftSchema = z.strictObject({
  title: z.string().min(1).max(2_000).optional(),
  body: z.string().max(1_000_000).optional(),
  state: TrackerStateSchema.optional(),
  labels: z.array(Short).optional(),
  dependencies: z.array(TrackerItemRefSchema).optional(),
  parent: TrackerItemRefSchema.optional(),
  assignee: z.array(Short).optional(),
  priority: WorkItemPrioritySchema.optional(),
  "release-group": z.array(Short).optional(),
});
export type TrackerDraft = z.infer<typeof TrackerDraftSchema>;

/** The fields a draft sets, in the contract's order. */
export function draftFields(draft: TrackerDraft): TrackerField[] {
  return TRACKER_FIELDS.filter((field) => draft[field] !== undefined);
}

const IntentBase = { effectId: z.string().regex(/^trk_[0-9a-f]{64}$/), createdAt: Timestamp };
/**
 * One intended write, durable before it is made. Its shape is the effect outbox's
 * (`EffectOutbox` in `@orrery/store`). `effectId` says which write it is (`trackers/write.ts`), so
 * the same decision made twice is one intent. A create also uses it as the correlation.
 */
export const TrackerWriteIntentSchema = z.discriminatedUnion("kind", [
  z.strictObject({
    ...IntentBase,
    kind: z.literal("tracker-create"),
    source: TrackerSourceSchema,
    fields: TrackerDraftSchema.required({ title: true }),
  }),
  z.strictObject({
    ...IntentBase,
    kind: z.literal("tracker-update"),
    ref: TrackerItemRefSchema,
    displayId: Short,
    /** The revision the decision was made on. Any other means someone changed the item since. */
    expectedRevision: Short,
    fields: TrackerDraftSchema,
  }),
]);
export type TrackerWriteIntent = z.infer<typeof TrackerWriteIntentSchema>;

/** Stable codes for why a write did not simply succeed. */
export const TrackerWriteReasonSchema = z.enum([
  // failed: it was not made, and will not be.
  "field-not-owned",
  "unsupported",
  "refused",
  "item-unavailable",
  // held: a person has to look.
  "conflict",
  "duplicates",
  "cannot-tell",
  // uncertain: it may have been made; reconcile first.
  "no-answer",
  "not-found-yet",
]);
export const TrackerWriteOutcomeSchema = z.strictObject({
  effectId: IntentBase.effectId,
  kind: z.enum(["tracker-create", "tracker-update"]),
  outcome: z.enum(["success", "failed", "held", "uncertain"]),
  at: Timestamp,
  /** The item written, on success. */
  ref: TrackerItemRefSchema.optional(),
  revision: Short.optional(),
  reason: TrackerWriteReasonSchema.optional(),
  /** The fields `reason` is about. */
  fields: z.array(TrackerFieldSchema).optional(),
});
export type TrackerWriteOutcome = z.infer<typeof TrackerWriteOutcomeSchema>;

// ------------------------------------------------------------------ failures

/**
 * Why an adapter call failed, which decides whether and how it may be made again.
 * - `retry-later`: nothing happened. Try again, not before `retryAt` when there is one.
 * - `uncertain`: no usable answer to a write. It may have happened, so look before trying again.
 * - `conflict`: the item is not at the expected revision. Read it and decide again.
 * - `refused`: the provider said no (access, validation). Trying again changes nothing.
 * - `unsupported`: this adapter cannot do it.
 * - `invalid`: an argument, or the answer to a read, is not what the contract or the provider's API
 *   says. A write answered with nonsense is `uncertain`.
 */
export type TrackerErrorKind = "retry-later" | "uncertain" | "conflict" | "refused" | "unsupported" | "invalid";

export class TrackerError extends Error {
  constructor(
    readonly kind: TrackerErrorKind,
    message: string,
    /** `retryAt` is in milliseconds since the epoch. */
    readonly details: { retryAt?: number; fields?: readonly TrackerField[] } = {},
    options?: ErrorOptions,
  ) {
    super(message, options);
    this.name = "TrackerError";
  }
}

// ------------------------------------------------------------------- adapter

export interface TrackerCallOptions {
  signal?: AbortSignal;
}

/**
 * An item to act on. `displayId` is the last one seen, for a provider that addresses items by it;
 * an answer that turns out to be another item is never treated as this one.
 */
export interface TrackerTarget {
  ref: TrackerItemRef;
  displayId: string;
}

/**
 * One provider's side of the contract, for one source. It keeps nothing between calls that
 * matters: checkpoints, mappings and intents are the caller's. Every failure is a `TrackerError`,
 * except an abort by the caller's own signal. `@orrery/testing/tracker-conformance` is the suite
 * an adapter has to pass.
 */
export interface TrackerAdapter {
  readonly source: TrackerSource;
  readonly capabilities: TrackerCapabilities;
  /** The checkpoint before the first item. Reading from it is a full scan. */
  start(): TrackerCheckpoint;
  /** One bounded page of changes after `from`. A checkpoint of another source is `invalid`. */
  changes(from: TrackerCheckpoint, options?: TrackerCallOptions): Promise<TrackerPage>;
  /** What became of the item. */
  lookup(target: TrackerTarget, options?: TrackerCallOptions): Promise<TrackerLookup>;
  /**
   * The items created with this correlation. `conclusive` only when finding none proves there is
   * none: a search index that lags is not proof.
   */
  findByCorrelation?(
    correlation: string,
    options?: TrackerCallOptions,
  ): Promise<{ items: TrackerItem[]; conclusive: boolean }>;
  /** Create one item that `findByCorrelation` can find again. Never called twice without looking. */
  create?(draft: TrackerDraft, correlation: string, options?: TrackerCallOptions): Promise<TrackerItem>;
  /** Change only the fields in `draft`, and only if the item is at `expectedRevision` (else `conflict`). */
  update?(
    target: TrackerTarget,
    draft: TrackerDraft,
    expectedRevision: string,
    options?: TrackerCallOptions,
  ): Promise<TrackerItem>;
}
