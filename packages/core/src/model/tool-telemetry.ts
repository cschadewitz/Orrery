/**
 * Tool-call telemetry from native pre-tool hooks (#1000): what a hook saw and answered for
 * one tool call, kept in Orrery's store for diagnosis when an agent opts in.
 *
 * Two shapes, deliberately apart:
 *
 * - {@link HookTelemetryLineSchema} is what a hook appends to its session's spool. The hook
 *   runs in the agent's process tree, so the agent can write the same file: every line is
 *   untrusted input. It is parsed strictly, and a line that does not parse is dropped.
 * - {@link ToolCallTelemetrySchema} is what Orrery stores. Everything that says *where* the
 *   record belongs (run, session, step, agent, sequence, receipt time, expiry) is stamped by
 *   Orrery and never taken from the line. Everything taken from the line is bounded, redacted of
 *   the session's secret values (#336), and marked `source: "hook-reported"`: it is what the
 *   hook says it saw and decided, not something Orrery observed.
 *
 * Telemetry is diagnostic only. It is never an audit record, never decides anything, and a
 * hook's answer never waits on it.
 */
import { z } from "zod";

/** The spool line format the hook writes. A line with any other `v` is dropped. */
export const HOOK_TELEMETRY_LINE_VERSION = 1;

/** The most bytes one spool line may take, newline included. Longer lines are dropped. */
export const HOOK_TELEMETRY_LINE_LIMIT = 8 * 1024;

/** The answers a hook can give: `block` is the hook's own failure (exit 2), never a rule. */
export const HookTelemetryDecisionSchema = z.enum(["allow", "ask", "deny", "block"]);
export type HookTelemetryDecision = z.infer<typeof HookTelemetryDecisionSchema>;

/** Bounds on what a stored record keeps from a line. Longer text is cut, and says so. */
export const TOOL_TELEMETRY_LIMITS = {
  tool: 200,
  toolUseId: 200,
  kind: 64,
  title: 500,
  rule: 200,
  hookError: 500,
  /** Same bound as a tool call's args in the event log (`TOOL_BODY_MAX_CHARS`). */
  input: 2_000,
} as const;

/** A latency longer than this is not a hook that answered in time; it is a broken line. */
const LATENCY_LIMIT_MS = 24 * 60 * 60 * 1000;

const text = z.string().max(HOOK_TELEMETRY_LINE_LIMIT);

/** One line of a hook's spool, as the hook writes it. Untrusted: see the module comment. */
export const HookTelemetryLineSchema = z.strictObject({
  v: z.literal(HOOK_TELEMETRY_LINE_VERSION),
  /** When the hook saw the call, by the hook's clock. Kept as reported. */
  at: z.string().datetime({ offset: true }),
  /** The agent's tool name (`Bash`, `Edit`, `mcp__server__tool`). */
  tool: text.min(1),
  /** The agent's id for the call, when its hook frame carries one. */
  toolUseId: text.optional(),
  /** ACP-style kind (`read`, `edit`, `execute`, ...) the hook derived for the call. */
  kind: text.optional(),
  /** The title the hook matched rules against. */
  title: text.optional(),
  /** What the call was made with, as the hook saw it. Redacted and cut by Orrery. */
  input: z.unknown().optional(),
  decision: HookTelemetryDecisionSchema,
  /** Which rule decided, as the hook names it. */
  rule: text.optional(),
  latencyMs: z.number().finite().nonnegative().max(LATENCY_LIMIT_MS),
  /** The hook's own failure, when `decision` is `block` because something went wrong. */
  hookError: text.optional(),
});
export type HookTelemetryLine = z.infer<typeof HookTelemetryLineSchema>;

/** A text field as stored: cut to its bound, with the length it had before. */
export const TelemetryTextSchema = z.object({ text: z.string(), length: z.number().int().nonnegative() });
export type TelemetryText = z.infer<typeof TelemetryTextSchema>;

/** One stored tool-call record. */
export const ToolCallTelemetrySchema = z.object({
  v: z.literal(1),
  /** `<sessionId>:<seq>`: unique within the store. */
  id: z.string().min(1),
  runId: z.string().min(1),
  sessionId: z.string().min(1),
  /** The step the session was serving when Orrery ingested the line. */
  stepRunId: z.string().min(1).optional(),
  agentId: z.string().min(1),
  /** Orrery's per-session ingestion order. */
  seq: z.number().int().nonnegative(),
  /** Always `hook-reported`: the content is what the hook says, not what Orrery saw. */
  source: z.literal("hook-reported"),
  /** When Orrery ingested the line, by Orrery's clock. */
  receivedAt: z.string(),
  /** When retention removes the record (`agents[].diagnostics.retainDays` after receipt). */
  expiresAt: z.string(),
  /** The hook's `at`, as reported. */
  reportedAt: z.string(),
  tool: TelemetryTextSchema,
  toolUseId: TelemetryTextSchema.optional(),
  kind: TelemetryTextSchema.optional(),
  title: TelemetryTextSchema.optional(),
  /** JSON-encoded, redacted, cut to `TOOL_TELEMETRY_LIMITS.input`. */
  input: TelemetryTextSchema.optional(),
  decision: HookTelemetryDecisionSchema,
  rule: TelemetryTextSchema.optional(),
  latencyMs: z.number().nonnegative(),
  hookError: TelemetryTextSchema.optional(),
});
export type ToolCallTelemetry = z.infer<typeof ToolCallTelemetrySchema>;

/** Bounds on what an agent-reported record keeps (#1182). Longer text is cut, and says so. */
export const AGENT_REPORT_LIMITS = {
  turnId: 200,
  event: 64,
  handler: 500,
  statusMessage: 500,
  itemId: 200,
  path: 1_000,
  diff: 8_000,
  toolUseId: 200,
  tool: 200,
  reason: 1_000,
  source: 64,
  agentType: 200,
  /** A tool's output kept with `diagnostics.toolOutputs: keep` (#1145): redacted, then cut. */
  output: 8_000,
} as const;

/**
 * Text an agent reported that Orrery keeps only as a fingerprint by default (#1145): the SHA-256
 * of the text after the run's secret values are taken out, and its length. `text` is there only
 * when the agent's `diagnostics.toolOutputs` is `keep`, redacted and cut to its bound.
 */
export const TelemetryDigestSchema = z.object({
  sha256: z.string().regex(/^[0-9a-f]{64}$/),
  length: z.number().int().nonnegative(),
  text: TelemetryTextSchema.optional(),
});
export type TelemetryDigest = z.infer<typeof TelemetryDigestSchema>;

/**
 * Why reported content was left out at ingress, unprocessed (#1145): past a bound of
 * {@link AGENT_REPORT_INGRESS} (`too-large`, `too-deep`), or because too many outputs were
 * already waiting to be prepared (`busy`).
 */
export const ReportOmissionSchema = z.enum(["too-large", "too-deep", "busy"]);
export type ReportOmission = z.infer<typeof ReportOmissionSchema>;

/** Content left out at ingress: neither redacted, hashed nor kept. */
export const TelemetryOmittedSchema = z.object({ omitted: ReportOmissionSchema });
export type TelemetryOmitted = z.infer<typeof TelemetryOmittedSchema>;

/**
 * The most an agent report may hand Orrery before any redaction, serialization or hashing is done
 * on it (#1145), checked where the report is made and again where the engine takes it. Past
 * either bound the content is left out whole, unprocessed, and the record says so: the work done
 * on one report is bounded however much the agent reported.
 */
export const AGENT_REPORT_INGRESS = {
  /** Characters of strings and object keys in one reported value, together. */
  chars: 256 * 1024,
  /** Nesting depth of one reported structured value. */
  depth: 32,
} as const;

/** A JSON value as an agent report holds it: plain data only. */
export type ReportJson = string | number | boolean | null | ReportJson[] | { [key: string]: ReportJson };

/**
 * `value` as plain JSON data within {@link AGENT_REPORT_INGRESS}, or why it was left out (#1145).
 * The walk stops as soon as a bound is passed, so its cost is bounded by the bounds, never by the
 * value. Anything that is not plain data (a class instance, a function, a non-finite number) is
 * replaced by a short marker, so that serializing the result runs no code of the value's and
 * yields exactly what redaction saw.
 */
export function boundedReportValue(value: unknown): { value: ReportJson } | TelemetryOmitted {
  let budget: number = AGENT_REPORT_INGRESS.chars;
  /** Thrown to stop the walk at a bound; never leaves this function. */
  class Bound extends Error {
    constructor(readonly omitted: ReportOmission) {
      super(omitted);
    }
  }
  const over = () => new Bound("too-large");
  const deep = () => new Bound("too-deep");
  const visit = (input: unknown, depth: number): ReportJson => {
    if (depth > AGENT_REPORT_INGRESS.depth) throw deep();
    if (typeof input === "string") {
      budget -= input.length;
      if (budget < 0) throw over();
      return input;
    }
    if (typeof input === "number") return Number.isFinite(input) ? input : "[non-finite number]";
    if (typeof input === "boolean" || input === null) return input;
    if (Array.isArray(input)) {
      budget -= input.length;
      if (budget < 0) throw over();
      const out: ReportJson[] = [];
      for (const item of input as unknown[]) out.push(visit(item, depth + 1));
      return out;
    }
    if (typeof input === "object" && Object.getPrototypeOf(input) === Object.prototype) {
      const out: { [key: string]: ReportJson } = {};
      // Key by key, charged before each is visited, so a wide object stops at the bound rather
      // than after its whole key list is copied out. (The engine may still gather the keys when
      // the loop starts; that is why the hook never walks a structured output itself: see
      // `claude-sdk/audit-hooks.ts`.)
      for (const key in input) {
        if (!Object.hasOwn(input, key)) continue;
        budget -= key.length + 1;
        if (budget < 0) throw over();
        out[key] = visit((input as Record<string, unknown>)[key], depth + 1);
      }
      return out;
    }
    return input === undefined ? null : "[not plain data]";
  };
  try {
    return { value: visit(value, 0) };
  } catch (error) {
    if (error instanceof Bound) return { omitted: error.omitted };
    throw error;
  }
}

/** A string within {@link AGENT_REPORT_INGRESS}, or its omission: checked by length, never read. */
export function boundedReportText(value: string): { value: string } | TelemetryOmitted {
  return value.length > AGENT_REPORT_INGRESS.chars ? { omitted: "too-large" } : { value };
}

/**
 * What the agent itself reported, beside a tool call (#1182): a hook run Codex announced
 * (`hook/completed`), or one file's diff from a change Codex applied (a completed `fileChange`
 * item). Diagnostic only, like every record here: it is what the agent says, never evidence a
 * guard held.
 */
export const AgentReportSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("hook-run"),
    turnId: TelemetryTextSchema.optional(),
    /** Codex's hook event (`preToolUse`, `permissionRequest`, ...). */
    event: TelemetryTextSchema,
    status: z.enum(["completed", "failed", "blocked", "stopped"]),
    statusMessage: TelemetryTextSchema.optional(),
    /** The hook's command or file, as Codex names it. */
    handler: TelemetryTextSchema.optional(),
    durationMs: z.number().nonnegative().optional(),
    /**
     * A deciding hook (pre-tool or permission) that Codex reports failed or stopped, so it
     * supplied no decision: a possible fail-open. This record does not show whether the call it
     * was about then ran; that is the tool call's own outcome, kept apart.
     */
    possibleFailOpen: z.boolean(),
  }),
  z.object({
    kind: z.literal("file-diff"),
    turnId: TelemetryTextSchema.optional(),
    itemId: TelemetryTextSchema,
    path: TelemetryTextSchema,
    change: z.enum(["add", "delete", "update"]),
    /** Redacted, cut to `AGENT_REPORT_LIMITS.diff`. */
    diff: TelemetryTextSchema,
  }),
  // ---- Claude Agent SDK route, from observe-only in-process hooks (#1145) ----
  z.object({
    /** A tool call's outcome (`PostToolUse`, `PostToolUseFailure`): pairs with its pre-tool record by `toolUseId`. */
    kind: z.literal("tool-result"),
    turnId: TelemetryTextSchema.optional(),
    toolUseId: TelemetryTextSchema,
    tool: TelemetryTextSchema,
    outcome: z.enum(["succeeded", "failed", "interrupted"]),
    durationMs: z.number().nonnegative().optional(),
    /**
     * The tool's response (JSON-encoded after redaction) or its error: a fingerprint unless
     * outputs are kept, or left out when it was past {@link AGENT_REPORT_INGRESS}.
     */
    output: z.union([TelemetryDigestSchema, TelemetryOmittedSchema]).optional(),
  }),
  z.object({
    /** Claude Code denied a call itself (`PermissionDenied`), for example its auto mode's classifier. */
    kind: z.literal("permission-denied"),
    turnId: TelemetryTextSchema.optional(),
    toolUseId: TelemetryTextSchema,
    tool: TelemetryTextSchema,
    reason: TelemetryTextSchema,
  }),
  z.object({
    /** A settings or skills file changed while the session ran (`ConfigChange`). */
    kind: z.literal("config-change"),
    turnId: TelemetryTextSchema.optional(),
    source: TelemetryTextSchema,
    path: TelemetryTextSchema.optional(),
  }),
  z.object({
    /** A file Claude Code watches changed (`FileChanged`). */
    kind: z.literal("file-changed"),
    turnId: TelemetryTextSchema.optional(),
    path: TelemetryTextSchema,
    change: z.enum(["change", "add", "unlink"]),
  }),
  z.object({
    /** A subagent started or stopped (`SubagentStart`, `SubagentStop`). */
    kind: z.literal("subagent"),
    turnId: TelemetryTextSchema.optional(),
    phase: z.enum(["start", "stop"]),
    agentId: TelemetryTextSchema,
    agentType: TelemetryTextSchema,
  }),
  z.object({
    /** A prompt reached Claude Code (`UserPromptSubmit`): its fingerprint, never its text. */
    kind: z.literal("prompt-submitted"),
    turnId: TelemetryTextSchema.optional(),
    source: TelemetryTextSchema.optional(),
    prompt: z.union([TelemetryDigestSchema.omit({ text: true }), TelemetryOmittedSchema]),
  }),
  z.object({
    /** The conversation was compacted (`PreCompact`, `PostCompact`). The summary is a fingerprint. */
    kind: z.literal("compaction"),
    turnId: TelemetryTextSchema.optional(),
    phase: z.enum(["pre", "post"]),
    trigger: z.enum(["manual", "auto"]),
    summary: z.union([TelemetryDigestSchema.omit({ text: true }), TelemetryOmittedSchema]).optional(),
  }),
]);
export type AgentReport = z.infer<typeof AgentReportSchema>;

/** One stored agent-reported record (#1182), kept beside a session's tool-call records. */
export const AgentReportTelemetrySchema = z.object({
  v: z.literal(1),
  /** `<sessionId>:report:<seq>`: apart from the session's tool-call ids. */
  id: z.string().min(1),
  runId: z.string().min(1),
  sessionId: z.string().min(1),
  stepRunId: z.string().min(1).optional(),
  agentId: z.string().min(1),
  /** Orrery's per-session order of the agent's reports. */
  seq: z.number().int().nonnegative(),
  /** Always `agent-reported`: the content is what the agent says, not what Orrery saw. */
  source: z.literal("agent-reported"),
  receivedAt: z.string(),
  expiresAt: z.string(),
  report: AgentReportSchema,
});
export type AgentReportTelemetry = z.infer<typeof AgentReportTelemetrySchema>;

/**
 * How much a session's agent-reported diagnostics may hold in memory waiting for the store
 * (#1182): reports past either bound are dropped, and counted, never queued.
 */
export const AGENT_REPORT_BUFFER = { records: 500, chars: 1_000_000 } as const;

/** Any stored diagnostics record: a hook's tool-call record, or an agent's own report. */
export const DiagnosticsRecordSchema = z.union([ToolCallTelemetrySchema, AgentReportTelemetrySchema]);
export type DiagnosticsRecord = z.infer<typeof DiagnosticsRecordSchema>;

/** `value` cut to `max` characters, with the length it had. */
export function telemetryText(value: string, max: number): TelemetryText {
  return { text: value.length > max ? value.slice(0, max) : value, length: value.length };
}

/** Per-agent diagnostics options (`agents[].diagnostics`). Everything is off unless turned on. */
export const AgentDiagnosticsSchema = z.strictObject({
  /**
   * `keep` stores a record of every tool call the agent's native pre-tool hook decides
   * (#1000). Only calls the hook covers are recorded; it needs `nativeToolHook: experimental`.
   * Default `off`: nothing is recorded.
   */
  toolCalls: z.enum(["off", "keep"]).default("off"),
  /**
   * What a kept tool-result record holds of the tool's output (#1145, Claude Agent SDK route):
   * `digest` (the default when absent) its SHA-256 and length only; `keep` also the output,
   * redacted of the run's secret values and cut to `AGENT_REPORT_LIMITS.output`. No default
   * is filled in, so a configuration that does not name it parses as it did before.
   */
  toolOutputs: z.enum(["digest", "keep"]).optional(),
  /** Days a record is kept after Orrery receives it. */
  retainDays: z.number().int().min(1).max(365).default(30),
});
export type AgentDiagnostics = z.infer<typeof AgentDiagnosticsSchema>;
