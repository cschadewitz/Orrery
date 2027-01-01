/**
 * What a running Codex app-server session reports about itself, for its live controls (#1181,
 * `./live-controls.ts`): Codex's answers to `model/list`, `mcpServerStatus/list`, `hooks/list`
 * and, from its experimental API, `thread/backgroundTerminals/list` (#1652), cleaned into
 * Orrery's shapes.
 *
 * Codex's text is untrusted. Names and descriptions are cleaned and cut (`codexLabel`), counts
 * are bounded, a row without a usable id is left out, and error text Codex or a server gave is
 * never kept. Only Orrery's own MCP servers are reported: a server Orrery did not configure is the
 * session's fence (`codex-app-server-mcp.ts`), never a row here.
 */
import type { LiveHook, LiveMcpServer, LiveMcpServerState, LiveModelChoice, LiveTask } from "./live-controls.js";

const MAX_MODELS = 100;
const MAX_EFFORTS = 16;
const MAX_HOOKS = 32;
const MAX_NAME = 80;
const MAX_DESCRIPTION = 200;
/** A model id Orrery sends back to Codex in `turn/start`. Anything else is not offered. */
const MODEL_ID = /^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$/;
const EFFORT = /^[a-z][a-z_-]{0,31}$/;
/** A terminal's id, which Orrery sends back to stop it: Codex parses it as a 32-bit number. */
const TERMINAL_ID = /^[0-9]{1,10}$/;
const HOOK_WORD = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/;

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** Codex text cleaned of control and direction characters, trimmed and cut to `max`; undefined when empty. */
export function codexLabel(value: unknown, max: number): string | undefined {
  if (typeof value !== "string") return undefined;
  // eslint-disable-next-line no-control-regex
  const clean = value.replace(/[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2066-\u2069]/g, " ").trim();
  if (clean.length === 0) return undefined;
  return clean.length > max ? `${clean.slice(0, max - 1)}\u2026` : clean;
}

/** One model of Codex's `model/list`, as Orrery reads it. */
export interface CodexListedModel {
  model: string;
  displayName: string;
  description: string;
  hidden: boolean;
  efforts: string[];
  /** The effort Codex runs the model on when none is asked for. */
  defaultEffort?: string;
}

/** Codex's `model/list` answer, cleaned; bad and duplicate rows left out. Throws nothing. */
export function codexListedModels(answer: unknown): CodexListedModel[] {
  const data = isObject(answer) && Array.isArray(answer.data) ? (answer.data as unknown[]) : [];
  const seen = new Set<string>();
  const out: CodexListedModel[] = [];
  for (const m of data.slice(0, MAX_MODELS)) {
    if (!isObject(m) || typeof m.model !== "string" || !MODEL_ID.test(m.model) || seen.has(m.model)) continue;
    seen.add(m.model);
    const efforts = Array.isArray(m.supportedReasoningEfforts)
      ? [
          ...new Set(
            (m.supportedReasoningEfforts as unknown[]).flatMap((e) =>
              isObject(e) && typeof e.reasoningEffort === "string" && EFFORT.test(e.reasoningEffort)
                ? [e.reasoningEffort]
                : [],
            ),
          ),
        ].slice(0, MAX_EFFORTS)
      : [];
    const defaultEffort =
      typeof m.defaultReasoningEffort === "string" && efforts.includes(m.defaultReasoningEffort)
        ? m.defaultReasoningEffort
        : undefined;
    out.push({
      model: m.model,
      displayName: codexLabel(m.displayName, MAX_NAME) ?? m.model,
      description: codexLabel(m.description, MAX_DESCRIPTION) ?? "",
      hidden: m.hidden === true,
      efforts,
      ...(defaultEffort ? { defaultEffort } : {}),
    });
  }
  return out;
}

/** The models a person may switch to: the ones Codex does not hide, and the current one. */
export function codexVisibleModels(
  models: readonly CodexListedModel[],
  current: string | undefined,
): CodexListedModel[] {
  return models.filter((m) => !m.hidden || m.model === current);
}

export function codexLiveModelChoices(models: readonly CodexListedModel[]): LiveModelChoice[] {
  return models.map((m) => ({
    value: m.model,
    name: m.displayName,
    ...(m.description ? { description: m.description } : {}),
  }));
}

const MCP_STATES: Readonly<Record<string, LiveMcpServerState>> = {
  connected: "connected",
  failed: "failed",
  cancelled: "failed",
  authenticationRequired: "needs-auth",
  notStarted: "pending",
  starting: "pending",
  disabled: "disabled",
};

/**
 * One page of `mcpServerStatus/list`, Orrery's servers only (`own`). A row for any other name is
 * left out here: the session's own check refuses it.
 */
export function codexLiveMcpServers(answer: unknown, own: ReadonlySet<string>): LiveMcpServer[] {
  const data = isObject(answer) && Array.isArray(answer.data) ? (answer.data as unknown[]) : [];
  const out: LiveMcpServer[] = [];
  for (const row of data) {
    if (!isObject(row) || typeof row.name !== "string" || !own.has(row.name)) continue;
    const status = typeof row.runtimeStatus === "string" ? (MCP_STATES[row.runtimeStatus] ?? "pending") : "pending";
    const tools =
      status === "connected" && isObject(row.tools) ? Math.min(Object.keys(row.tools).length, 10_000) : undefined;
    out.push({ name: row.name, status, ...(tools !== undefined ? { tools } : {}) });
  }
  return out;
}

/** Codex's `hooks/list` answer: each hook's event, source and whether it is on. Bad rows left out. */
export function codexLiveHooks(answer: unknown): LiveHook[] {
  const entries = isObject(answer) && Array.isArray(answer.data) ? (answer.data as unknown[]) : [];
  const out: LiveHook[] = [];
  for (const entry of entries) {
    if (!isObject(entry) || !Array.isArray(entry.hooks)) continue;
    for (const hook of entry.hooks as unknown[]) {
      if (out.length >= MAX_HOOKS) return out;
      if (
        !isObject(hook) ||
        typeof hook.eventName !== "string" ||
        !HOOK_WORD.test(hook.eventName) ||
        typeof hook.source !== "string" ||
        !HOOK_WORD.test(hook.source) ||
        typeof hook.enabled !== "boolean"
      )
        continue;
      out.push({ event: hook.eventName, source: hook.source, enabled: hook.enabled });
    }
  }
  return out;
}

/**
 * One page of `thread/backgroundTerminals/list` (#1652): each command still running in a terminal
 * of the thread, by the id that stops it. The command is a label, cleaned, cut, and with the
 * session's secrets taken out by `hide`; its output is never asked for. A row without a usable id
 * fails the whole list: leaving it out would say that a command that may be running is not.
 */
export function codexLiveTerminals(answer: unknown, hide: (text: string) => string): LiveTask[] {
  if (!isObject(answer) || !Array.isArray(answer.data))
    throw new Error("Codex's list of background terminals is not one");
  const out: LiveTask[] = [];
  for (const row of answer.data as unknown[]) {
    if (!isObject(row) || typeof row.processId !== "string" || !TERMINAL_ID.test(row.processId))
      throw new Error("Codex's list of background terminals has a row without a usable id");
    const command = typeof row.command === "string" ? codexLabel(hide(row.command), MAX_DESCRIPTION) : undefined;
    out.push({ taskId: row.processId, type: "terminal", ...(command ? { description: command } : {}) });
  }
  return out;
}
