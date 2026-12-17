/**
 * Hooks (#1936, experimental flag `hooks`; docs/hooks.md): the envelope builder. It turns one
 * lifecycle event (#1932) and the context it happened in into the exact bytes one hook receives:
 * version 1 of `HookEnvelope`, redacted of the run's secrets, bounded, as canonical JSON.
 *
 * - **Redacted**: every string from the run passes the run's own `RunContext.redactSecrets`, the
 *   redaction its log, logger and tool telemetry use (`envelope-fields.ts` says field by field).
 *   The daemon's identity, the hook's and the delivery's ids and the event's time are Orrery's
 *   own, not text from the run, and go as they are. A content length and digest are computed here
 *   from the redacted text, never taken from the event: content that arrives without its text is
 *   left out (or, where the contract requires it, refused), because nothing here could show what
 *   it was taken from. `limits.redacted` is the builder's own statement, written only once every
 *   value it emits has come through that walk; no producer's word is taken for it.
 * - **Store values stay inside**: `artifact.recorded`'s store digest, which a lifecycle event
 *   carries, is never sent (`LIFECYCLE_ONLY`): it was taken from the content as stored, apart from
 *   this builder's redaction, so nothing here can say it describes what a hook may see.
 * - **Bounded**: text fields are cut to the run log's bound with their length; the whole document
 *   is at most `HOOK_LIMITS.envelopeBytes` (`envelopeFullBytes` under `payload: full`), reached by
 *   leaving values out whole, never by cutting one (`envelope-bounds.ts`). Everything cut or left
 *   out is named in `limits.truncated`.
 * - **Canonical**: keys sorted, no insignificant whitespace (`canonicalHookJson`), so the same
 *   event and context always give the same bytes, and a redelivery is byte-for-byte the first
 *   delivery.
 * - **Moded**: `payloadMode` is the hook's `payload` setting (absent is `summary`), and the
 *   payload is built to it: a summary envelope has no content text and no absolute path.
 * - **Checked**: the result is parsed by the event's own strict envelope schema, so nothing the
 *   contract does not list (configuration text, a credential id, a token, a sidecar digest) can
 *   reach a hook through it. Last of all, the exact bytes pass the contract's delivery-ready check
 *   (`checkDeliverableHookEnvelope`: redacted, true to the payload mode, within the byte bound,
 *   canonical); bytes that fail it are never returned.
 *
 * Nothing calls it yet; the dispatcher (#1937) will, with the flag on.
 */
import {
  HOOK_ENVELOPE_SCHEMAS,
  HOOK_ENVELOPE_VERSION,
  HookEnvelopeDaemonSchema,
  HookEnvelopeRunSchema,
  HookEnvelopeStepSchema,
  HOOK_FULL_PAYLOAD_SCHEMAS,
  OrreryError,
  checkDeliverableHookEnvelope,
  hookEnvelopeByteLimit,
  serializeHookEnvelope,
  type HookDeliveryEnvelope,
  type HookEventName,
  type HookPayloadMode,
  type LifecycleEvent,
} from "@orrery/core";
import type { z } from "zod";
import type { RunContext } from "../run-context.js";
import { boundEnvelope } from "./envelope-bounds.js";
import { prepareField, type FieldOptions, type Omissible, type SchemaNode } from "./envelope-fields.js";

export type HookEnvelopeDaemon = z.infer<typeof HookEnvelopeDaemonSchema>;
export type HookEnvelopeRun = z.infer<typeof HookEnvelopeRunSchema>;
export type HookEnvelopeStep = z.infer<typeof HookEnvelopeStepSchema>;

/** The run's secret redaction: a `RunContext`, or anything with its `redactSecrets`. */
export type HookEnvelopeRedaction = Pick<RunContext, "redactSecrets">;

/** Everything about one delivery that is not in the lifecycle event. */
export interface HookEnvelopeContext {
  /** The hook, and its `payload` setting; absent is `summary`. */
  hook: { id: string; payload?: HookPayloadMode | undefined };
  /** Stable across redeliveries of one delivery. */
  delivery: { id: string; redelivery: boolean };
  daemon: HookEnvelopeDaemon;
  /** The workspace's root, absolute. Paths inside it become relative to it. */
  workspaceRoot: string;
  /**
   * The event's paths are on another host than the daemon's (#1947: an agent on an SSH host), and
   * `workspaceRoot` is the workspace there. A path outside it is `<outside>` in every payload mode.
   */
  remotePaths?: boolean | undefined;
  /**
   * The run and step the event belongs to, and the run's redaction. Required exactly when the
   * event names a run (`runId`), and `step` exactly when it names a step (`stepRunId`); the ids
   * must agree. An event outside any run carries no text from a run, so there is nothing of a
   * run's to redact.
   */
  run?: { run: HookEnvelopeRun; step?: HookEnvelopeStep | undefined; secrets: HookEnvelopeRedaction } | undefined;
}

/** The envelope's bytes, or why there are none. */
export type HookEnvelopeResult =
  | {
      ok: true;
      /** The envelope as the delivery-ready check parsed it. */
      envelope: HookDeliveryEnvelope;
      /** Its canonical JSON, UTF-8: what the hook receives, at most the bound, checked last. */
      bytes: Uint8Array;
    }
  | {
      ok: false;
      /** Still over the bound with every value that may be left out left out. Nothing is sent. */
      problem: "too-large";
      /** The smallest size reached, and the bound, in bytes. */
      bytes: number;
      bound: number;
    };

/**
 * Payload members a lifecycle event carries and no envelope does. `artifact.recorded`'s `digest`
 * is the artifact store's digest of the content as stored: taken inside Orrery, before and apart
 * from the redaction this builder applies, so nothing here can show that it describes what a hook
 * may see, and a digest of content a hook may not see could confirm a guess at it. The contract
 * leaves the field optional on an envelope; there is no verified final-redaction path to fill it
 * yet. Adding one needs a typed trusted construction (a digest only that path can make, as
 * `contentField` makes content digests from the text it redacted), never a string a producer
 * hands over. Until then it is dropped before the walk, and not listed in `limits.truncated`:
 * it was never part of an envelope to cut.
 */
const LIFECYCLE_ONLY: { readonly [E in HookEventName]?: readonly string[] } = { "artifact.recorded": ["digest"] };

/** `payload` without the members of `event` that never leave Orrery (`LIFECYCLE_ONLY`). */
function envelopePayload(event: HookEventName, payload: object): object {
  const inside = LIFECYCLE_ONLY[event];
  if (!inside) return payload;
  return Object.fromEntries(Object.entries(payload).filter(([key]) => !inside.includes(key)));
}

/** The envelope's bound in UTF-8 bytes for a hook with this `payload` setting (`hookEnvelopeByteLimit`). */
export function hookEnvelopeBound(payload: HookPayloadMode | undefined): number {
  return hookEnvelopeByteLimit(payload ?? "summary");
}

/** Build the envelope one hook receives for `event`. Pure apart from the run's redaction. */
export function buildHookEnvelope(event: LifecycleEvent, context: HookEnvelopeContext): HookEnvelopeResult {
  const runId = "runId" in event ? event.runId : undefined;
  const stepRunId = "stepRunId" in event ? event.stepRunId : undefined;
  const scope = context.run;
  if ((runId === undefined) !== (scope === undefined) || (scope && scope.run.id !== runId))
    throw new OrreryError("INTERNAL", `a ${event.name} envelope needs the context of exactly the run its event names`);
  if ((stepRunId === undefined) !== (scope?.step === undefined) || (scope?.step && scope.step.id !== stepRunId))
    throw new OrreryError("INTERNAL", `a ${event.name} envelope needs the context of exactly the step its event names`);

  const redact = scope ? (text: string) => scope.secrets.redactSecrets(text) : (text: string) => text;
  const payloadMode: HookPayloadMode = context.hook.payload ?? "summary";
  const truncated: string[] = [];
  const omissible: Omissible[] = [];
  const options: FieldOptions = {
    full: payloadMode === "full",
    workspaceRoot: context.workspaceRoot,
    remotePaths: context.remotePaths === true,
    redact,
    truncated,
    omissible,
  };
  const field = (value: unknown, schema: unknown, path: string) =>
    prepareField(value, schema as SchemaNode, path, options);

  // Everything from the run goes through the walk first: redacted, cut, and content digested here.
  // The walk follows the envelope's full payload schema, whose content nodes it knows; a summary
  // payload is the same walk with content text left off (`FieldOptions.full`).
  const run = scope ? field(scope.run, HookEnvelopeRunSchema, "run") : undefined;
  const step = scope?.step ? field(scope.step, HookEnvelopeStepSchema, "step") : undefined;
  const payload = field(envelopePayload(event.name, event.payload), HOOK_FULL_PAYLOAD_SCHEMAS[event.name], "payload");
  const envelope: Record<string, unknown> = {
    version: HOOK_ENVELOPE_VERSION,
    event: event.name,
    payloadMode,
    hookId: context.hook.id,
    deliveryId: context.delivery.id,
    redelivery: context.delivery.redelivery,
    at: event.at,
    daemon: context.daemon,
    ...(run === undefined ? {} : { run }),
    ...(step === undefined ? {} : { step }),
    payload,
    // Only now, with every value above prepared by the walk, does the builder say so.
    limits: { truncated, redacted: true },
  };

  check(HOOK_ENVELOPE_SCHEMAS[event.name], envelope, event.name, redact);
  const bound = hookEnvelopeByteLimit(payloadMode);
  const size = boundEnvelope(omissible, truncated, bound, () => serializeHookEnvelope(envelope).length);
  if (size > bound) return { ok: false, problem: "too-large", bytes: size, bound };
  // The last check, on the exact bytes: whatever fails it, no bytes leave.
  const delivery = checkDeliverableHookEnvelope(serializeHookEnvelope(envelope));
  if (!delivery.ok)
    throw new OrreryError(
      "INTERNAL",
      `a ${event.name} envelope is not deliverable: ${delivery.problems.map((problem) => redact(problem)).join("; ")}`,
    );
  return { ok: true, envelope: delivery.envelope, bytes: delivery.bytes };
}

/**
 * `envelope` parsed by its event's schema. A failure is Orrery's own fault (a producer put a field
 * on the event that the contract does not list, or left one out), so it throws, naming only the
 * fields, redacted, never their values.
 */
function check(schema: z.ZodType, envelope: unknown, event: string, redact: (text: string) => string): void {
  const result = schema.safeParse(envelope);
  if (result.success) return;
  const paths = result.error.issues.flatMap((issue) =>
    issue.code === "unrecognized_keys" ? issue.keys.map((key) => [...issue.path, key]) : [issue.path],
  );
  const fields = [...new Set(paths.map((path) => redact(path.map(String).join(".") || "(root)")))];
  throw new OrreryError("INTERNAL", `a ${event} envelope does not match its contract at: ${fields.join(", ")}`);
}
