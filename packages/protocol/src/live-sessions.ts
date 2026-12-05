/**
 * Live session controls (#1144 on held feature/claude-agent-sdk at protocol 2.60; #1181 on held
 * feature/codex-app-server at protocol 2.70, the same methods): steer the agent session a
 * running step holds, and read what it reports about itself. Claude Agent SDK and Codex
 * app-server sessions offer them, each with its own `kinds`; ACP sessions have none.
 *
 * - `runs.liveSession` (`runs.read` on the run): the step's live session, its controls and its
 *   diagnostics now, or `session: null` when this daemon holds none for the step (it finished,
 *   waits, is driven by another process, or its agent offers no controls). Reading diagnostics
 *   asks the agent, so a client polls it slowly.
 * - `runs.controlSession` (`runs.control` on the run): apply one control. A mutation, audited;
 *   what took effect is written to the run's log as `agent.session.controlled` with the verified
 *   actor.
 *
 * New method names in `hello.methods`: an older client never calls them, and the app offers the
 * panel only to a daemon that lists them. A `--read-only` daemon lists neither. The new event
 * is withheld from a client reading events before the minor that added it (`EVENT_TYPES_SINCE`).
 */
import { z } from "zod";

export const RUNS_LIVE_SESSION_METHOD = "runs.liveSession";
export const RUNS_CONTROL_SESSION_METHOD = "runs.controlSession";

const Id = z.string().min(1).max(512);
const Label = z.string().max(400);
/** The most guidance one `steer` control carries (#1174). */
export const LIVE_STEER_MAX_BYTES = 16_384;

/** The permission modes a person may set: never one whose calls skip Orrery's policy. */
export const LivePermissionModeSchema = z.enum(["default", "plan"]);

export const LiveSessionControlSchema = z.discriminatedUnion("kind", [
  z.strictObject({ kind: z.literal("model"), model: z.string().min(1).max(128) }),
  z.strictObject({ kind: z.literal("permission-mode"), mode: LivePermissionModeSchema }),
  z.strictObject({ kind: z.literal("stop-task"), taskId: z.string().min(1).max(128) }),
  z.strictObject({ kind: z.literal("mcp-reconnect"), server: z.string().min(1).max(128) }),
  z.strictObject({ kind: z.literal("mcp-enabled"), server: z.string().min(1).max(128), enabled: z.boolean() }),
  /** Codex (#1181): the reasoning effort from the next turn. */
  z.strictObject({ kind: z.literal("effort"), effort: z.string().min(1).max(32) }),
  /** Codex (#1174): a person's guidance into the running turn, or with the next prompt. */
  z.strictObject({
    kind: z.literal("steer"),
    text: z
      .string()
      .min(1)
      .refine((t) => Buffer.byteLength(t, "utf8") <= LIVE_STEER_MAX_BYTES, {
        message: `steer text is at most ${LIVE_STEER_MAX_BYTES} bytes`,
      }),
  }),
]);
export type LiveSessionControlParam = z.infer<typeof LiveSessionControlSchema>;
export const LiveSessionControlKindSchema = z.enum([
  "model",
  "permission-mode",
  "stop-task",
  "mcp-reconnect",
  "mcp-enabled",
  "effort",
  "steer",
]);

export const LiveSessionDiagnosticsSchema = z.object({
  model: z.string().optional(),
  effort: z.string().optional(),
  permissionMode: z.string().optional(),
  permissionModes: z.array(LivePermissionModeSchema),
  turnRunning: z.boolean(),
  models: z.array(z.object({ value: z.string(), name: Label, description: Label.optional() })),
  commands: z.array(z.object({ name: z.string(), description: Label.optional(), argumentHint: Label.optional() })),
  context: z
    .object({
      totalTokens: z.number().nonnegative(),
      maxTokens: z.number().nonnegative(),
      percentage: z.number().min(0).max(100),
      categories: z.array(
        z.object({
          id: z.string().optional(),
          name: Label,
          tokens: z.number().nonnegative(),
          kind: z.enum(["used", "free", "buffer", "deferred"]),
        }),
      ),
    })
    .optional(),
  mcpServers: z.array(
    z.object({
      name: z.string(),
      status: z.enum(["connected", "failed", "needs-auth", "pending", "disabled"]),
      tools: z.number().int().nonnegative().optional(),
    }),
  ),
  tasks: z.array(z.object({ taskId: z.string(), type: z.string(), description: Label.optional() })),
  efforts: z.array(z.string()).optional(),
  hooks: z.array(z.object({ event: z.string(), source: z.string(), enabled: z.boolean() })).optional(),
  settingsApply: z.enum(["now", "next-turn"]).optional(),
  unavailable: z.array(z.enum(["commands", "context", "mcpServers", "models", "hooks"])),
});
export type LiveSessionDiagnosticsView = z.infer<typeof LiveSessionDiagnosticsSchema>;

export const LiveSessionViewSchema = z.object({
  stepRunId: z.string(),
  sessionId: z.string(),
  agentId: z.string(),
  kinds: z.array(LiveSessionControlKindSchema),
  diagnostics: LiveSessionDiagnosticsSchema,
});
export type LiveSessionView = z.infer<typeof LiveSessionViewSchema>;

export const RunsLiveSessionParamsSchema = z.strictObject({ runId: Id, stepRunId: Id });
export type RunsLiveSessionParams = z.infer<typeof RunsLiveSessionParamsSchema>;
export const RunsLiveSessionResultSchema = z.object({ session: LiveSessionViewSchema.nullable(), asOf: z.string() });
export type RunsLiveSessionResult = z.infer<typeof RunsLiveSessionResultSchema>;

export const RunsControlSessionParamsSchema = z.strictObject({
  runId: Id,
  stepRunId: Id,
  sessionId: Id,
  control: LiveSessionControlSchema,
});
export type RunsControlSessionParams = z.infer<typeof RunsControlSessionParamsSchema>;
export const RunsControlSessionResultSchema = z.object({ record: z.string(), asOf: z.string() });
export type RunsControlSessionResult = z.infer<typeof RunsControlSessionResultSchema>;
