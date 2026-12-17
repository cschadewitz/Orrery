/**
 * The operator's live session methods (2.86, #1887; incubating flag `coordinator`): read a running
 * step's agent session, and put a person's words or one setting in front of it, over the existing
 * `runs.liveSession` and `runs.controlSession` (#1144, #1181, #1174).
 *
 * - `operator.liveSession` (`runs.read`): the step's live session, or `session: null` with
 *   `absent` saying why there is none here and what does work instead.
 * - `operator.controlSession` (`runs.control` and `runs.read`): one control, `steer` (as `text`),
 *   `model`, `effort` or `stop-task`. Never `permission-mode` and never the MCP kinds: those stay
 *   with a person in the app, so the schema here does not carry them. A message that could not be
 *   delivered is an answer (`applied: false`, `delivery.outcome: "not-deliverable"` with the
 *   reason), not an error; a control the route refused while applying it is an error. A grant
 *   changed after the control was dispatched answers the auth error with
 *   `details: { dispatched: true, outcome: "unknown" }`: the control may have taken effect.
 *
 * Both check the operator target, then call the guarded run methods as the caller, so the caller's
 * current grant and its sight of the exact run decide, as for every operator method. `delivery`
 * is what the route answered and never more: `steered` only when the agent confirmed the turn.
 */
import { z } from "zod";
import {
  LIVE_STEER_MAX_BYTES,
  LiveSessionControlKindSchema,
  LiveSessionViewSchema,
  SessionDeliverySchema,
  SessionNotDeliverableSchema,
} from "./live-sessions.js";
import { OperatorTargetSchema } from "./operator-reads.js";

export const OPERATOR_LIVE_SESSION_METHOD = "operator.liveSession";
export const OPERATOR_CONTROL_SESSION_METHOD = "operator.controlSession";

const Id = z.string().min(1).max(512);

/** A person's words for a running agent: at most `LIVE_STEER_MAX_BYTES` (16 KiB) of UTF-8. */
export const OperatorSessionTextSchema = z
  .string()
  .min(1)
  .refine((t) => t.trim().length > 0, { message: "the message is empty" })
  .refine((t) => Buffer.byteLength(t, "utf8") <= LIVE_STEER_MAX_BYTES, {
    message: `a message is at most ${LIVE_STEER_MAX_BYTES} bytes`,
  });

/**
 * The settings an operator may change on a live session: `model`, `effort` and `stop-task`. Not
 * `permission-mode` or `mcp-reconnect`/`mcp-enabled`, which only a person sets, in the app.
 */
export const OperatorSessionSettingSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("model"), model: z.string().min(1).max(128) }),
  z.strictObject({ kind: z.literal("effort"), effort: z.string().min(1).max(32) }),
  z.strictObject({ kind: z.literal("stop-task"), taskId: z.string().min(1).max(128) }),
]);
export type OperatorSessionSetting = z.infer<typeof OperatorSessionSettingSchema>;
/** The control kinds the operator path takes; every other kind is refused there. */
export const OPERATOR_SESSION_CONTROL_KINDS = ["steer", "model", "effort", "stop-task"] as const;

export const OperatorLiveSessionParamsSchema = z.strictObject({
  target: OperatorTargetSchema,
  runId: Id,
  stepRunId: Id,
});
export type OperatorLiveSessionParams = z.infer<typeof OperatorLiveSessionParamsSchema>;
export const OperatorLiveSessionResultSchema = z.object({
  runId: z.string(),
  stepRunId: z.string(),
  session: LiveSessionViewSchema.nullable(),
  /** With `session: null`: why this daemon holds none for the step, and what does work instead. */
  absent: SessionNotDeliverableSchema.optional(),
  asOf: z.string(),
});
export type OperatorLiveSessionResult = z.infer<typeof OperatorLiveSessionResultSchema>;

/**
 * Exactly one of `text` (a message, sent as a `steer`) or `control` (a setting). `sessionId`, when
 * given, pins the session: a step that holds another one answers `session-changed`.
 */
export const OperatorControlSessionParamsSchema = z
  .strictObject({
    target: OperatorTargetSchema,
    runId: Id,
    stepRunId: Id,
    sessionId: Id.optional(),
    text: OperatorSessionTextSchema.optional(),
    control: OperatorSessionSettingSchema.optional(),
  })
  .refine((p) => (p.text === undefined) !== (p.control === undefined), {
    message: "give exactly one of text or control",
  });
export type OperatorControlSessionParams = z.infer<typeof OperatorControlSessionParamsSchema>;
export const OperatorControlSessionResultSchema = z.object({
  runId: z.string(),
  stepRunId: z.string(),
  control: LiveSessionControlKindSchema,
  /** Whether the control reached the session. `false` only with a `not-deliverable` delivery. */
  applied: z.boolean(),
  /** The session it was applied to. */
  sessionId: z.string().optional(),
  /** Orrery's own line for what changed, as the run's log records it; never the message. */
  record: z.string().max(400).optional(),
  /** For a message: where it went. For a setting: only when it was not deliverable. */
  delivery: SessionDeliverySchema.optional(),
  asOf: z.string(),
});
export type OperatorControlSessionResult = z.infer<typeof OperatorControlSessionResultSchema>;

/** The two methods, in the order `hello.methods` and discovery list them. */
export const OPERATOR_SESSION_METHODS = [OPERATOR_LIVE_SESSION_METHOD, OPERATOR_CONTROL_SESSION_METHOD] as const;
