/**
 * The intake journal's daemon reads (#1852, protocol 2.80; experimental flag `feedback-triggers`).
 *
 * `intake.list` and `intake.get` are answered from an `IntakeReadSource`: a read-only view of the
 * intake journal and the protected payloads behind it. The source has no method that writes, and
 * this model calls nothing else, so a read never moves a consumer cursor, marks an event seen or
 * rebuilds a projection. Envelopes never carry the text or where it is kept (`payloadRef`); the
 * text is read only for `intake.get` with `payload: true`, and only when `mayReadPayload` says
 * the caller holds `artifacts.read` as well (server.ts decides that from the current credential).
 *
 * Feedback text is returned only for exactly what was asked, as it stands when the answer leaves:
 * - **Bound to identity.** The observation must be the requested `eventId` under the requested
 *   binding and that binding's repository, and the text must be the one the source verified against
 *   the observation's `contentDigest`. Any other answer from the source is refused, never shown.
 *   The binding is held to its `generation` as well as its id, so a binding removed and enrolled
 *   again under the same id is a different binding.
 * - **One snapshot at the disclosure boundary.** Reading the binding, the observation and
 *   protected storage takes time, during which a credential can be revoked, a binding unenrolled
 *   or rebound, or an observation compacted. After the text is read, the binding and the
 *   observation are read again in one `current` call, which the source answers from a single
 *   consistent state taken no earlier than the call: the binding must be at the same generation
 *   and the observation unchanged, both in that one state. That is the last await; then, with
 *   nothing awaited after it, `mayReadPayload` is asked again. A change refuses the call and no
 *   text is sent. A change the source commits after that state is taken is ordered after this
 *   read, as for any read. Envelope-only reads (`intake.list`, and `intake.get` without
 *   `payload`) never open protected storage and are not held to the text's rule.
 */
import { OrreryError, type FeedbackEvent } from "@orrery/core";
import {
  INTAKE_PAGE_DEFAULT,
  INTAKE_PAYLOAD_MAX,
  type IntakeEventView,
  type IntakeGetParams,
  type IntakeGetResult,
  type IntakeListParams,
  type IntakeListResult,
  type IntakePayloadView,
} from "@orrery/protocol";
import { authForbidden } from "./auth/errors.js";
import type { MethodContext } from "./methods.js";

/** One observation's feedback text, as protected storage holds it. */
export interface IntakePayload {
  /**
   * The digest protected storage verified this text against when it read it: the payload's name.
   * The model shows the text only when this is the observation's `contentDigest`.
   */
  contentDigest: string;
  body: string;
  path?: string | undefined;
  line?: number | undefined;
}

/** A binding as the intake reads hold it: its repository, and the generation it was read at. */
export interface IntakeBinding {
  /** The repository the binding watches, by provider id. */
  repositoryId: number;
  /**
   * Changes on every change to the binding, and never repeats for a binding id: a binding removed
   * and enrolled again under the same id has a different generation, though its revision restarts.
   */
  generation: string;
}

/** The binding and one of its observations, read together from one consistent state. */
export interface IntakeSnapshot {
  /** Absent when no such binding is in this workspace. */
  binding: IntakeBinding | undefined;
  /** Absent when the binding has no such observation. */
  event: FeedbackEvent | undefined;
}

/** What the reads need from the intake journal and protected storage, and nothing that writes. */
export interface IntakeReadSource {
  /** The binding, by id; absent when no such binding is in this workspace. */
  binding(bindingId: string): Promise<IntakeBinding | undefined>;
  /** The binding's observations with `observationSeq` above `after`, in order, at most `limit`. */
  events(bindingId: string, page: { after?: number | undefined; limit: number }): Promise<readonly FeedbackEvent[]>;
  /**
   * The binding and one observation (by Orrery's id) as they both stand at one moment, no earlier
   * than this call: one read of one consistent state, never two reads that something could change
   * between. The disclosure check of `intake.get` is decided on this answer alone.
   */
  current(bindingId: string, eventId: string): Promise<IntakeSnapshot>;
  /** The observation's text; absent when compaction removed it. */
  payload(event: FeedbackEvent): Promise<IntakePayload | undefined>;
}

export interface IntakeModelOptions {
  source: IntakeReadSource;
  /**
   * Whether this call's caller may read feedback text: `triggers.read` and `artifacts.read` on the
   * credential as it stands now, not as it stood when the call arrived. Synchronous, so the last
   * check and the answer have nothing between them.
   */
  mayReadPayload: (invocation: MethodContext) => boolean;
  now?: () => Date;
}

export interface IntakeModel {
  list(params: IntakeListParams): Promise<IntakeListResult>;
  get(params: IntakeGetParams, invocation: MethodContext): Promise<IntakeGetResult>;
}

/** The envelope as the wire shows it: no text and no storage reference. */
export function intakeEventView(event: FeedbackEvent): IntakeEventView {
  return {
    eventId: event.eventId,
    bindingId: event.source.bindingId,
    provider: event.source.provider,
    repositoryId: event.source.repositoryId,
    prNumber: event.subject.prNumber,
    prNodeId: event.subject.prNodeId,
    kind: event.kind,
    nativeId: event.nativeId,
    ...(event.reviewId !== undefined ? { reviewId: event.reviewId } : {}),
    ...(event.reviewState !== undefined ? { reviewState: event.reviewState } : {}),
    actor: { id: event.actor.id, login: event.actor.login, type: event.actor.type },
    observedAt: event.observedAt,
    observationSeq: event.observationSeq,
    headSha: event.headSha,
    contentDigest: event.contentDigest,
    state: event.state,
    ...(event.reason !== undefined ? { reason: event.reason } : {}),
    hasPayload: event.payloadRef !== undefined,
  };
}

/** The fields that make an observation the one that was read: unchanged, or the text is not sent. */
const sameObservation = (a: FeedbackEvent, b: FeedbackEvent | undefined): boolean =>
  b !== undefined &&
  a.eventId === b.eventId &&
  a.source.bindingId === b.source.bindingId &&
  a.source.repositoryId === b.source.repositoryId &&
  a.contentDigest === b.contentDigest &&
  a.payloadRef === b.payloadRef;

const changedDuringRead = (params: IntakeGetParams) =>
  new OrreryError("REVISION_STALE", "the observation or its trigger changed while its text was read; read it again", {
    bindingId: params.bindingId,
    eventId: params.eventId,
  });

const mismatch = (params: IntakeGetParams, what: string) =>
  new OrreryError("STORE_FORMAT", `the intake journal answered with ${what} other than the one asked for`, {
    reason: "identity-mismatch",
    bindingId: params.bindingId,
    eventId: params.eventId,
  });

function payloadView(payload: IntakePayload | undefined): IntakePayloadView {
  if (!payload) return { state: "gone" };
  // Protected storage bounds the text at write; a longer one is a store fault, not a truncation.
  if (payload.body.length > INTAKE_PAYLOAD_MAX)
    throw new OrreryError("STORE_FORMAT", "a feedback payload is over its bound", { reason: "payload-too-large" });
  return {
    state: "present",
    body: payload.body,
    ...(payload.path !== undefined ? { path: payload.path } : {}),
    ...(payload.line !== undefined ? { line: payload.line } : {}),
  };
}

export function intakeModel(options: IntakeModelOptions): IntakeModel {
  const { source } = options;
  const now = options.now ?? (() => new Date());
  const unknownBinding = (bindingId: string) =>
    new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${bindingId}' in this workspace`, { bindingId });
  const known = async (bindingId: string): Promise<IntakeBinding> => {
    const binding = await source.binding(bindingId);
    if (binding === undefined) throw unknownBinding(bindingId);
    return binding;
  };
  return {
    async list(params) {
      const asOf = now().toISOString();
      await known(params.bindingId);
      const limit = params.limit ?? INTAKE_PAGE_DEFAULT;
      // One more than the page, so a full page that ended the journal does not offer an empty next.
      const rows = await source.events(params.bindingId, { after: params.after, limit: limit + 1 });
      const page = rows.slice(0, limit);
      const last = page.at(-1);
      return {
        events: page.map(intakeEventView),
        ...(rows.length > limit && last ? { next: last.observationSeq } : {}),
        asOf,
      };
    },

    async get(params, invocation) {
      const asOf = now().toISOString();
      // Refused before anything is read, so a caller without the grant learns nothing from timing.
      if (params.payload && !options.mayReadPayload(invocation)) throw authForbidden();
      const { binding, event } = await source.current(params.bindingId, params.eventId);
      if (!binding) throw unknownBinding(params.bindingId);
      if (!event)
        throw new OrreryError("TRIGGER_NOT_FOUND", `no intake event '${params.eventId}' for this trigger`, {
          bindingId: params.bindingId,
          eventId: params.eventId,
        });
      if (
        event.eventId !== params.eventId ||
        event.source.bindingId !== params.bindingId ||
        event.source.repositoryId !== binding.repositoryId
      )
        throw mismatch(params, "an observation");
      if (!params.payload) return { event: intakeEventView(event), asOf };
      if (event.payloadRef === undefined) return { event: intakeEventView(event), payload: { state: "gone" }, asOf };

      const stored = await source.payload(event);
      if (stored && stored.contentDigest !== event.contentDigest) throw mismatch(params, "feedback text");
      const payload = payloadView(stored);
      // Everything above awaited. Read the binding and the observation again, together, in one
      // snapshot: the text goes only with the observation it was read for, under the binding it
      // was asked through, at the generation it was read at. This is the last await.
      const latest = await source.current(params.bindingId, params.eventId);
      if (!latest.binding || latest.binding.repositoryId !== binding.repositoryId)
        throw unknownBinding(params.bindingId);
      if (latest.binding.generation !== binding.generation || !sameObservation(event, latest.event))
        throw changedDuringRead(params);
      // The last check, with nothing awaited after it: the credential as it stands now.
      if (!options.mayReadPayload(invocation)) throw authForbidden();
      return { event: intakeEventView(event), payload, asOf };
    },
  };
}
