/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md): what a hook may answer, per event.
 *
 * A hook only ever makes Orrery stricter. There is no `allow` in any event's decisions:
 * `continue` (or no decision at all) means "no objection", and every other value is stronger.
 * Each event's values form a chain from `continue` up to its strongest value, which is what an
 * exit 2 means. A gate hook that fails resolves to its event's failure decision
 * (`hookFailureDecision`); for most gates that is the strongest value, unless the owner set
 * `onFailure: continue` where that is allowed. Observe events take only `continue`.
 */
import { z } from "zod";
import { HOOK_EVENTS, isHookFixedEvent, isHookGateEvent, type HookEventName, type HookGateEvent } from "./events.js";
import { HOOK_LIMITS } from "./limits.js";

/** Every decision value any event takes. `allow` is not one, on purpose. */
export const HOOK_DECISION_VALUES = ["continue", "ask", "deny", "block", "retry", "fail", "hold"] as const;
export type HookDecisionValue = (typeof HOOK_DECISION_VALUES)[number];

/** Each gate's decisions, weakest first. Every chain starts at `continue`. */
export const HOOK_GATE_DECISION_ORDER = {
  "run.admit": ["continue", "block"],
  "step.pre": ["continue", "block"],
  "prompt.pre": ["continue", "block"],
  "tool.pre": ["continue", "ask", "deny"],
  "permission.request": ["continue", "deny"],
  "step.completing": ["continue", "retry", "fail"],
  "memory.admitting": ["continue", "hold"],
} as const satisfies Record<HookGateEvent, readonly ["continue", ...HookDecisionValue[]]>;

/** The decisions `E` takes. An observe event takes only `continue`. */
export type HookEventDecision<E extends HookEventName> = E extends HookGateEvent
  ? (typeof HOOK_GATE_DECISION_ORDER)[E][number]
  : "continue";

const OBSERVE_ORDER = ["continue"] as const;

/** `event`'s decisions, weakest first. */
export function hookDecisionOrder<E extends HookEventName>(event: E): readonly HookEventDecision<E>[] {
  const order: readonly HookDecisionValue[] = isHookGateEvent(event) ? HOOK_GATE_DECISION_ORDER[event] : OBSERVE_ORDER;
  return order as readonly HookEventDecision<E>[];
}

/** `event`'s strongest decision: what an exit 2 from a command hook means there. */
export function strongestHookDecision<E extends HookEventName>(event: E): HookEventDecision<E> {
  const order = hookDecisionOrder(event);
  return order[order.length - 1]!;
}

/** What a gate hook may say about its own failure. Refused on observe events and fixed gates. */
export const HookOnFailureSchema = z.enum(["block", "continue"]);
export type HookOnFailure = z.infer<typeof HookOnFailureSchema>;

/**
 * The decision a failed hook counts as: it could not start, exited other than 0 or 2, was killed
 * at its timeout, wrote more than its output bound, wrote anything but one decision object this
 * event allows, or was not trusted.
 *
 * - `tool.pre`: `deny`, always.
 * - `permission.request`: `continue`, always: the ask reaches the person unchanged. A failed
 *   hook never denies it and never answers it.
 * - Every other gate: its strongest decision, or `continue` when the hook set `onFailure: continue`.
 * - Observe events: `continue`; the failure is recorded and blocks nothing.
 */
export function hookFailureDecision<E extends HookEventName>(
  event: E,
  onFailure?: HookOnFailure,
): HookEventDecision<E> {
  if (event === "permission.request") return "continue" as HookEventDecision<E>;
  if (!isHookGateEvent(event)) return "continue" as HookEventDecision<E>;
  if (!isHookFixedEvent(event) && onFailure === "continue") return "continue" as HookEventDecision<E>;
  return strongestHookDecision(event);
}

const utf8Bytes = (text: string): number => new TextEncoder().encode(text).length;

const reason = z.string().max(HOOK_LIMITS.reasonChars);

const decisionSchema = (event: HookEventName) => {
  const decision = z.enum(hookDecisionOrder(event) as [HookDecisionValue, ...HookDecisionValue[]]).optional();
  const extra =
    event === "prompt.pre"
      ? {
          context: z
            .string()
            .refine((text) => utf8Bytes(text) <= HOOK_LIMITS.contextBytes, {
              error: `context is at most ${HOOK_LIMITS.contextBytes} bytes of UTF-8`,
            })
            .optional(),
        }
      : event === "permission.request"
        ? { note: z.string().max(HOOK_LIMITS.noteChars).optional() }
        : {};
  const schema = z.strictObject({ decision, reason: reason.optional(), ...extra });
  return event === "step.completing"
    ? schema.refine((value) => value.decision !== "retry" || (value.reason ?? "").trim().length > 0, {
        error: "a retry needs a reason: it becomes the follow-up prompt",
        path: ["reason"],
      })
    : schema;
};

/**
 * The decision object a hook returns for each event: one JSON object on a command hook's stdout
 * or an HTTP hook's response body. Unknown fields, and fields another event takes, are refused,
 * so a hook that answers for the wrong event fails rather than being half-read.
 *
 * - `decision`: one of the event's values; absent means `continue`.
 * - `reason`: why, kept in the hook's record (at most 2,000 characters). Required with `retry`.
 * - `context` (`prompt.pre` only): text appended to the prompt in a labelled block.
 * - `note` (`permission.request` only): a note shown on the ask's card.
 */
export const HOOK_DECISION_SCHEMAS: Readonly<Record<HookEventName, z.ZodType<HookDecisionObject>>> = Object.fromEntries(
  HOOK_EVENTS.map((event) => [event, decisionSchema(event)]),
) as unknown as Record<HookEventName, z.ZodType<HookDecisionObject>>;

/** A decision as any event's schema accepts it; narrow `decision` with `HookEventDecision`. */
export interface HookDecisionObject {
  readonly decision?: HookDecisionValue | undefined;
  readonly reason?: string | undefined;
  readonly context?: string | undefined;
  readonly note?: string | undefined;
}

/** The decision object `event` accepts. */
export type HookDecision<E extends HookEventName> = Omit<HookDecisionObject, "decision" | "context" | "note"> & {
  readonly decision?: HookEventDecision<E> | undefined;
} & (E extends "prompt.pre" ? { readonly context?: string | undefined } : unknown) &
  (E extends "permission.request" ? { readonly note?: string | undefined } : unknown);

/** The schema for `event`'s decision object. */
export function hookDecisionSchema<E extends HookEventName>(event: E): z.ZodType<HookDecision<E>> {
  return HOOK_DECISION_SCHEMAS[event] as z.ZodType<HookDecision<E>>;
}
