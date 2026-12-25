/**
 * Hooks in the run log (#1938, protocol 2.131; experimental flag `hooks`, docs/hooks.md
 * "Observability"): the `hook.ran` event's payload, and the entry an `agent.permission` rule carries
 * for each hook that made its decision stricter.
 *
 * **Fixed codes and ids only.** Like the hook journal, these hold the hook's reference and id, the
 * event's name, the delivery's id, attempt numbers, an outcome, a fixed reason code, completion,
 * exit code and duration. Never an envelope, a hook's stdout or stderr, a reason or note a hook
 * wrote, or an error's message: the run log reaches every reader and export of the run. A reason
 * code is code-shaped (no spaces, at most 64 characters), so it cannot carry a sentence.
 *
 * This file imports nothing from `../hooks/`: that folder's bounds import this one's module
 * (`TOOL_BODY_MAX_CHARS`), and the cycle would leave them unset. The event names and decisions
 * here are the hooks contract's (`HOOK_EVENTS`, `HOOK_DECISION_VALUES`); a test holds them equal.
 */
import { z } from "zod";

/**
 * A hook's reference: `daemon/<id>`, `workflow/<workflowId>/<id>` or
 * `node/<workflowId>/<nodeId>/<id>` (`hookRef` in `../hooks/ref.ts`). Unique in a daemon.
 */
export const HookRefSchema = z
  .string()
  .max(512)
  .regex(/^(?:daemon|workflow|node)(?:\/[A-Za-z0-9_-]+){1,3}$/, "a hook reference");

/** A hook's own id, unique only within its scope's list (`HookIdSchema`). */
export const HookRanIdSchema = z
  .string()
  .max(64)
  .regex(/^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/, "a hook id");

/** A lifecycle event's name (`HOOK_EVENTS`). */
export const HookRanEventNameSchema = z
  .string()
  .max(64)
  .regex(/^[a-z]+(?:\.[a-z]+)+$/, "a hook event name");

/** Every decision any hook event takes (`HOOK_DECISION_VALUES`). There is no `allow`. */
export const HOOK_RAN_DECISIONS = ["continue", "ask", "deny", "block", "retry", "fail", "hold"] as const;

/** A fixed reason code: Orrery's own, never text a hook or an error wrote. */
export const HookReasonCodeSchema = z
  .string()
  .max(64)
  .regex(/^[A-Za-z][A-Za-z0-9_-]*$/, "a reason code");

/** How one hook run ended, as the run log shows it (docs/hooks.md "Observability"). */
export const HOOK_RAN_OUTCOMES = ["ok", "blocked", "failed", "timeout", "skipped"] as const;
export type HookRanOutcome = (typeof HOOK_RAN_OUTCOMES)[number];

/**
 * What the end of a command hook still assures when it was only `observed` (#2073). `job`: Windows
 * showed the hook's Job Object with no process left and its pipes closed. That covers every process
 * in the job, not one the hook was written to start under a process outside it, so it is not the
 * `verified` of a Linux pid namespace.
 */
export const HookAssuranceSchema = z.enum(["job"]);
export type HookAssurance = z.infer<typeof HookAssuranceSchema>;

export const HookRanPayloadSchema = z.object({
  /** The hook's reference, which names it uniquely. */
  hookRef: HookRefSchema,
  /** Its id as declared. */
  hookId: HookRanIdSchema,
  /** The lifecycle event it ran for. */
  event: HookRanEventNameSchema,
  /** The delivery's id (`hd_` and 26 base32 digits): the same on every attempt and redelivery. */
  deliveryId: z.string().regex(/^hd_[0-9A-HJKMNP-TV-Z]{26}$/),
  /** The step the event was about, when it was about one. */
  stepRunId: z.string().optional(),
  /** The hook's handler kind; absent when the hook could no longer be found (removed, no context). */
  handler: z.enum(["command", "http", "mcp", "orrery"]).optional(),
  outcome: z.enum(HOOK_RAN_OUTCOMES),
  /** What the hook's answer counted as, at a gate. Absent for an observe event, which takes only `continue`. */
  decision: z.enum(HOOK_RAN_DECISIONS).optional(),
  /** Why it failed or was skipped, by fixed code (the hook journal's, or a gate's `HOOK_GATE_*`). */
  reasonCode: HookReasonCodeSchema.optional(),
  /** Attempts started; 0 when it was skipped before one. */
  attempts: z.number().int().nonnegative(),
  /** Whether the hook may have seen this delivery before (an attempt after the first). */
  redelivery: z.literal(true).optional(),
  /** What was shown of the end of everything the hook started (the runner's `completion`). */
  completion: z.enum(["verified", "observed", "unknown", "not-started"]).optional(),
  /** What an `observed` end still assures (protocol 2.184). A reader without it sees `observed` alone. */
  assurance: HookAssuranceSchema.optional(),
  exitCode: z.number().int().nullable().optional(),
  durationMs: z.number().int().nonnegative().optional(),
});
export type HookRanPayload = z.infer<typeof HookRanPayloadSchema>;

/**
 * A hook that made a permission decision stricter (`agent.permission.rule.hooks`): which hook,
 * and what it said. Only `ask` and `deny`: a hook never loosens a decision.
 */
export const HookStricterEntrySchema = z.object({
  hookRef: HookRefSchema,
  hookId: HookRanIdSchema,
  decision: z.enum(["ask", "deny"]),
});
export type HookStricterEntry = z.infer<typeof HookStricterEntrySchema>;

/** The most hooks that run at one gate (`HOOK_LIMITS.hooksPerGate`). */
export const HOOK_RAN_HOOKS_PER_GATE = 8;
