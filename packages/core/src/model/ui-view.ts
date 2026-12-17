/**
 * Agent-designed views (#1966, incubating flag `agent-ui`): a screen somebody asked for, kept as
 * data. A view has one owner, numbered revisions, one **current** revision that only a person's
 * own event changes, and a pinned flag. It is a `draft` until a person keeps it.
 *
 * One append-only journal per view is the source of truth; `reduceUiView` (ui-view/reduce.ts)
 * folds it into the view a reader sees. The journal copies the memory journal's shape
 * (model/memory-events.ts): every event is checked against the view it follows before it is
 * appended, and a purge rewrites content to content-free events at the same sequence.
 *
 * The **spec** inside a revision is opaque here: canonical JSON text with its sha256 digest and a
 * byte bound, nothing more. Its schema lives in `@orrery/protocol`, and the daemon validates a
 * spec there before it appends one and again when it reads one. Core never interprets it.
 *
 * Everything in this file is data (zod schemas) and node-free, so `@orrery/core/schemas` may
 * re-export it. Behaviour lives in `ui-view/*`.
 */
import { z } from "zod";

/** The journal's bounds. A change past one is refused with `UI_VIEW_INVALID`, reason `quota`. */
export const UI_VIEW_LIMITS = Object.freeze({
  /** A spec's canonical JSON, in UTF-8 bytes (64 KiB). */
  specBytes: 64 * 1024,
  /**
   * One journal event as its JSON line, in UTF-8 bytes. A 64 KiB spec is carried as a JSON string,
   * so its quotes and backslashes are escaped: at worst twice its size, plus the envelope.
   */
  eventBytes: 144 * 1024,
  /** The revisions one view holds. Past it the oldest that is neither current nor the latest is dropped. */
  revisions: 50,
  /** A view's title, in characters. */
  titleChars: 80,
  /** A revision's change note, in characters. */
  noteChars: 500,
  /** One comment's text, in characters. */
  feedbackChars: 1000,
  /**
   * The comments one view holds, open and resolved together. Past it the oldest resolved one is
   * dropped; when every one is still open, a new comment is refused.
   */
  feedback: 200,
  /** The comments one revision may say it addresses. */
  addresses: 50,
});

/**
 * `view_` and a ULID, exactly as `newId("view")` mints it. The id is also the journal's file name
 * (`<store>/ui-views/<viewId>.jsonl`), so it has exactly one spelling: upper-case Crockford base32
 * only. A case-insensitive volume would open two spellings as one file, so no other spelling is a
 * view id; and with the `view_` prefix it is never a name Windows reserves for a device.
 */
export const UiViewIdSchema = z.string().regex(/^view_[0-9A-HJKMNP-TV-Z]{26}$/, "not a view id");

/** An id the journal holds for something else (a principal, a thread, a spec node): bounded, one token. */
const RefId = z
  .string()
  .min(1)
  .max(256)
  .regex(/^[^\s\p{Cc}]+$/u, "an id has no whitespace or control characters");

/**
 * The route an agent's event arrived by (`credential`, `coordinator`): one lower-case word the
 * daemon writes from the call it verified, never one a request states. Open here, so a journal
 * written by a build that knows another route still replays.
 */
export const UiViewRouteSchema = z.string().regex(/^[a-z][a-z0-9-]{0,39}$/, "not a route");

/** `sha256:` and 64 lower-case hex digits: what a spec's canonical JSON hashed to. */
export const UiSpecDigestSchema = z.string().regex(/^sha256:[0-9a-f]{64}$/, "not a sha256 digest");

/** One line of text a person reads: no line breaks or other control characters. */
const oneLine = (max: number) =>
  z
    .string()
    .min(1)
    .max(max)
    .regex(/^\P{Cc}+$/u, "one line, no control characters");

export const UiViewTitleSchema = oneLine(UI_VIEW_LIMITS.titleChars);
export const UiViewNoteSchema = z.string().min(1).max(UI_VIEW_LIMITS.noteChars);
export const UiViewFeedbackTextSchema = z.string().min(1).max(UI_VIEW_LIMITS.feedbackChars);

/**
 * A spec as the journal carries it: canonical JSON text. The length bound here is in characters
 * and only keeps a parse cheap; the byte bound, the canonical form and the digest are checked by
 * the reducer (`checkUiSpec`, ui-view/spec.ts).
 */
export const UiSpecTextSchema = z.string().min(2).max(UI_VIEW_LIMITS.specBytes);

/**
 * Who wrote an event, recorded by the daemon from the call it verified and never taken from a
 * request's params:
 * - `person`: the owner's own call: a credential that holds the owner's view authority, on the
 *   person's own client, as `principal`.
 * - `agent`: a call that may only propose (a proposal-only credential, or the coordinator's
 *   gateway), running as `principal`. `via` is the daemon's record of the route it verified
 *   and, when its own gateway bound one, the conversation and the approved action the call came
 *   through. No request states it; it describes the record and grants nothing.
 * - `system`: the daemon itself (a draft nobody kept, removed when it expired).
 *
 * `credentialId` is the public id of the credential the call was authenticated with (the id the
 * audit log and `orrery auth list` name it by), when the transport had one. It says which
 * credential an event came through; it is never a secret and grants nothing.
 *
 * A view's journal is written by its owner: a `person` or `agent` event whose `principal` is not
 * the view's owner is refused. An agent's event can add a draft or a revision and nothing else.
 */
export const UiViewAuthorSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("person"), principal: RefId, credentialId: RefId.optional() }),
  z.object({
    kind: z.literal("agent"),
    principal: RefId,
    credentialId: RefId.optional(),
    via: z
      .object({ route: UiViewRouteSchema.optional(), threadId: RefId.optional(), actionId: RefId.optional() })
      .optional(),
  }),
  z.object({ kind: z.literal("system") }),
]);
export type UiViewAuthor = z.infer<typeof UiViewAuthorSchema>;

export const UiViewStatusSchema = z.enum(["draft", "kept"]);
export type UiViewStatus = z.infer<typeof UiViewStatusSchema>;

/** One revision of a view, as a reader gets it. */
export const UiViewRevisionSchema = z.object({
  /** From 1, gap-free as written; a view holds the newest `UI_VIEW_LIMITS.revisions` of them. */
  number: z.number().int().positive(),
  /** The spec, as canonical JSON text. */
  spec: UiSpecTextSchema,
  digest: UiSpecDigestSchema,
  author: UiViewAuthorSchema,
  at: z.string(),
  /** What changed, in the author's words. */
  note: UiViewNoteSchema.optional(),
  /** The comments this revision says it addresses. */
  addresses: z.array(RefId).max(UI_VIEW_LIMITS.addresses).default([]),
});
export type UiViewRevision = z.infer<typeof UiViewRevisionSchema>;

/** A person's comment on a view, anchored to a revision and optionally to one of its nodes. */
export const UiViewFeedbackSchema = z.object({
  /** The id of the `view.feedback.added` event that recorded it. */
  id: RefId,
  /** The revision it was written on. That revision may since have been dropped. */
  revision: z.number().int().positive(),
  /** The spec node it points at; the whole view when absent. */
  nodeId: RefId.optional(),
  text: UiViewFeedbackTextSchema,
  author: UiViewAuthorSchema,
  at: z.string(),
  /** The latest revision that said it addresses this comment. The person still resolves it. */
  addressedIn: z.number().int().positive().optional(),
  resolvedAt: z.string().optional(),
});
export type UiViewFeedback = z.infer<typeof UiViewFeedbackSchema>;

export const UiViewSchema = z.object({
  id: UiViewIdSchema,
  /** The principal the view was saved for. Another principal's view answers as one that does not exist. */
  owner: RefId,
  title: UiViewTitleSchema,
  status: UiViewStatusSchema,
  pinned: z.boolean(),
  /** The revision the person sees. Only a person's `view.activated` moves it. */
  currentRevision: z.number().int().positive(),
  /** The newest revision written, current or not. */
  latestRevision: z.number().int().positive(),
  /** Oldest first. */
  revisions: z.array(UiViewRevisionSchema),
  /** Oldest first. */
  feedback: z.array(UiViewFeedbackSchema),
  createdAt: z.string(),
  updatedAt: z.string(),
});
export type UiView = z.infer<typeof UiViewSchema>;

const base = <T extends string, P extends z.ZodTypeAny>(type: T, payload: P) =>
  z.object({
    /** `vev_…`. */
    id: z.string().min(1).max(64),
    /** Per-view sequence number, gap-free from 0, assigned by the journal. */
    seq: z.number().int().nonnegative(),
    at: z.string().min(1).max(64),
    type: z.literal(type),
    author: UiViewAuthorSchema,
    payload,
  });

const Addresses = z.array(RefId).max(UI_VIEW_LIMITS.addresses).optional();
const RevisionNumber = z.number().int().positive();

export const UiViewEventSchema = z.discriminatedUnion("type", [
  /**
   * The first event of every view: its id, the principal it belongs to, its title and revision 1,
   * in one event so a view never exists without a revision. The view starts as a draft with
   * revision 1 current, whoever wrote it.
   */
  base(
    "view.created",
    z.object({
      viewId: UiViewIdSchema,
      owner: RefId,
      title: UiViewTitleSchema,
      spec: UiSpecTextSchema,
      digest: UiSpecDigestSchema,
      note: UiViewNoteSchema.optional(),
    }),
  ),
  /**
   * A new revision. `number` is the one it must become (the latest plus one): a writer that read
   * an older view is refused with reason `revision-stale` instead of landing after a revision it
   * never saw. It never becomes current by itself, whoever wrote it.
   */
  base(
    "view.revised",
    z.object({
      number: RevisionNumber,
      spec: UiSpecTextSchema,
      digest: UiSpecDigestSchema,
      note: UiViewNoteSchema.optional(),
      /** Open comments this revision addresses; each is marked "addressed in revision n". */
      addresses: Addresses,
    }),
  ),
  /** A person made a revision current. A draft is kept by it. */
  base("view.activated", z.object({ revision: RevisionNumber })),
  /** A person kept a draft. */
  base("view.kept", z.object({})),
  /** A person pinned the view. A draft is kept by it. */
  base("view.pinned", z.object({})),
  base("view.unpinned", z.object({})),
  base("view.renamed", z.object({ title: UiViewTitleSchema })),
  /** A person's comment. Its id is this event's id. */
  base(
    "view.feedback.added",
    z.object({ revision: RevisionNumber, nodeId: RefId.optional(), text: UiViewFeedbackTextSchema }),
  ),
  base("view.feedback.resolved", z.object({ feedbackId: RefId })),
  /**
   * Final: nothing is appended after it. By a person, or by the daemon for a draft nobody kept
   * (`reason: "expired"`). The view is gone from the read model; removing its text from the stored
   * log is the purge below.
   */
  base("view.deleted", z.object({ reason: z.enum(["expired"]).optional() })),
  /**
   * An event emptied of its content, in the place of the event it was: same `id`, `seq`, `at` and
   * `author`, so the journal stays gap-free. Only the journal's own rewrites produce one; an
   * append never does. `was` names the event, and what is left is ids and numbers.
   *
   * Two rewrites write it. A **purge** of a deleted view empties every event that held text; its
   * `view.created` keeps the id and the owner and loses the title. A **compaction** of a live view
   * empties the revisions the quota already dropped; a compacted `view.created` keeps the title,
   * because the view is still there.
   */
  base(
    "view.redacted",
    z.discriminatedUnion("was", [
      z.object({
        was: z.literal("view.created"),
        viewId: UiViewIdSchema,
        owner: RefId,
        /** Present after a compaction, absent after a purge. */
        title: UiViewTitleSchema.optional(),
        purgedAt: z.string(),
      }),
      z.object({ was: z.literal("view.revised"), number: RevisionNumber, addresses: Addresses, purgedAt: z.string() }),
      z.object({ was: z.literal("view.renamed"), purgedAt: z.string() }),
      z.object({ was: z.literal("view.feedback.added"), revision: RevisionNumber, purgedAt: z.string() }),
    ]),
  ),
]);

export type UiViewEvent = z.infer<typeof UiViewEventSchema>;
export type UiViewEventType = UiViewEvent["type"];
export type UiViewEventOf<T extends UiViewEventType> = Extract<UiViewEvent, { type: T }>;

/** The events only the journal's own rewrites (purge, compaction) write. */
export type UiViewRewriteEventType = "view.redacted";

/** A journal entry before the store assigns id/seq/at. A redacted event is not one. */
export type UiViewEventInput = {
  [T in Exclude<UiViewEventType, UiViewRewriteEventType>]: {
    type: T;
    author: UiViewAuthor;
    payload: UiViewEventOf<T>["payload"];
  };
}[Exclude<UiViewEventType, UiViewRewriteEventType>];
