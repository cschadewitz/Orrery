/**
 * Live controls and diagnostics of a running agent session (#1144, #1181).
 *
 * A session that can be steered while it runs offers `AgentSession.liveControls`. The Claude
 * Agent SDK route (#1144) and the Codex app-server route (#1181) do; an ACP session leaves it
 * out, and a caller reads its absence as "nothing to control". Each route lists the controls it
 * takes in `kinds`: a control outside them is refused. No control on any route changes an
 * approval policy, an approvals reviewer or a sandbox.
 *
 * Everything here is Orrery's own shape. Text that came from the agent (a command's description,
 * a task's description, a model's name) is cleaned and cut before it is put here, and is only
 * ever a label: no control takes it back, and no error quotes it.
 */

/**
 * The permission modes a person may switch a live session to. Never `bypassPermissions`,
 * `dontAsk` or `auto`, whose calls would not all reach Orrery's policy; and not `acceptEdits`
 * either, for the same reason (Claude Code would accept edits without asking Orrery).
 */
export const LIVE_PERMISSION_MODES = ["default", "plan"] as const;
export type LivePermissionMode = (typeof LIVE_PERMISSION_MODES)[number];

export type LiveSessionControl =
  /** Run on `model` from the next model call on, in the running turn too. */
  | { kind: "model"; model: string }
  | { kind: "permission-mode"; mode: LivePermissionMode }
  /** Stop a background task (a backgrounded shell command, terminal or subagent) the session reported. */
  | { kind: "stop-task"; taskId: string }
  /** Reconnect one of the MCP servers Orrery gave the session. */
  | { kind: "mcp-reconnect"; server: string }
  /** Turn one of the MCP servers Orrery gave the session off, or back on. */
  | { kind: "mcp-enabled"; server: string; enabled: boolean }
  /** Run on reasoning `effort` from the next turn on (Codex, #1181). One the model lists only. */
  | { kind: "effort"; effort: string }
  /**
   * A person's guidance into the running turn, or with the next prompt when none runs (Codex,
   * #1174). The record never repeats the text.
   */
  | { kind: "steer"; text: string };

export type LiveSessionControlKind = LiveSessionControl["kind"];

export interface LiveSessionControlOutcome {
  /** One line for the run log, in Orrery's words: what changed, with the ids that were asked for. */
  record: string;
  /**
   * For `steer` (#1887): where the words went, as the route itself answered (`SteerResult`). A
   * route that cannot tell leaves it out, and a caller reads that as `unknown`, never `steered`.
   */
  delivery?: "steered" | "next-prompt" | "unknown";
}

export interface LiveModelChoice {
  value: string;
  name: string;
  description?: string;
}

export interface LiveCommand {
  name: string;
  description?: string;
  argumentHint?: string;
}

export interface LiveContextCategory {
  /** Claude Code's stable row id, when it gives one. */
  id?: string;
  name: string;
  tokens: number;
  kind: "used" | "free" | "buffer" | "deferred";
}

export interface LiveContextUsage {
  totalTokens: number;
  maxTokens: number;
  percentage: number;
  categories: LiveContextCategory[];
}

export type LiveMcpServerState = "connected" | "failed" | "needs-auth" | "pending" | "disabled";

export interface LiveMcpServer {
  name: string;
  status: LiveMcpServerState;
  /** How many tools it offers, when connected. */
  tools?: number;
}

/** One hook the agent reports it runs (Codex's `hooks/list`, #1181): Orrery's own, on this route. */
export interface LiveHook {
  /** The event it runs on, such as `preToolUse`. */
  event: string;
  /** Where it comes from, such as `sessionFlags` for the hook Orrery gave the session. */
  source: string;
  enabled: boolean;
}

export interface LiveTask {
  taskId: string;
  type: string;
  description?: string;
}

/**
 * What a live session reports about itself. A part the agent could not answer in time is left
 * out and named in `unavailable`, so one slow part does not hide the rest.
 */
export interface LiveSessionDiagnostics {
  model?: string;
  effort?: string;
  /** The permission mode the agent last reported. */
  permissionMode?: string;
  /** The modes a person may switch to (`LIVE_PERMISSION_MODES`). */
  permissionModes: LivePermissionMode[];
  turnRunning: boolean;
  models: LiveModelChoice[];
  commands: LiveCommand[];
  context?: LiveContextUsage;
  mcpServers: LiveMcpServer[];
  tasks: LiveTask[];
  /** Set when the agent did not say which tasks run (#1652): `tasks` is then empty and means nothing. */
  tasksUnavailable?: true;
  /** The reasoning efforts the current model takes (`effort` control), when the agent lists them. */
  efforts?: string[];
  /** The hooks the agent runs, on a route that reports them. */
  hooks?: LiveHook[];
  /**
   * When a model or effort switch takes effect: `now` (the running turn too, Claude) or
   * `next-turn` (Codex's stable protocol applies them at the next turn).
   */
  settingsApply?: "now" | "next-turn";
  unavailable: Array<"commands" | "context" | "mcpServers" | "models" | "hooks">;
}

/**
 * Whom a control is for (#1181, Cal on PR 1639). A pooled session passes from step to step, and
 * a control is the step's: `held` says whether that step still holds the session, and a control
 * whose step let go while it was being read or applied changes nothing more.
 */
export interface LiveControlScope {
  held(): boolean;
}

/** One setting a step's controls changed, put back for the next step. */
export interface LiveSettingRestored {
  /** `steer`: guidance the step queued for its next prompt, dropped unsent when the step let go. */
  kind: "model" | "effort" | "permission-mode" | "mcp-enabled" | "steer";
  /** Orrery's own line for the run log. */
  record: string;
}

/**
 * The settings a step's controls may change, as they were when the step took the session. A
 * step's model and effort switches are the step's own: `restore` puts them back before another
 * step is handed the session, and says what it put back. So is guidance it queued for its next
 * prompt (#1174): `restore` drops what is still unsent. It compares the settings with the
 * checkpoint, so a caller calls it whenever a step lets go, whether or not any control
 * succeeded: a refused control may have changed a setting all the same. A route whose put-back
 * talks to the agent answers a promise (Claude, #1144); one that cannot put a setting back stops
 * the session rather than hand it on.
 */
export interface LiveSettingsCheckpoint {
  restore(): LiveSettingRestored[] | Promise<LiveSettingRestored[]>;
}

export interface LiveSessionControls {
  /** Which controls the session takes. */
  readonly kinds: readonly LiveSessionControlKind[];
  diagnostics(): Promise<LiveSessionDiagnostics>;
  /**
   * Apply one control. Refused with an `OrreryError` that quotes nothing the agent said, and
   * refused without any further change when `scope` says its step let go of the session.
   */
  apply(control: LiveSessionControl, scope?: LiveControlScope): Promise<LiveSessionControlOutcome>;
  /** The step-scoped settings now, for `restore` when the step lets go (a route without any leaves it out). */
  checkpoint?(): LiveSettingsCheckpoint;
}
