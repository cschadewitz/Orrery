/**
 * Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): the fixed
 * failure codes of the tool handlers, and one attempt of an observe delivery to an `mcp` hook as the
 * effect outbox (`EffectOutbox`, #1852) keeps it: the intent durable before the call, one outcome
 * after.
 *
 * Both hold ids, digests, sizes and fixed codes only: never the server's command, the arguments,
 * the tool's output or an error's message.
 */
import { z } from "zod";
import { HookEventNameSchema } from "./events.js";

/** The kind of an `mcp` hook's effect. */
export const HOOK_MCP_EFFECT_KIND = "hook.mcp" as const;

/**
 * Why an `mcp` or `orrery` hook failed, by fixed code:
 * - `refused`: it could not be called as given (a timeout outside its bounds, an envelope that is not
 *   this delivery's).
 * - `template-field-missing`: its template takes an envelope field this delivery's envelope lacks.
 * - `server-not-granted`: the trusting principal holds no current grant of the MCP server.
 * - `tool-not-allowed`: the operator tool is not a read tool, `cancel_run` or `pause`.
 * - `run-not-allowed`: the call would act on a run other than the one that triggered the hook, or
 *   the delivery has no run for a run tool to act on.
 * - `intent-unrecorded`: the durable intent could not be written, so nothing was called.
 * - `untrusted`: the hook's trust record, read again as the last thing before the call, is not the
 *   grant its trust check saw (revoked, re-trusted, or gone), so nothing was called.
 * - `connect`: the server could not be reached; nothing was called.
 * - `forbidden`: Orrery refused the operator call for the trusting principal (its credential or
 *   permission as it is now).
 * - `tool-error`: the tool answered with an error.
 * - `timeout`, `cancelled`: no answer in time, or the daemon stopping.
 * - `connection-lost`: the call may have reached the server and no answer came back.
 * - `response-over-bound`: the answer was over 64 KiB.
 */
export const HOOK_TOOL_FAILURES = [
  "refused",
  "template-field-missing",
  "server-not-granted",
  "tool-not-allowed",
  "run-not-allowed",
  "intent-unrecorded",
  "untrusted",
  "connect",
  "forbidden",
  "tool-error",
  "timeout",
  "cancelled",
  "connection-lost",
  "response-over-bound",
] as const;
export type HookToolFailure = (typeof HOOK_TOOL_FAILURES)[number];

const DeliveryId = z.string().regex(/^hd_[0-9A-HJKMNP-TV-Z]{26}$/);
const Attempt = z.number().int().min(1).max(99);
const Iso = z.string().datetime({ offset: true });
const EffectId = z.string().regex(/^hd_[0-9A-HJKMNP-TV-Z]{26}\.[1-9][0-9]?$/);

/** An attempt's effect id: its delivery's id and the attempt number. */
export function hookMcpEffectId(deliveryId: string, attempt: number): string {
  return `${deliveryId}.${attempt}`;
}

/**
 * The intent: which delivery, attempt, hook and event; the catalog server's id and the tool's name
 * (both the definition's, which the trust hash covers); the arguments' digest and size.
 */
export const HookMcpEffectIntentSchema = z
  .strictObject({
    v: z.literal(1),
    effectId: EffectId,
    kind: z.literal(HOOK_MCP_EFFECT_KIND),
    deliveryId: DeliveryId,
    attempt: Attempt,
    hookRef: z.string().min(1).max(512),
    event: HookEventNameSchema,
    server: z.string().min(1).max(128),
    tool: z.string().min(1).max(128),
    /** `sha256:` of the canonical JSON of the arguments sent. */
    inputDigest: z.string().regex(/^sha256:[0-9a-f]{64}$/),
    inputBytes: z.number().int().nonnegative(),
    createdAt: Iso,
  })
  .refine((intent) => intent.effectId === hookMcpEffectId(intent.deliveryId, intent.attempt), {
    error: "an effect id is its delivery id and attempt",
  });
export type HookMcpEffectIntent = z.infer<typeof HookMcpEffectIntentSchema>;

/**
 * The outcome of one attempt: `success` (the tool answered without an error), `failed` (it answered
 * with one, or nothing was called after all), `uncertain` (the call may have reached the server and
 * no answer came back, or the daemon stopped between the intent and its outcome: `interrupted`).
 * `held` is kept for the outbox's shape; hooks never write it.
 */
export const HookMcpEffectOutcomeSchema = z
  .strictObject({
    v: z.literal(1),
    effectId: z.string().min(1).max(64),
    kind: z.literal(HOOK_MCP_EFFECT_KIND),
    outcome: z.enum(["success", "failed", "uncertain", "held"]),
    reason: z.enum([...HOOK_TOOL_FAILURES, "interrupted"]).optional(),
    /** The answer's size in bytes (its canonical JSON), when one came; never the answer. */
    responseBytes: z.number().int().nonnegative().optional(),
    at: Iso,
  })
  .superRefine((outcome, ctx) => {
    if (outcome.outcome === "success" && outcome.reason !== undefined)
      ctx.addIssue({ code: "custom", path: ["reason"], message: "a success carries no reason" });
    if (outcome.outcome !== "success" && outcome.reason === undefined)
      ctx.addIssue({ code: "custom", path: ["reason"], message: "an outcome other than success says why" });
  });
export type HookMcpEffectOutcome = z.infer<typeof HookMcpEffectOutcomeSchema>;
