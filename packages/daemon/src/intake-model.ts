/**
 * The intake journal's daemon reads (#1852, protocol 2.80; incubating flag `feedback-triggers`).
 *
 * `intake.list` and `intake.get` are answered from an `IntakeReadSource`: a read-only view of the
 * intake journal and the protected payloads behind it. The source has no method that writes, and
 * this model calls nothing else, so a read never moves a consumer cursor, marks an event seen or
 * rebuilds a projection. Envelopes never carry the text or where it is kept (`payloadRef`); the
 * text is read only for `intake.get` with `payload: true`, and only when `mayReadPayload` says
 * the caller holds `artifacts.read` as well (server.ts decides that from the current credential).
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
  body: string;
  path?: string | undefined;
  line?: number | undefined;
}

/** What the reads need from the intake journal and protected storage, and nothing that writes. */
export interface IntakeReadSource {
  /** Whether the binding exists in this workspace. */
  hasBinding(bindingId: string): Promise<boolean>;
  /** The binding's observations with `observationSeq` above `after`, in order, at most `limit`. */
  events(bindingId: string, page: { after?: number | undefined; limit: number }): Promise<readonly FeedbackEvent[]>;
  /** One observation, by Orrery's id. */
  event(bindingId: string, eventId: string): Promise<FeedbackEvent | undefined>;
  /** The observation's text; absent when compaction removed it. */
  payload(event: FeedbackEvent): Promise<IntakePayload | undefined>;
}

export interface IntakeModelOptions {
  source: IntakeReadSource;
  /** Whether this call's caller may read feedback text: `artifacts.read`, as of now. */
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
  const known = async (bindingId: string) => {
    if (!(await source.hasBinding(bindingId)))
      throw new OrreryError("TRIGGER_NOT_FOUND", `no feedback trigger '${bindingId}' in this workspace`, { bindingId });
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
      await known(params.bindingId);
      const event = await source.event(params.bindingId, params.eventId);
      if (!event)
        throw new OrreryError("TRIGGER_NOT_FOUND", `no intake event '${params.eventId}' for this trigger`, {
          bindingId: params.bindingId,
          eventId: params.eventId,
        });
      return {
        event: intakeEventView(event),
        ...(params.payload
          ? { payload: event.payloadRef === undefined ? { state: "gone" } : payloadView(await source.payload(event)) }
          : {}),
        asOf,
      };
    },
  };
}
