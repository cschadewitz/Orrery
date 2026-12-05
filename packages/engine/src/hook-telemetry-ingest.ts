/**
 * The engine's end of the hook telemetry channel (#1000): turning validated spool lines into
 * stored, run- and session-scoped records.
 *
 * The spool (`@orrery/agents` `hook-telemetry.ts`) has already dropped every line that is not a
 * valid v1 line. Here, for each one:
 *
 * - **Where it belongs comes from Orrery**: run, session, step, agent, sequence, receipt time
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
import { createHash } from "node:crypto";
import {
  boundedReportText,
  boundedReportValue,
  AGENT_REPORT_BUFFER,
  AGENT_REPORT_LIMITS,
  TOOL_TELEMETRY_LIMITS,
  telemetryText,
  toolCallBody,
  type Clock,
  type AgentReportTelemetry,
  type HookTelemetryLine,
  type Logger,
  type TelemetryDigest,
  type TelemetryOmitted,
  type TelemetryText,
  type ToolCallTelemetry,
} from "@orrery/core";
import type { AgentReportInput, AgentSession, HookTelemetrySource } from "@orrery/agents";
import type { ToolTelemetryStore } from "@orrery/store";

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
  spool: HookTelemetrySource;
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
 * file diffs. As with tool calls, where a record belongs comes from Orrery, and it is marked
 * `agent-reported`. Every text the agent supplied, its turn id included, is redacted of the
 * run's secret values and then cut to its bound, so the stored text never exceeds the bound.
 */
export function agentReportRecords(
  reports: readonly AgentReportInput[],
  scope: Omit<HookTelemetryScope, "stepRunId"> & { stepRunId: string | undefined },
  options: {
    firstSeq: number;
    now: Date;
    redact: <T>(value: T) => T;
    /** `diagnostics.toolOutputs: keep` (#1145): a tool's output is kept as text beside its fingerprint. */
    keepOutputs?: boolean | undefined;
  },
): AgentReportTelemetry[] {
  const { now, redact } = options;
  const receivedAt = now.toISOString();
  const expiresAt = new Date(now.getTime() + scope.retainDays * DAY_MS).toISOString();
  // Redacted whole, then cut: every occurrence of a secret value is replaced before the cut, so
  // the cut cannot leave one behind, and nothing after it can grow the text past its bound.
  const text = (value: string, max: number): TelemetryText => telemetryText(redact(value), max);
  return reports.map((r, index) => {
    const seq = options.firstSeq + index;
    const turn = r.turnId !== undefined ? { turnId: text(r.turnId, AGENT_REPORT_LIMITS.turnId) } : {};
    const report: AgentReportTelemetry["report"] =
      r.kind === "hook-run"
        ? {
            kind: "hook-run",
            ...turn,
            event: text(r.event, AGENT_REPORT_LIMITS.event),
            status: r.status,
            ...(r.statusMessage !== undefined
              ? { statusMessage: text(r.statusMessage, AGENT_REPORT_LIMITS.statusMessage) }
              : {}),
            ...(r.handler !== undefined ? { handler: text(r.handler, AGENT_REPORT_LIMITS.handler) } : {}),
            ...(r.durationMs !== undefined ? { durationMs: r.durationMs } : {}),
            possibleFailOpen: r.possibleFailOpen,
          }
        : r.kind === "file-diff"
          ? {
              kind: "file-diff",
              ...turn,
              itemId: text(r.itemId, AGENT_REPORT_LIMITS.itemId),
              path: text(r.path, AGENT_REPORT_LIMITS.path),
              change: r.change,
              diff: text(r.diff, AGENT_REPORT_LIMITS.diff),
            }
          : claudeAuditReport(r, turn, text, redact, options.keepOutputs === true);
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

/**
 * A fingerprint of already redacted text (#1145): its SHA-256 and length, and, when `keep`, the
 * text itself cut to `AGENT_REPORT_LIMITS.output`. The hash is of the redacted text, so it says
 * nothing about a secret value that was in it.
 */
function digest(redacted: string, keep: boolean): TelemetryDigest {
  return {
    sha256: createHash("sha256").update(redacted, "utf8").digest("hex"),
    length: redacted.length,
    ...(keep ? { text: telemetryText(redacted, AGENT_REPORT_LIMITS.output) } : {}),
  };
}

type ClaudeAuditInput = Exclude<AgentReportInput, { kind: "hook-run" } | { kind: "file-diff" }>;

/**
 * The stored form of what the Claude Agent SDK route's observe-only hooks reported (#1145).
 *
 * Ingress is checked again here before any work, whoever made the report: a text past
 * `AGENT_REPORT_INGRESS` is replaced by a note of its length unread, and an output past it is
 * left out whole. A structured output is redacted value by value, keys included, and serialized
 * only after that, so serializing cannot change how a secret value is written before the redactor
 * looks for it. Prompts and summaries are only ever fingerprinted; an output is kept as text only
 * with `keepOutputs`.
 */
function claudeAuditReport(
  r: ClaudeAuditInput,
  turn: { turnId?: TelemetryText },
  text: (value: string, max: number) => TelemetryText,
  redact: <T>(value: T) => T,
  keepOutputs: boolean,
): AgentReportTelemetry["report"] {
  const L = AGENT_REPORT_LIMITS;
  const short = (value: string, max: number) => {
    const bounded = boundedReportText(value);
    return "value" in bounded
      ? text(bounded.value, max)
      : { text: `[left out: ${value.length} characters]`, length: value.length };
  };
  /** A redacted text's fingerprint, or why it was left out. */
  const fingerprint = (value: string | TelemetryOmitted) => {
    if (typeof value !== "string") return { omitted: value.omitted };
    const bounded = boundedReportText(value);
    if (!("value" in bounded)) return bounded;
    const { sha256, length } = digest(redact(bounded.value), false);
    return { sha256, length };
  };
  switch (r.kind) {
    case "tool-result": {
      let output: TelemetryDigest | TelemetryOmitted | undefined;
      if (r.outputOmitted !== undefined) output = { omitted: r.outputOmitted };
      else if (r.output !== undefined) {
        const bounded = boundedReportValue(r.output);
        if (!("value" in bounded)) output = bounded;
        else {
          const redacted = redact(bounded.value);
          output = digest(typeof redacted === "string" ? redacted : JSON.stringify(redacted), keepOutputs);
        }
      }
      return {
        kind: "tool-result",
        ...turn,
        toolUseId: short(r.toolUseId, L.toolUseId),
        tool: short(r.tool, L.tool),
        outcome: r.outcome,
        ...(r.durationMs !== undefined ? { durationMs: r.durationMs } : {}),
        ...(output !== undefined ? { output } : {}),
      };
    }
    case "permission-denied":
      return {
        kind: "permission-denied",
        ...turn,
        toolUseId: short(r.toolUseId, L.toolUseId),
        tool: short(r.tool, L.tool),
        reason: short(r.reason, L.reason),
      };
    case "config-change":
      return {
        kind: "config-change",
        ...turn,
        source: short(r.source, L.source),
        ...(r.path !== undefined ? { path: short(r.path, L.path) } : {}),
      };
    case "file-changed":
      return { kind: "file-changed", ...turn, path: short(r.path, L.path), change: r.change };
    case "subagent":
      return {
        kind: "subagent",
        ...turn,
        phase: r.phase,
        agentId: short(r.agentId, L.agentType),
        agentType: short(r.agentType, L.agentType),
      };
    case "prompt-submitted":
      return {
        kind: "prompt-submitted",
        ...turn,
        ...(r.source !== undefined ? { source: short(r.source, L.source) } : {}),
        prompt: fingerprint(r.prompt),
      };
    case "compaction":
      return {
        kind: "compaction",
        ...turn,
        phase: r.phase,
        trigger: r.trigger,
        ...(r.summary !== undefined ? { summary: fingerprint(r.summary) } : {}),
      };
  }
}

/** The characters of text a record keeps: what its place in the buffer is counted by. */
function reportChars(record: AgentReportTelemetry): number {
  let n = 0;
  for (const value of Object.values(record.report)) {
    if (typeof value !== "object" || value === null) continue;
    if ("text" in value && typeof value.text === "string") n += value.text.length;
    // A fingerprint's kept text (#1145).
    else if ("text" in value && typeof value.text === "object" && value.text !== null)
      n += (value.text as TelemetryText).text.length;
  }
  return n;
}

export interface AttachAgentReportsOptions {
  session: Pick<AgentSession, "onReport">;
  store: ToolTelemetryStore;
  scope: HookTelemetryScope;
  redact: <T>(value: T) => T;
  clock: Clock;
  logger: Logger;
  intervalMs?: number | undefined;
  /** `diagnostics.toolOutputs: keep` (#1145): tool outputs are kept as text, not only fingerprinted. */
  keepOutputs?: boolean | undefined;
  /** Test seam: the buffer's bounds (default `AGENT_REPORT_BUFFER`). */
  buffer?: { records: number; chars: number } | undefined;
}

/**
 * Keep what the session's agent reports itself (#1182). Each report is bounded and redacted as
 * it arrives, so nothing raw is held. Records wait in a bounded buffer and go to the store in
 * batches every few seconds, one write at a time: while a write is pending no other starts, and
 * a report that would take the buffer past its bounds is dropped and counted. Diagnostics never
 * hold up the run. Returns a stop function that waits for the pending write, then stores what is
 * still buffered; a write that fails drops its batch.
 */
export function attachAgentReports(options: AttachAgentReportsOptions): () => Promise<void> {
  const { session, store, scope, redact, clock, logger } = options;
  const bounds = options.buffer ?? AGENT_REPORT_BUFFER;
  let seq = 0;
  let buffered: AgentReportTelemetry[] = [];
  let bufferedChars = 0;
  let dropped = 0;
  let pending: Promise<void> | undefined;
  const unsubscribe = session.onReport?.((report) => {
    // A full buffer refuses the report before any work is done on it (#1145).
    if (buffered.length >= bounds.records) {
      dropped++;
      return;
    }
    const [record] = agentReportRecords(
      [report],
      { ...scope, stepRunId: scope.stepRunId() },
      { firstSeq: seq, now: new Date(clock.now()), redact, keepOutputs: options.keepOutputs },
    );
    const chars = reportChars(record!);
    if (buffered.length >= bounds.records || bufferedChars + chars > bounds.chars) {
      dropped++;
      return;
    }
    seq++;
    buffered.push(record!);
    bufferedChars += chars;
  });
  const flush = (): Promise<void> => {
    if (pending) return pending;
    if (dropped) {
      logger.warn("agent-reported diagnostics came faster than they could be stored; some were dropped", {
        sessionId: scope.sessionId,
        dropped,
      });
      dropped = 0;
    }
    if (!buffered.length) return Promise.resolve();
    const records = buffered;
    buffered = [];
    bufferedChars = 0;
    pending = store
      .append(records)
      .then(
        () => undefined,
        (error: unknown) =>
          logger.warn("agent-reported diagnostics could not be stored; the records are dropped", {
            sessionId: scope.sessionId,
            records: records.length,
            error: error instanceof Error ? error.message : String(error),
          }),
      )
      .finally(() => {
        pending = undefined;
      });
    return pending;
  };
  const timer = setInterval(() => void flush(), options.intervalMs ?? HOOK_TELEMETRY_DRAIN_MS);
  timer.unref?.();
  return async () => {
    clearInterval(timer);
    unsubscribe?.();
    await pending;
    await flush();
  };
}
