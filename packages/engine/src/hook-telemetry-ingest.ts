/**
 * The engine's end of the hook telemetry channel (#1000): turning validated spool lines into
 * stored, run- and session-scoped records.
 *
 * The spool (`@orca/agents` `hook-telemetry.ts`) has already dropped every line that is not a
 * valid v1 line. Here, for each one:
 *
 * - **Where it belongs comes from ORCA**: run, session, step, agent, sequence, receipt time
 *   and expiry are stamped from the session the spool belongs to. Nothing in the line can
 *   name another run or session.
 * - **Secret values are redacted** (#336): every text field, and the call's input before and
 *   after it is encoded and cut, goes through the same redaction as the run's log, with the
 *   secret values the run's sessions resolved and its sensitive inputs.
 * - **Everything is bounded** (`TOOL_TELEMETRY_LIMITS`), keeping the length it had.
 * - **It is marked `hook-reported`**: what the hook says it saw and decided.
 *
 * A store write that fails drops the batch; telemetry never fails a step or a session.
 */
import {
  AGENT_REPORT_LIMITS,
  TOOL_TELEMETRY_LIMITS,
  telemetryText,
  toolCallBody,
  type Clock,
  type AgentReportTelemetry,
  type HookTelemetryLine,
  type Logger,
  type TelemetryText,
  type ToolCallTelemetry,
} from "@orca/core";
import type { AgentReportInput, AgentSession, HookTelemetrySpool } from "@orca/agents";
import type { ToolTelemetryStore } from "@orca/store";

/** How often a running session's spool is drained. */
export const HOOK_TELEMETRY_DRAIN_MS = 5_000;

/** How often, at most, one store's expired records are removed. */
const PRUNE_EVERY_MS = 60 * 60 * 1000;
const lastPrune = new WeakMap<ToolTelemetryStore, number>();

const DAY_MS = 24 * 60 * 60 * 1000;

export interface HookTelemetryScope {
  runId: string;
  sessionId: string;
  agentId: string;
  /** The step the session serves now; a per-run session moves from step to step. */
  stepRunId: () => string | undefined;
  /** `agents[].diagnostics.retainDays`. */
  retainDays: number;
}

/** Build the stored records for a batch of lines. Pure apart from `redact`. */
export function toolTelemetryRecords(
  lines: readonly HookTelemetryLine[],
  scope: Omit<HookTelemetryScope, "stepRunId"> & { stepRunId: string | undefined },
  options: { firstSeq: number; now: Date; redact: <T>(value: T) => T },
): ToolCallTelemetry[] {
  const { now, redact } = options;
  const receivedAt = now.toISOString();
  const expiresAt = new Date(now.getTime() + scope.retainDays * DAY_MS).toISOString();
  const field = (value: string | undefined, max: number): TelemetryText | undefined =>
    value === undefined ? undefined : telemetryText(redact(value), max);
  return lines.map((line, index) => {
    const seq = options.firstSeq + index;
    // Redact the value, then the encoded and cut text: a value can be split by the cut, or
    // appear only once encoded (an escaped quote, a newline).
    const body = line.input === undefined ? undefined : toolCallBody(redact(line.input), TOOL_TELEMETRY_LIMITS.input);
    const input = body ? { text: redact(body.text), length: body.length } : undefined;
    const record: ToolCallTelemetry = {
      v: 1,
      id: `${scope.sessionId}:${seq}`,
      runId: scope.runId,
      sessionId: scope.sessionId,
      agentId: scope.agentId,
      seq,
      source: "hook-reported",
      receivedAt,
      expiresAt,
      reportedAt: line.at,
      tool: telemetryText(redact(line.tool), TOOL_TELEMETRY_LIMITS.tool),
      decision: line.decision,
      latencyMs: line.latencyMs,
    };
    if (scope.stepRunId !== undefined) record.stepRunId = scope.stepRunId;
    const optional = {
      toolUseId: field(line.toolUseId, TOOL_TELEMETRY_LIMITS.toolUseId),
      kind: field(line.kind, TOOL_TELEMETRY_LIMITS.kind),
      title: field(line.title, TOOL_TELEMETRY_LIMITS.title),
      input,
      rule: field(line.rule, TOOL_TELEMETRY_LIMITS.rule),
      hookError: field(line.hookError, TOOL_TELEMETRY_LIMITS.hookError),
    };
    for (const key of Object.keys(optional) as (keyof typeof optional)[])
      if (optional[key] !== undefined) record[key] = optional[key];
    return record;
  });
}

export interface AttachHookTelemetryOptions {
  spool: HookTelemetrySpool;
  store: ToolTelemetryStore;
  scope: HookTelemetryScope;
  /** The run's redaction: its sessions' resolved secret values and its sensitive inputs. */
  redact: <T>(value: T) => T;
  clock: Clock;
  logger: Logger;
  intervalMs?: number | undefined;
}

/**
 * Attach the store as the spool's consumer and drain it every few seconds until the session
 * closes. Returns a stop function; the session's own `finish()` does the last drain.
 */
export function attachHookTelemetry(options: AttachHookTelemetryOptions): () => void {
  const { spool, store, scope, redact, clock, logger } = options;
  let seq = 0;
  spool.attach(async (lines) => {
    const now = new Date(clock.now());
    const records = toolTelemetryRecords(
      lines,
      { ...scope, stepRunId: scope.stepRunId() },
      { firstSeq: seq, now, redact },
    );
    seq += lines.length;
    try {
      await store.append(records);
    } catch (error) {
      logger.warn("tool telemetry could not be stored; the records are dropped", {
        sessionId: scope.sessionId,
        records: records.length,
        error: error instanceof Error ? error.message : String(error),
      });
      throw error;
    }
    const at = now.getTime();
    if (at - (lastPrune.get(store) ?? 0) >= PRUNE_EVERY_MS) {
      lastPrune.set(store, at);
      void store.prune(now).catch((error: unknown) =>
        logger.warn("expired tool telemetry could not be removed", {
          error: error instanceof Error ? error.message : String(error),
        }),
      );
    }
  });
  const timer = setInterval(() => void spool.drain(), options.intervalMs ?? HOOK_TELEMETRY_DRAIN_MS);
  timer.unref?.();
  return () => clearInterval(timer);
}

/**
 * Build the stored records for what an agent reported itself (#1182): hook runs and applied
 * file diffs. As with tool calls, where a record belongs comes from ORCA, every text is
 * redacted of the run's secret values and cut to its bound, and it is marked `agent-reported`.
 */
export function agentReportRecords(
  reports: readonly AgentReportInput[],
  scope: Omit<HookTelemetryScope, "stepRunId"> & { stepRunId: string | undefined },
  options: { firstSeq: number; now: Date; redact: <T>(value: T) => T },
): AgentReportTelemetry[] {
  const { now, redact } = options;
  const receivedAt = now.toISOString();
  const expiresAt = new Date(now.getTime() + scope.retainDays * DAY_MS).toISOString();
  const text = (value: string, max: number): TelemetryText => {
    // Redact before and after the cut: a cut can split a value, leaving a part that no longer matches.
    const cut = telemetryText(redact(value), max);
    return { text: redact(cut.text), length: cut.length };
  };
  return reports.map((r, index) => {
    const seq = options.firstSeq + index;
    const report: AgentReportTelemetry["report"] =
      r.kind === "hook-run"
        ? {
            kind: "hook-run",
            ...(r.turnId !== undefined ? { turnId: r.turnId } : {}),
            event: text(r.event, AGENT_REPORT_LIMITS.event),
            status: r.status,
            ...(r.statusMessage !== undefined
              ? { statusMessage: text(r.statusMessage, AGENT_REPORT_LIMITS.statusMessage) }
              : {}),
            ...(r.handler !== undefined ? { handler: text(r.handler, AGENT_REPORT_LIMITS.handler) } : {}),
            ...(r.durationMs !== undefined ? { durationMs: r.durationMs } : {}),
            failedOpen: r.failedOpen,
          }
        : {
            kind: "file-diff",
            ...(r.turnId !== undefined ? { turnId: r.turnId } : {}),
            itemId: text(r.itemId, AGENT_REPORT_LIMITS.itemId),
            path: text(r.path, AGENT_REPORT_LIMITS.path),
            change: r.change,
            diff: text(r.diff, AGENT_REPORT_LIMITS.diff),
          };
    const record: AgentReportTelemetry = {
      v: 1,
      id: `${scope.sessionId}:report:${seq}`,
      runId: scope.runId,
      sessionId: scope.sessionId,
      agentId: scope.agentId,
      seq,
      source: "agent-reported",
      receivedAt,
      expiresAt,
      report,
    };
    if (scope.stepRunId !== undefined) record.stepRunId = scope.stepRunId;
    return record;
  });
}

export interface AttachAgentReportsOptions {
  session: Pick<AgentSession, "onReport">;
  store: ToolTelemetryStore;
  scope: HookTelemetryScope;
  redact: <T>(value: T) => T;
  clock: Clock;
  logger: Logger;
  intervalMs?: number | undefined;
}

/**
 * Keep what the session's agent reports itself (#1182), batched every few seconds. Returns a
 * stop function that stores what is still buffered. A store write that fails drops its batch.
 */
export function attachAgentReports(options: AttachAgentReportsOptions): () => Promise<void> {
  const { session, store, scope, redact, clock, logger } = options;
  let seq = 0;
  let buffered: { report: AgentReportInput; stepRunId: string | undefined }[] = [];
  let writing = Promise.resolve();
  const unsubscribe = session.onReport?.((report) => buffered.push({ report, stepRunId: scope.stepRunId() }));
  const flush = (): Promise<void> => {
    if (!buffered.length) return writing;
    const batch = buffered;
    buffered = [];
    const now = new Date(clock.now());
    // One record per report, each with the step that was current when it came.
    const records = batch.flatMap(({ report, stepRunId }) =>
      agentReportRecords([report], { ...scope, stepRunId }, { firstSeq: seq++, now, redact }),
    );
    writing = writing.then(() =>
      store.append(records).then(
        () => undefined,
        (error: unknown) =>
          logger.warn("agent-reported diagnostics could not be stored; the records are dropped", {
            sessionId: scope.sessionId,
            records: records.length,
            error: error instanceof Error ? error.message : String(error),
          }),
      ),
    );
    return writing;
  };
  const timer = setInterval(() => void flush(), options.intervalMs ?? HOOK_TELEMETRY_DRAIN_MS);
  timer.unref?.();
  return () => {
    clearInterval(timer);
    unsubscribe?.();
    return flush();
  };
}
