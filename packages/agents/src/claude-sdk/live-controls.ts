/**
 * What a running Claude Agent SDK session reports about itself, for its live controls (#1144,
 * `../live-controls.ts`): Claude Code's answers cleaned into Orrery's shapes, and its background
 * tasks as its stream reports them.
 *
 * Claude Code's text is untrusted. Names and descriptions are cleaned and cut (`claudeLabel`),
 * counts are bounded, a row without a usable id is left out, and error text a server or the CLI
 * gave is never kept.
 */
import type { SDKControlGetContextUsageResponse, SDKMessage } from "@anthropic-ai/claude-agent-sdk";
import type {
  LiveCommand,
  LiveContextCategory,
  LiveContextUsage,
  LiveMcpServer,
  LiveMcpServerState,
  LiveTask,
} from "../live-controls.js";
import { claudeLabel } from "./config-options.js";

const MAX_COMMANDS = 200;
const MAX_CATEGORIES = 32;
const MAX_TASKS = 64;
const MAX_NAME = 80;
const MAX_DESCRIPTION = 200;
/** A task id Claude Code reported: what `stopTask` takes back. Anything else is not tracked. */
const TASK_ID = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/;
const COMMAND_NAME = /^[A-Za-z0-9][A-Za-z0-9._:/-]{0,79}$/;
const CONTEXT_KINDS = new Set<LiveContextCategory["kind"]>(["used", "free", "buffer", "deferred"]);
const CONTEXT_IDS = new Set([
  "system_prompt",
  "system_tools",
  "mcp_tools",
  "mcp_instructions",
  "mcp_tools_deferred",
  "system_tools_deferred",
  "custom_agents",
  "memory_files",
  "skills",
  "messages",
  "autocompact_buffer",
  "compact_buffer",
  "free_space",
]);
const MCP_STATES = new Set<LiveMcpServerState>(["connected", "failed", "needs-auth", "pending", "disabled"]);

const count = (v: unknown): number | undefined =>
  typeof v === "number" && Number.isFinite(v) && v >= 0 ? Math.floor(v) : undefined;

/** Claude Code's slash commands and skills, cleaned; bad and duplicate rows left out. */
export function liveCommands(rows: unknown): LiveCommand[] {
  if (!Array.isArray(rows)) return [];
  const seen = new Set<string>();
  const out: LiveCommand[] = [];
  for (const row of rows.slice(0, MAX_COMMANDS) as unknown[]) {
    if (typeof row !== "object" || row === null) continue;
    const r = row as Record<string, unknown>;
    if (typeof r.name !== "string" || !COMMAND_NAME.test(r.name) || seen.has(r.name)) continue;
    seen.add(r.name);
    const description = claudeLabel(r.description, MAX_DESCRIPTION);
    const argumentHint = claudeLabel(r.argumentHint, MAX_NAME);
    out.push({ name: r.name, ...(description ? { description } : {}), ...(argumentHint ? { argumentHint } : {}) });
  }
  return out;
}

/** Claude Code's context usage, its totals and categories only. Undefined when it makes no sense. */
export function liveContextUsage(usage: SDKControlGetContextUsageResponse | undefined): LiveContextUsage | undefined {
  if (typeof usage !== "object" || usage === null) return undefined;
  const totalTokens = count(usage.totalTokens);
  const maxTokens = count(usage.maxTokens);
  if (totalTokens === undefined || maxTokens === undefined) return undefined;
  const percentage =
    typeof usage.percentage === "number" && Number.isFinite(usage.percentage)
      ? Math.min(100, Math.max(0, usage.percentage))
      : maxTokens > 0
        ? Math.min(100, (totalTokens / maxTokens) * 100)
        : 0;
  const categories: LiveContextCategory[] = [];
  for (const row of (Array.isArray(usage.categories) ? usage.categories : []).slice(0, MAX_CATEGORIES)) {
    if (typeof row !== "object" || row === null) continue;
    const tokens = count(row.tokens);
    const name = claudeLabel(row.name, MAX_NAME);
    if (tokens === undefined || !name || !CONTEXT_KINDS.has(row.kind)) continue;
    categories.push({
      ...(typeof row.id === "string" && CONTEXT_IDS.has(row.id) ? { id: row.id } : {}),
      name,
      tokens,
      kind: row.kind,
    });
  }
  return { totalTokens, maxTokens, percentage, categories };
}

/**
 * The status of the MCP servers Orrery gave the session (`given`), in that order. A server
 * Claude Code does not report is `pending`; any other server it reports is left out, and so
 * is every error text.
 */
export function liveMcpServers(rows: unknown, given: readonly string[]): LiveMcpServer[] {
  const reported = new Map<string, Record<string, unknown>>();
  if (Array.isArray(rows))
    for (const row of rows as unknown[])
      if (typeof row === "object" && row !== null && typeof (row as { name?: unknown }).name === "string")
        reported.set((row as { name: string }).name, row as Record<string, unknown>);
  return given.map((name): LiveMcpServer => {
    const row = reported.get(name);
    const status = MCP_STATES.has(row?.status as LiveMcpServerState) ? (row!.status as LiveMcpServerState) : "pending";
    const tools = status === "connected" && Array.isArray(row?.tools) ? row.tools.length : undefined;
    return { name, status, ...(tools !== undefined ? { tools } : {}) };
  });
}

/**
 * The session's live background tasks, from Claude Code's stream: `background_tasks_changed`
 * (its level signal) replaces the set, leaving out ambient watchers, and a `task_notification`
 * (completed, failed or stopped) takes one out at once. Bounded: a task past the cap is not
 * tracked, so it cannot be stopped here.
 */
export class LiveTaskSet {
  private readonly tasks = new Map<string, LiveTask>();

  handle(m: SDKMessage): void {
    if (m.type !== "system") return;
    if (m.subtype === "background_tasks_changed") {
      this.tasks.clear();
      for (const t of m.tasks) if (!t.ambient) this.add(t.task_id, t.task_type, t.description);
    } else if (m.subtype === "task_notification") {
      this.tasks.delete(m.task_id);
    }
  }

  has(taskId: string): boolean {
    return this.tasks.has(taskId);
  }

  list(): LiveTask[] {
    return [...this.tasks.values()].map((t) => ({ ...t }));
  }

  clear(): void {
    this.tasks.clear();
  }

  private add(taskId: unknown, type: unknown, description: unknown): void {
    if (typeof taskId !== "string" || !TASK_ID.test(taskId)) return;
    if (!this.tasks.has(taskId) && this.tasks.size >= MAX_TASKS) return;
    const label = claudeLabel(description, MAX_DESCRIPTION);
    this.tasks.set(taskId, {
      taskId,
      type: claudeLabel(type, 40) ?? "task",
      ...(label ? { description: label } : {}),
    });
  }
}
