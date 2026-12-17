/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): the delivery-ready boundary, the last
 * check an envelope passes before it leaves Orrery. `HookEnvelopeSchema` says what an envelope may
 * hold; this says whether one may be sent:
 *
 * - **Redacted**: `limits.redacted` is `true`, the literal. An envelope whose strings have not all
 *   passed the run's secret redaction is never deliverable.
 * - **Mode**: a `summary` envelope carries no content text and no absolute path (its payload is
 *   `HOOK_SUMMARY_PAYLOAD_SCHEMAS`); only `payloadMode: full` may.
 * - **Bounded**: its canonical JSON (`canonicalHookJson`) is at most `hookEnvelopeByteLimit` UTF-8
 *   bytes: `HOOK_LIMITS.envelopeBytes` for `summary`, `envelopeFullBytes` for `full`.
 * - **Exact bytes**: given bytes, they must be one UTF-8 JSON document that is already the
 *   canonical JSON of what it parses to, so the bytes measured are the bytes sent.
 *
 * Every sender (the envelope builder, the command runner, the HTTP sender) runs it last and sends
 * only the bytes it returns. Pure: no clock, no file, no environment, no Node built-ins.
 */
import { z } from "zod";
import { canonicalHookJson } from "./canonical.js";
import { HOOK_EVENTS, type HookEventName } from "./events.js";
import { HookEnvelopeLimitsSchema, hookEnvelopeSchema } from "./envelope.js";
import { HOOK_LIMITS } from "./limits.js";
import type { HookPayloadMode } from "./payloads.js";

/** An envelope's most UTF-8 bytes, as canonical JSON, in each payload mode. */
export function hookEnvelopeByteLimit(mode: HookPayloadMode): number {
  return mode === "full" ? HOOK_LIMITS.envelopeFullBytes : HOOK_LIMITS.envelopeBytes;
}

/** `limits` of a deliverable envelope: every string from the run has passed redaction. */
export const HookDeliveryLimitsSchema = HookEnvelopeLimitsSchema.extend({
  redacted: z.literal(true, {
    error: "an envelope leaves Orrery only once every string from the run has been redacted",
  }),
});

const utf8 = new TextEncoder();

/** An envelope's bytes: its canonical JSON in UTF-8. */
export function serializeHookEnvelope(envelope: unknown): Uint8Array {
  return utf8.encode(canonicalHookJson(envelope));
}

const withinBound = (envelope: { payloadMode: HookPayloadMode }, ctx: z.core.$RefinementCtx) => {
  const bytes = serializeHookEnvelope(envelope).length;
  const bound = hookEnvelopeByteLimit(envelope.payloadMode);
  if (bytes > bound)
    ctx.addIssue({
      code: "custom",
      path: [],
      message: `the envelope is ${bytes} bytes as canonical JSON; a ${envelope.payloadMode} envelope is at most ${bound}`,
    });
};

const deliverable = <E extends HookEventName>(event: E) => hookEnvelopeSchema(event, HookDeliveryLimitsSchema);
type EventDeliverySchema<E extends HookEventName> = ReturnType<typeof deliverable<E>>;

/** One deliverable envelope schema per event, byte bound included. */
export const HOOK_DELIVERY_ENVELOPE_SCHEMAS = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, deliverable(event).superRefine(withinBound)]),
) as { readonly [E in HookEventName]: EventDeliverySchema<E> };

/** Any envelope that may be sent: redacted, true to its payload mode, within its byte bound. */
export const HookDeliveryEnvelopeSchema = z
  .discriminatedUnion(
    "event",
    HOOK_EVENTS.map((event) => deliverable(event)) as unknown as [
      EventDeliverySchema<HookEventName>,
      ...EventDeliverySchema<HookEventName>[],
    ],
  )
  .superRefine(withinBound);
export type HookDeliveryEnvelope = z.infer<typeof HookDeliveryEnvelopeSchema>;

/** A deliverable envelope and the exact bytes to send, or why there are none. */
export type HookDeliveryCheck =
  | { ok: true; envelope: HookDeliveryEnvelope; bytes: Uint8Array }
  | {
      ok: false;
      /** Each problem names a field by its path, never its value. */
      problems: string[];
    };

/**
 * Check `input`, an envelope's bytes or the envelope itself, at the delivery boundary. On success
 * `bytes` are what to send: the bytes given, or the envelope's canonical JSON.
 */
export function checkDeliverableHookEnvelope(input: unknown): HookDeliveryCheck {
  let value = input;
  let given: string | undefined;
  if (input instanceof Uint8Array) {
    try {
      given = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(input);
      value = JSON.parse(given);
    } catch {
      return { ok: false, problems: ["the envelope's bytes are not one JSON document in UTF-8"] };
    }
  }
  const result = HookDeliveryEnvelopeSchema.safeParse(value);
  if (!result.success)
    return {
      ok: false,
      problems: result.error.issues.map(
        (issue) => `${issue.path.map(String).join(".") || "(envelope)"}: ${issue.message}`,
      ),
    };
  const canonical = canonicalHookJson(result.data);
  if (given !== undefined && given !== canonical)
    return { ok: false, problems: ["the envelope's bytes are not its canonical JSON (sorted keys, no whitespace)"] };
  return {
    ok: true,
    envelope: result.data,
    bytes: given !== undefined ? (input as Uint8Array) : utf8.encode(canonical),
  };
}

/** Why an envelope may not be sent. */
export class HookEnvelopeUndeliverableError extends Error {
  override readonly name = "HookEnvelopeUndeliverableError";
  constructor(readonly problems: readonly string[]) {
    super(`the hook envelope may not be sent: ${problems.join("; ")}`);
  }
}

/** `checkDeliverableHookEnvelope`, throwing `HookEnvelopeUndeliverableError` instead of returning no bytes. */
export function assertDeliverableHookEnvelope(input: unknown): { envelope: HookDeliveryEnvelope; bytes: Uint8Array } {
  const check = checkDeliverableHookEnvelope(input);
  if (!check.ok) throw new HookEnvelopeUndeliverableError(check.problems);
  return { envelope: check.envelope, bytes: check.bytes };
}
