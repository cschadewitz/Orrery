/**
 * Hooks (#1942, experimental flag `hooks`; docs/hooks.md "Durability, concurrency and limits"): one
 * attempt of an observe delivery to an `http` hook, as the effect outbox (`EffectOutbox`, #1852)
 * keeps it. The intent is durable before the request is made; one outcome follows it.
 *
 * Both hold ids, digests, sizes and fixed codes only: never the URL, a header, a secret, the
 * envelope or anything the receiver answered.
 */
import { z } from "zod";
import { HookEventNameSchema } from "./events.js";

/** The kind of every hook effect. */
export const HOOK_HTTP_EFFECT_KIND = "hook.http" as const;

/**
 * Why an `http` hook failed, by fixed code (the runner's `HookHttpFailure`):
 * - `refused`: it could not be sent as given (a timeout outside its bounds, an envelope that is not
 *   deliverable or not this delivery's, a header Node refuses).
 * - `url-not-allowed`: the URL is not allowed now (`hookHttpUrlRefusal`), or a plain-http
 *   connection's peer was not a loopback address.
 * - `secret`: a secret it names in a header or as its signing key could not be delivered.
 * - `intent-unrecorded`: the durable intent could not be written, so nothing was sent.
 * - `untrusted`: the hook's trust record, read again as the last thing before the request, is not
 *   the one its trust check saw (revoked, re-trusted, or gone), so nothing was sent.
 * - `connect`: no connection was made; nothing was sent.
 * - `tls`: the TLS handshake failed (an untrusted or mismatched certificate included); nothing was
 *   sent. Never retried over plain http.
 * - `timeout`, `cancelled`: no whole answer in time, or the daemon stopping.
 * - `connection-lost`: the connection failed after it was made, before a whole answer.
 * - `redirect`: a 3xx answer. Redirects are never followed.
 * - `http-status`: any other status this hook's event does not take.
 * - `response-over-bound`: a body over 64 KiB.
 * - `response-invalid`: a gate's 200 body that is not empty or one JSON object.
 * - `decision-invalid`: one JSON object the event's decision schema refuses.
 */
export const HOOK_HTTP_FAILURES = [
  "refused",
  "url-not-allowed",
  "secret",
  "intent-unrecorded",
  "untrusted",
  "connect",
  "tls",
  "timeout",
  "cancelled",
  "connection-lost",
  "redirect",
  "http-status",
  "response-over-bound",
  "response-invalid",
  "decision-invalid",
] as const;
export type HookHttpFailure = (typeof HOOK_HTTP_FAILURES)[number];

const DeliveryId = z.string().regex(/^hd_[0-9A-HJKMNP-TV-Z]{26}$/);
const Attempt = z.number().int().min(1).max(99);
const Iso = z.string().datetime({ offset: true });

/** An attempt's effect id: its delivery's id and the attempt number. */
export function hookHttpEffectId(deliveryId: string, attempt: number): string {
  return `${deliveryId}.${attempt}`;
}

/** The intent: which delivery, which attempt, which hook and event, and the body's digest and size. */
export const HookHttpEffectIntentSchema = z
  .strictObject({
    v: z.literal(1),
    effectId: z.string().regex(/^hd_[0-9A-HJKMNP-TV-Z]{26}\.[1-9][0-9]?$/),
    kind: z.literal(HOOK_HTTP_EFFECT_KIND),
    deliveryId: DeliveryId,
    attempt: Attempt,
    hookRef: z.string().min(1).max(512),
    event: HookEventNameSchema,
    /** `sha256:` of the exact body sent. */
    bodyDigest: z.string().regex(/^sha256:[0-9a-f]{64}$/),
    bodyBytes: z.number().int().nonnegative(),
    createdAt: Iso,
  })
  .refine((intent) => intent.effectId === hookHttpEffectId(intent.deliveryId, intent.attempt), {
    error: "an effect id is its delivery id and attempt",
  });
export type HookHttpEffectIntent = z.infer<typeof HookHttpEffectIntentSchema>;

/**
 * The outcome of one attempt:
 * - `success`: a whole answer the event takes.
 * - `failed`: a whole answer it does not take, or nothing was sent after all (`connect`, `tls`, a
 *   plain-http peer that was not loopback, a timeout before connecting).
 * - `uncertain`: the request may have reached the receiver and no whole answer came back (a lost
 *   connection, a timeout after connecting, or the daemon stopped between the intent and its
 *   outcome, recorded by recovery as `interrupted`). Never success; the delivery's next attempt,
 *   under the same `Orrery-Delivery` id, is its only reconciliation.
 * - `held`: kept for the outbox's shape; hooks never write it. Every refusal that can come before
 *   the request (the URL, a secret) is made before the intent, so it leaves no effect at all.
 */
export const HookHttpEffectOutcomeSchema = z
  .strictObject({
    v: z.literal(1),
    effectId: z.string().min(1).max(64),
    kind: z.literal(HOOK_HTTP_EFFECT_KIND),
    outcome: z.enum(["success", "failed", "uncertain", "held"]),
    reason: z.enum([...HOOK_HTTP_FAILURES, "interrupted"]).optional(),
    /** The answer's status, when a whole one came. */
    httpStatus: z.number().int().min(100).max(599).optional(),
    /** The answer body's size in bytes, as read (at most one byte past the bound). */
    responseBytes: z.number().int().nonnegative().optional(),
    at: Iso,
  })
  .superRefine((outcome, ctx) => {
    if (outcome.outcome === "success" && outcome.reason !== undefined)
      ctx.addIssue({ code: "custom", path: ["reason"], message: "a success carries no reason" });
    if (outcome.outcome !== "success" && outcome.reason === undefined)
      ctx.addIssue({ code: "custom", path: ["reason"], message: "an outcome other than success says why" });
  });
export type HookHttpEffectOutcome = z.infer<typeof HookHttpEffectOutcomeSchema>;
