/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the envelope, version 1. It is the one
 * JSON document a hook receives: on a command hook's stdin, as an HTTP hook's request body. One
 * shape per event, told apart by `event`; `run` and `step` are present, optional or absent as
 * `HOOK_EVENT_CONTEXT` says. A field this version does not list is refused, so nothing reaches a
 * hook by accident. A later version adds a member to the union under a new `version`; version 1
 * never changes meaning.
 *
 * Each event's envelope is itself a union on `payloadMode`, the hook's `payload` setting: a
 * `summary` envelope's payload is `HOOK_SUMMARY_PAYLOAD_SCHEMAS`, which has nowhere to put content
 * text or an absolute path, and only a `full` envelope (`HOOK_FULL_PAYLOAD_SCHEMAS`) may carry
 * either. In neither mode is `artifact.recorded`'s store digest required, as it is on a lifecycle
 * event. This schema says what an envelope may hold; whether one may leave Orrery (redacted,
 * within its byte bound) is `delivery.ts`'s.
 */
import { z } from "zod";
import { HOOK_EVENT_CONTEXT, HOOK_EVENTS, type HookContextPresence, type HookEventName } from "./events.js";
import { HOOK_FULL_PAYLOAD_SCHEMAS, HOOK_SUMMARY_PAYLOAD_SCHEMAS, type HookPayloadMode } from "./payloads.js";

export const HOOK_ENVELOPE_VERSION = 1;

const id = z.string().min(1);

/** The daemon that ran the hook. */
export const HookEnvelopeDaemonSchema = z.strictObject({
  instanceId: id,
  workspaceId: id,
  orreryVersion: id,
  /** The daemon's protocol version, `<major>.<minor>`. */
  protocol: z.string().regex(/^\d+\.\d+$/, "a protocol version is <major>.<minor>"),
});

/** The run the event belongs to. For `run.admit`, the run being admitted. */
export const HookEnvelopeRunSchema = z.strictObject({
  id,
  rootRunId: id,
  workflowId: id,
  workflowVersion: id,
});

/** The step the event belongs to. `agentId` and `hostId` are absent for a step with no agent. */
export const HookEnvelopeStepSchema = z.strictObject({
  id,
  nodeId: id,
  nodeType: id,
  attempt: z.number().int().positive(),
  agentId: id.optional(),
  hostId: id.optional(),
});

/** What building the envelope did to it: the fields it cut, and whether it redacted strings. */
export const HookEnvelopeLimitsSchema = z.strictObject({
  /** Paths of the fields cut to their bound, such as `payload.title`. */
  truncated: z.array(z.string().min(1)),
  /** True once every string from the run has passed the run's secret redaction. */
  redacted: z.boolean(),
});

const context = <T extends z.ZodType>(presence: HookContextPresence, schema: T) =>
  presence === "required" ? { schema } : presence === "optional" ? { schema: schema.optional() } : undefined;

/** One event's envelope in one payload mode, with `limits` as given (`delivery.ts` narrows it). */
export const hookEnvelopeMember = <
  E extends HookEventName,
  M extends HookPayloadMode,
  L extends z.ZodType = typeof HookEnvelopeLimitsSchema,
>(
  event: E,
  mode: M,
  limits: L = HookEnvelopeLimitsSchema as unknown as L,
) => {
  const { run, step } = HOOK_EVENT_CONTEXT[event];
  const runField = context(run, HookEnvelopeRunSchema);
  const stepField = context(step, HookEnvelopeStepSchema);
  const payload = (
    mode === "summary" ? HOOK_SUMMARY_PAYLOAD_SCHEMAS[event] : HOOK_FULL_PAYLOAD_SCHEMAS[event]
  ) as M extends "summary" ? (typeof HOOK_SUMMARY_PAYLOAD_SCHEMAS)[E] : (typeof HOOK_FULL_PAYLOAD_SCHEMAS)[E];
  return z.strictObject({
    version: z.literal(HOOK_ENVELOPE_VERSION),
    event: z.literal(event),
    /** The hook's `payload` setting, which decides what `payload` may hold. */
    payloadMode: z.literal(mode),
    hookId: id,
    /** Stable across redeliveries of the same delivery, so a receiver can drop a duplicate. */
    deliveryId: id,
    /** True when this delivery was sent before and its outcome was not recorded. */
    redelivery: z.boolean(),
    /** When the event happened, by Orrery's clock. */
    at: z.string().datetime({ offset: true }),
    daemon: HookEnvelopeDaemonSchema,
    ...(runField ? { run: runField.schema } : {}),
    ...(stepField ? { step: stepField.schema } : {}),
    payload,
    limits,
  });
};

/** One event's envelope: a `summary` member and a `full` member, told apart by `payloadMode`. */
export const hookEnvelopeSchema = <E extends HookEventName, L extends z.ZodType = typeof HookEnvelopeLimitsSchema>(
  event: E,
  limits: L = HookEnvelopeLimitsSchema as unknown as L,
) =>
  z.discriminatedUnion("payloadMode", [
    hookEnvelopeMember(event, "summary", limits),
    hookEnvelopeMember(event, "full", limits),
  ]);

type EventEnvelopeSchema<E extends HookEventName> = ReturnType<typeof hookEnvelopeSchema<E>>;

/** One envelope schema per event. */
export const HOOK_ENVELOPE_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, hookEnvelopeSchema(event)]),
) as { readonly [E in HookEventName]: EventEnvelopeSchema<E> };

/** Any version 1 envelope. */
export const HookEnvelopeSchema = z.discriminatedUnion(
  "event",
  HOOK_EVENTS.map((event) => HOOK_ENVELOPE_SCHEMAS[event]) as unknown as [
    EventEnvelopeSchema<HookEventName>,
    ...EventEnvelopeSchema<HookEventName>[],
  ],
);
export type HookEnvelope = z.infer<typeof HookEnvelopeSchema>;
