/**
 * AgentSession - one ACP session with one agent process, from Orrery's point of
 * view. The engine talks to this interface only; the ACP details live in
 * acp-session.ts so alternative transports (T3 Code threads, HTTP ACP) can
 * implement the same contract.
 */
import type * as acp from "@agentclientprotocol/sdk";
import {
  toolCallBody,
  type AgentMediaOmitted,
  type AgentOwnMemoryRecord,
  AgentTokensSchema,
  type AgentTokens,
  type AgentUpdateSummary,
  type ReportJson,
  type ReportOmission,
  type SessionConfigOption,
  type TelemetryOmitted,
  type ToolCallBody,
} from "@orrery/core";
import type { HookTelemetrySource } from "./hook-telemetry.js";
import type { LiveSessionControls } from "./live-controls.js";
import { describeConfigOptions } from "./config-options.js";
import { takeUpdateMedia, type AgentMediaItem, type RemoteMediaItem } from "./update-media.js";

export interface TurnResult {
  stopReason: acp.StopReason;
  /**
   * The turn was over `PromptOptions.timeoutMs` when it ended (#2671). `stopReason` is then
   * `cancelled`, whatever the agent answered: Orrery had already told it to stop.
   */
  timedOut?: true;
  durationMs: number;
  /**
   * For a cancelled turn on a driver that can tell (the Codex app-server driver, #1299), whether
   * the commands the turn was running are known to have ended. An agent's acknowledgement of
   * the cancel says the turn stopped, not that its child work did:
   * - `confirmed`: no command was in flight, or each one the agent reported ended without
   *   completing (`failed` or `declined`);
   * - `unconfirmed`: a command's end was not reported within the cancel grace; it may still run;
   * - `not-carried-out`: the agent reported a command in flight at the cancel as completed.
   */
  cancel?: "confirmed" | "unconfirmed" | "not-carried-out";
  /**
   * The last entry of the session's transcript once the turn ended, which a fork that keeps this
   * turn names (#1140, #1175). Only a session that can be forked reports it (the Claude Agent SDK
   * route; the Codex app-server driver, where it is the turn's id).
   */
  forkPoint?: string;
  /**
   * The agent's final answer for a turn that asked for a shape (`PromptOptions.outputSchema`,
   * #1172): the text of its last message, unparsed. For a review (`PromptOptions.review`,
   * #1176), the review's findings as the agent wrote them up. Absent when the turn gave none.
   */
  finalAnswer?: string;
}

/**
 * Where a person's guidance sent into a running turn went (#1174):
 * - `steered`: the agent took it into the turn that is running;
 * - `next-prompt`: no turn could take it (none is running, it ended first, or the agent will not
 *   steer this kind of turn), so it goes ahead of the session's next prompt;
 * - `unknown`: the agent gave no usable answer, so it may have reached the turn. It is not sent again.
 */
export interface SteerResult {
  /**
   * `not-steered`: only with `holdForNext: false` (#1854): no turn could take it, and nothing was
   * held; the caller keeps it (a peer message goes back to its mailbox for a checkpoint).
   */
  outcome: "steered" | "next-prompt" | "unknown" | "not-steered";
  /** Why it was not steered, for `next-prompt` and `unknown`. */
  reason?: string;
}

/** How `AgentSession.steer` frames and keeps what it is given. */
export interface SteerOptions {
  signal?: AbortSignal;
  /**
   * `person` (default): framed as a person's guidance. `peer` (#1854): the text is already framed
   * by Orrery as messages from other agents and goes as it is.
   */
  from?: "person" | "peer";
  /**
   * Default true: what no running turn can take goes ahead of the next prompt (`next-prompt`).
   * False: nothing is held (`not-steered`), so the caller can deliver it another way.
   */
  holdForNext?: boolean;
}

export interface SessionUpdateEvent {
  sessionId: string;
  raw: acp.SessionUpdate;
  /** What the log may hold: a note where `raw` holds an encoded picture or recording. */
  summary: AgentUpdateSummary;
  /**
   * The pictures and recordings taken out of the update (#2536), unchecked, for a listener that keeps
   * them; `summary` does not name them. Absent when there were none.
   */
  media?: readonly (AgentMediaItem | RemoteMediaItem)[];
  /** What another daemon had already left out of the update when it came from there (#2543). */
  mediaOmitted?: readonly AgentMediaOmitted[];
  at: number;
}

export interface PromptOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
  /**
   * The workflow step this turn is for. An ACP session ignores it. A session that delegates the
   * turn to another daemon (#883) keys its remote admission on it, so a retried call for the
   * same turn never starts a second remote run, and records it as the remote run's origin.
   */
  turn?: TurnContext;
  /**
   * The id of the message this turn sends, as Claude Code's file checkpoint names it (#1139): a
   * UUID the caller chose and recorded before the prompt. Only a session with
   * `fileCheckpoints` takes it; any other session ignores it.
   */
  fileCheckpoint?: string;
  /**
   * A JSON Schema the turn's final answer must match (#1172). Only a session with
   * `structuredOutput` takes it; the caller still checks the answer.
   */
  outputSchema?: Record<string, unknown>;
  /**
   * Run the agent's own code review of `review` instead of a prompt (#1176): the prompt text is
   * not sent, and the review's findings come back as `TurnResult.finalAnswer`. Only a session
   * with `codeReview` takes it.
   */
  review?: CodeReviewTarget;
}

/** Which files winding back to a checkpoint would put back, as Claude Code said (#1139). */
export interface FileRewindPreview {
  /** False when Claude Code could not wind back to that checkpoint; `error` says why. */
  canRewind: boolean;
  error?: string;
  /** The files Claude Code's edit tools changed since the checkpoint, which it would put back. */
  files: string[];
  insertions?: number;
  deletions?: number;
}

/** What Claude Code said of a rewind it was asked to make (#1139); it names no files. */
export interface FileRewindApplied {
  canRewind: boolean;
  error?: string;
  /** Files Claude Code left alone because a link or other non-regular file stood at the path. */
  skippedLinks?: number;
}

/**
 * One file Claude's edit tools were about to change (`before`, once the call is let go to run)
 * or had changed (`after`, before Claude sees the result), with its content as Orrery read it
 * then (#1139). `toolUseId` pairs the two.
 */
export interface FileEditObservation {
  toolUseId: string;
  phase: "before" | "after";
  /** Absolute path on the session's host. */
  path: string;
  /** `sha256:<hex>`, `absent`, `other` (not a regular file) or `unreadable`. */
  digest: string;
}

/**
 * Claude Code's file checkpoints in this session (#1139): a copy of each file before its edit
 * tools change it, kept by the message a turn started with (`PromptOptions.fileCheckpoint`).
 * Files changed any other way, a shell command among them, are not copied.
 */
export interface FileCheckpoints {
  /** Claude Code's own id for this session, which a later session resumes to wind back. */
  readonly sessionId: string;
  /**
   * Hears each file before and after an edit tool changes it. The edit, and Claude's sight of
   * its result, wait until every listener's promise settles, so a listener can record it first.
   */
  observe(listener: (observation: FileEditObservation) => Promise<void> | void): () => void;
  /** Which files winding back to `checkpoint` would put back. Changes nothing. */
  preview(checkpoint: string): Promise<FileRewindPreview>;
  /** Put back every file the edit tools changed since `checkpoint`. */
  rewind(checkpoint: string): Promise<FileRewindApplied>;
}

/** How a sandboxed command runs (`AgentSession.runCommand`, #1180). */
export interface CommandOptions {
  signal?: AbortSignal;
  /** The command is stopped once this has passed; the session's own default otherwise. */
  timeoutMs?: number;
  /** The step the command runs for, as a turn would be told (see `PromptOptions.turn`). */
  turn?: TurnContext;
  /**
   * A grant for exactly this command in exactly this run, from trusted engine code that took the
   * command from its own record rather than from a workflow or an agent (a feedback trigger's
   * `prepare` and `verify` steps, #1852). It stands in for a config allow rule, for this call
   * only: nothing is written to the agent's policy and no person is asked. Absent, the policy
   * alone decides, as for any command step.
   */
  trustedStep?: TrustedCommandGrant;
}

/** See `CommandOptions.trustedStep`. */
export interface TrustedCommandGrant {
  /** The run the command may run in: the turn's `runId` must be this. */
  readonly runId: string;
  /** The exact argv it may run, element for element. */
  readonly argv: readonly string[];
  /** Who granted it, for the permission record (`feedback-trigger:<bindingId>@<revision>`). */
  readonly source: string;
  /**
   * Re-checks, immediately before the command runs, that the grant still holds (for a trigger:
   * the binding still exists at the revision the run was admitted under and still names this
   * argv). Anything but `true`, or a throw, refuses the command.
   */
  confirm(): Promise<boolean>;
  /**
   * Trusted engine code only (#2150): once the command is allowed, run it with this in place of
   * the session's own executor (Codex's `command/exec`), so it runs where that code bound its
   * inputs. The decision is the same: the policy, a deny rule and `confirm` come first, and a
   * command that is not allowed is not run. It resolves once the command and everything it
   * started have ended; a stop rejects `CANCELLED` with `cancel` in its details.
   */
  readonly run?: (options: { signal?: AbortSignal; timeoutMs?: number }) => Promise<{
    exitCode: number;
    stdout: string;
    stderr: string;
  }>;
}

/**
 * What a sandboxed command did (#1180): ran, with its exit code and output (each stream as
 * captured, up to the session's cap), or did not run because Orrery's policy or a person did not
 * allow it (`decision` as recorded for a permission).
 */
export type CommandResult =
  | { outcome: "ran"; exitCode: number; stdout: string; stderr: string; durationMs: number }
  | { outcome: "denied"; decision: string; durationMs: number };

/** What an agent's own code review looks at (#1176). */
export type CodeReviewTarget =
  | { type: "uncommittedChanges" }
  | { type: "baseBranch"; branch: string }
  | { type: "commit"; sha: string; title?: string };

/** What a step tells its session about the turn (see `PromptOptions.turn`). */
export interface TurnContext {
  runId: string;
  stepRunId: string;
  /**
   * The step run of this visit's first attempt: the same for every retry of the step, so a
   * delegating session (#883) can tell a retry from new work.
   */
  delegationId: string;
  nodeId: string;
  attempt: number;
  /** 0 for the step's first turn; a follow-up asks again for deliverables that were missing. */
  followUp: number;
  /** The step's task as its prompt template rendered it, without Orrery's deliverable instructions. */
  task: string;
  /**
   * The task or prompt holds a value the run keeps protected: a sensitive launch input or a
   * secret value read for the run (#363). A session that hands the task to another daemon
   * must have it protected there too, or not send it.
   */
  sensitive?: boolean;
  /**
   * The protected values that occur in `task`, exactly as the run's redaction matches them
   * (#363). Present only with `sensitive`. A delegating session hands them to the worker on its
   * authenticated admission so the worker redacts each value on its own, not only the whole
   * task. Held in memory for the turn: never logged, stored or shown.
   */
  protectedValues?: readonly string[];
  /** Where the step collects its outputs once the turn ends: absolute paths on the agent's host. */
  deliverables: readonly TurnDeliverable[];
  /**
   * The collaboration group of a step whose agent runs on another daemon (#376; experimental flag
   * `peer-collaboration`): a delegating session bridges the delegated run's participants into this
   * scope, under this step's binding. Absent for every other step, and for a step outside a group.
   */
  collaboration?: TurnCollaboration;
}

/** A delegated step's collaboration group, as its delegating session bridges it (#376). */
export interface TurnCollaboration {
  /** The parent run tree's scope: the root run's. */
  readonly scope: { readonly scopeId: string; readonly rootRunId: string };
  /** The one group the step is in. */
  readonly group: string;
  /** Whose `peers.use` the mirrors of the delegated run's participants act under here: the root run's starter. */
  readonly ownerPrincipalId: string;
  /** The bridge's batch bounds: the node's effective limits. */
  readonly limits: { readonly maxBatchMessages: number; readonly maxBatchBytes: number };
}

export interface TurnDeliverable {
  kind: string;
  name?: string;
  path: string;
  required: boolean;
  /** The media type a deliverable that is kept as bytes is declared with (#2534). Absent for text. */
  mediaType?: string;
}

/**
 * Something the agent itself reported beside its tool calls (#1182), as the session saw it:
 * unbounded and unredacted. The engine bounds, redacts and stores it as diagnostics.
 */
export type AgentReportInput =
  | {
      kind: "hook-run";
      turnId?: string;
      event: string;
      status: "completed" | "failed" | "blocked" | "stopped";
      statusMessage?: string;
      handler?: string;
      durationMs?: number;
      /**
       * A deciding hook Codex reports failed or stopped: it supplied no decision. Whether the
       * call then ran is not shown here.
       */
      possibleFailOpen: boolean;
    }
  | {
      kind: "file-diff";
      turnId?: string;
      itemId: string;
      path: string;
      change: "add" | "delete" | "update";
      diff: string;
    }
  // Claude Agent SDK route, from observe-only in-process hooks (#1145). Every text here is
  // within `AGENT_REPORT_INGRESS` (a longer one is replaced by a note of its length), and
  // `output` is plain JSON data within it, or left out: what the engine redacts, serializes and
  // fingerprints is bounded. `prompt` and `summary` are only ever fingerprinted; `output` is kept
  // as text only with `diagnostics.toolOutputs: keep`.
  | {
      kind: "tool-result";
      turnId?: string;
      toolUseId: string;
      tool: string;
      outcome: "succeeded" | "failed" | "interrupted";
      durationMs?: number;
      /** The tool's response as plain data, or its error text. */
      output?: ReportJson;
      /** Why the output was left out at ingress, unprocessed. */
      outputOmitted?: ReportOmission;
    }
  | { kind: "permission-denied"; turnId?: string; toolUseId: string; tool: string; reason: string }
  | { kind: "config-change"; turnId?: string; source: string; path?: string }
  | { kind: "file-changed"; turnId?: string; path: string; change: "change" | "add" | "unlink" }
  | { kind: "subagent"; turnId?: string; phase: "start" | "stop"; agentId: string; agentType: string }
  | { kind: "prompt-submitted"; turnId?: string; source?: string; prompt: string | TelemetryOmitted }
  | {
      kind: "compaction";
      turnId?: string;
      phase: "pre" | "post";
      trigger: "manual" | "auto";
      summary?: string | TelemetryOmitted;
    };

export interface AgentSession {
  readonly id: string;
  readonly agentId: string;
  readonly hostId: string;
  readonly cwd: string;
  readonly acpSessionId: string;
  /**
   * Where a fork of this session taken now would branch (#1140, #1175): the last entry of its
   * transcript so far. Read before a step's first turn, it is the context the step began with. Only
   * a session that can be forked has it (the Claude Agent SDK route; the Codex app-server driver,
   * where it is the thread's last turn that is not running), and it is absent until the
   * transcript has an entry the session saw.
   */
  readonly forkPoint?: string | undefined;
  /**
   * Every root the session's agent can write as part of its workspace, its cwd first, as the
   * agent reported and Orrery checked it at the open (#1175); without the machine's shared temporary
   * directories. A fork of this session must stay out of all of them. Only the Codex app-server
   * driver reports it.
   */
  readonly workspaceRoots?: readonly string[];
  /** The session this one branched (#1140, #1175), and the point it branched at; absent for any other. */
  readonly forkedFrom?: { readonly sessionId: string; readonly at?: string };
  /**
   * Take the conversation back to `at`, a `forkPoint` this session reported, dropping every
   * turn after it; absent, back to before the first turn (#1175, Codex `thread/revert`). Only
   * the conversation: files the dropped turns changed stay as they are. Refused while a turn
   * runs. Only a session whose agent can do it has it (the Codex app-server driver).
   */
  rewindConversation?(at?: string): Promise<{ removedTurns: number }>;
  /**
   * The role subagents the agent started in this session (#1141), running and recently ended:
   * only a session that defines Orrery roles as subagents (the Claude Agent SDK route) has them.
   */
  readonly subagentTasks?: readonly {
    readonly taskId: string;
    readonly role: string;
    readonly toolUseId?: string | undefined;
    readonly background: boolean;
    readonly status: "running" | "completed" | "failed" | "stopped";
  }[];
  /**
   * Stops one running role subagent (#1141), leaving the turn that started it running. Only a
   * session that defines Orrery roles as subagents has it; a task that is not one of its running
   * role subagents is refused with `RUN_STATE`.
   */
  stopSubagent?(taskId: string): Promise<void>;
  readonly closed: Promise<void>;
  /**
   * Resolves once the agent process this session owns is confirmed gone, which can be later
   * than `closed` (the connection) and later than a `close()` whose cleanup could not observe
   * the exit. Session caps (#873) return a slot on this, so a queued open never starts beside
   * a process that is still alive. Rejects when the exit cannot be observed at all, which is
   * not evidence it is gone. Optional: a transport without an owned process omits it,
   * and then `close()` settling stands in for it.
   */
  readonly terminated?: Promise<void>;
  /**
   * What the agent said at `initialize` it accepts in a prompt beyond text. `embeddedContext`
   * is ACP's `promptCapabilities.embeddedContext`: whether a prompt may carry `resource`
   * blocks with their content inline, which is how skills reach a session (#337). Absent for a
   * transport that does not report it, which is treated as not accepted.
   */
  readonly promptCapabilities?: { readonly embeddedContext: boolean };
  /**
   * The session can ask the agent for a final answer of a given shape and returns it as
   * `TurnResult.finalAnswer` (#1172). Absent: a prompt with `outputSchema` is refused.
   */
  readonly structuredOutput?: boolean;
  /**
   * The session can run the agent's own code review (`PromptOptions.review`, #1176), and only
   * does so read-only. Absent: a prompt with `review` is refused.
   */
  readonly codeReview?: boolean;
  /**
   * The spool this session's native pre-tool hook writes tool-call telemetry to (#1000), when
   * the agent keeps it (`diagnostics.toolCalls: keep`) and the hook is installed, or the
   * in-process hook's lines on the Claude Agent SDK route (#1123). The session calls its
   * `finish()` when it ends; the engine attaches a consumer and drains it.
   */
  readonly hookTelemetry?: HookTelemetrySource;
  /**
   * What the session factory did about the agent's own memory (#1399), set only when project
   * memory is on; the engine records it on `agent.session.opened`.
   */
  readonly ownMemory?: AgentOwnMemoryRecord;
  /**
   * Subscribes to what the agent reports beside its tool calls (#1182): hook runs and applied
   * file diffs (the Codex app-server driver); tool results, denials, config changes, subagents,
   * prompts and compactions (the Claude Agent SDK driver, #1145). Only a session whose agent
   * announces them has it.
   */
  onReport?(listener: (report: AgentReportInput) => void): () => void;
  /** Claude Code's file checkpoints (#1139), on a Claude Agent SDK session that keeps them. */
  readonly fileCheckpoints?: FileCheckpoints;
  /**
   * Orrery's own local MCP servers (`localMcpServers`) this session actually serves its agent, by
   * name (#376): an agent without MCP over ACP, or one the route does not relay to, gets none. The
   * engine reads it to tell a peer participant's delivery mode (`tools` or `checkpoint`). Absent on
   * a route that does not report it.
   */
  readonly servedLocalMcpServers?: readonly string[];
  /**
   * `none`: the route took every tool of the agent's own away at the agent itself, so the only
   * tools its model has are the ones Orrery serves it (#1881, `OpenSessionOptions.ownTools`).
   * Absent: the agent has its own tools, whatever policy decides their calls.
   */
  readonly ownTools?: "none";
  prompt(input: string | acp.ContentBlock[], options?: PromptOptions): Promise<TurnResult>;
  /**
   * Runs `command` (an argv vector) in the agent's own sandbox, without a model turn (#1180),
   * once Orrery's policy allows it as it would an agent's command: a person is asked when the
   * policy says ask, and a command that is not allowed does not run (`outcome: "denied"`). Only
   * a session that has it runs one (the Codex app-server driver); not while a turn runs.
   */
  runCommand?(command: readonly string[], options?: CommandOptions): Promise<CommandResult>;
  /**
   * Hand a person's guidance to the turn that is running (#1174), marked as coming from a
   * person, or Orrery's framed peer messages (#1854, `from: "peer"`). Only a session whose agent
   * can add input to a running turn has it: the Codex app-server driver (`turn/steer`), and the
   * Claude Agent SDK driver opened with `liveSteer` (at the turn's next main-thread tool boundary,
   * through Orrery's PostToolUse hook). Never a second prompt. Refuses a closed or stopped
   * session and empty text.
   */
  steer?(text: string, options?: SteerOptions): Promise<SteerResult>;
  /**
   * The id of the turn running now, or undefined between turns (#1855): the same id the session
   * gives the tool calls it relays for that turn, cleared the moment the turn ends. What Orrery's
   * own routes into the session (the stdio peer shim) take as the live turn. Absent on a session
   * that does not say: such routes then find no turn.
   */
  activeTurnId?(): string | undefined;
  onUpdate(listener: (e: SessionUpdateEvent) => void): () => void;
  /**
   * The config options the agent advertises (model, mode, …), as last reported: from
   * `session/new`, a `setConfigOption` reply, or an unsolicited `config_option_update`.
   * Empty for an agent that advertises none.
   */
  readonly configOptions: readonly SessionConfigOption[];
  /**
   * Controls and diagnostics a person can use while the session runs (#1144, #1181). The Claude
   * Agent SDK and Codex app-server routes offer them; absent elsewhere.
   */
  readonly liveControls?: LiveSessionControls;
  /** Send `session/set_config_option`; the cache is replaced by the full list the agent returns. */
  setConfigOption(configId: string, value: string | boolean): Promise<SessionConfigOption[]>;
  cancel(): Promise<void>;
  close(): Promise<void>;
}

const STARTUP_TERMINATION = Symbol.for("orrery.agents.startupTermination");

/**
 * Attach the owned process's exit to a session-open failure. A failed open has no session to
 * carry `terminated`, and its bounded cleanup may have given up before the exit was observed
 * (`details.cleanup.details.cleanupIncomplete`), so a caller that counts live processes -
 * session caps (#873) - needs the exit itself. Non-enumerable: it never reaches a log or the
 * wire, and the error's shape is unchanged.
 */
export function withStartupTermination<E extends object>(error: E, terminated: Promise<unknown>): E {
  // A rejection (the exit cannot be observed) stays a rejection: it is not evidence the
  // process is gone. Marked handled here so an error nobody inspects raises no warning.
  const exited = terminated.then(() => undefined);
  void exited.catch(() => undefined);
  Object.defineProperty(error, STARTUP_TERMINATION, {
    value: exited,
    enumerable: false,
    configurable: true,
  });
  return error;
}

/** The exit attached by `withStartupTermination`, or undefined when the failure spawned nothing. */
export function startupTermination(error: unknown): Promise<void> | undefined {
  if (typeof error !== "object" || error === null) return undefined;
  return (error as { [STARTUP_TERMINATION]?: Promise<void> })[STARTUP_TERMINATION];
}

/** An agent's update as every route hands it to its session's listeners. */
export function sessionUpdateEvent(sessionId: string, raw: acp.SessionUpdate, at: number): SessionUpdateEvent {
  const { update, media } = takeUpdateMedia(raw);
  return { sessionId, raw, summary: summarize(update), ...(media.length ? { media } : {}), at };
}

/** Reduce an ACP update to the compact form stored in the event log. */
export function summarizeUpdate(u: acp.SessionUpdate): AgentUpdateSummary {
  return summarize(takeUpdateMedia(u).update);
}

function summarize(u: acp.SessionUpdate): AgentUpdateSummary {
  switch (u.sessionUpdate) {
    case "agent_message_chunk":
    case "agent_thought_chunk":
    case "user_message_chunk":
      return {
        kind: u.sessionUpdate,
        ...(u.content.type === "text" ? { text: u.content.text } : { text: `[${u.content.type}]` }),
      };
    case "tool_call":
      return {
        kind: u.sessionUpdate,
        toolCallId: u.toolCallId,
        title: u.title,
        ...(u.kind ? { toolKind: u.kind } : {}),
        ...(u.status ? { status: u.status } : {}),
        ...(u.locations ? { locations: u.locations.map((l) => l.path) } : {}),
        ...toolBodies(u),
      };
    case "tool_call_update":
      return {
        kind: u.sessionUpdate,
        toolCallId: u.toolCallId,
        ...(u.title ? { title: u.title } : {}),
        ...(u.kind ? { toolKind: u.kind } : {}),
        ...(u.status ? { status: u.status } : {}),
        ...(u.locations ? { locations: u.locations.map((l) => l.path) } : {}),
        ...toolBodies(u),
      };
    case "plan":
      return {
        kind: u.sessionUpdate,
        planEntries: u.entries.map((e) => ({ content: e.content, status: e.status, priority: e.priority })),
      };
    case "config_option_update":
      return { kind: u.sessionUpdate, text: describeConfigOptions(u.configOptions) };
    case "usage_update":
      return {
        kind: u.sessionUpdate,
        text: describeUsage(u),
        // Kept as a number too (#1402): memory consolidation's spend cap counts it.
        ...(u.cost && Number.isFinite(u.cost.amount) && u.cost.amount >= 0
          ? { cost: { amount: u.cost.amount, currency: u.cost.currency } }
          : {}),
        ...usageTokens(u),
      };
    case "notice":
      return { kind: u.sessionUpdate, text: u.description ? `${u.title}. ${u.description}` : u.title };
    default:
      return { kind: (u as { sessionUpdate: string }).sessionUpdate };
  }
}

/**
 * The session's token totals, from the `_meta.orrery.tokens` Orrery's own Claude and Codex routes set:
 * there `input` is what no cache served, here it is all of it. Left out when a count makes no sense.
 */
function usageTokens(u: { _meta?: Record<string, unknown> | null | undefined }): { tokens?: AgentTokens } {
  const t = (u._meta?.["orrery"] as { tokens?: Record<string, unknown> } | undefined)?.tokens;
  if (!t) return {};
  const cacheWrite = t["cacheCreation"];
  const parsed = AgentTokensSchema.safeParse({
    input: Number(t["input"]) + Number(t["cacheRead"]) + Number(cacheWrite ?? 0),
    cachedInput: t["cacheRead"],
    ...(cacheWrite === undefined ? {} : { cacheWrite }),
    output: t["output"],
    ...(t["partial"] === true ? { partial: true } : {}),
  });
  return parsed.success ? { tokens: parsed.data } : {};
}

/** `12,345 of 200,000 context tokens used · ~$0.42 so far (estimate)`. */
function describeUsage(u: { used: number; size: number; cost?: { amount: number; currency: string } | null }): string {
  const n = (v: number) => (Number.isFinite(v) ? Math.max(0, Math.round(v)).toLocaleString("en-US") : "?");
  // No size: the agent did not say how large its context window is.
  const context = `${n(u.used)}${u.size > 0 ? ` of ${n(u.size)}` : ""} context tokens used`;
  if (!u.cost || !Number.isFinite(u.cost.amount)) return context;
  const amount =
    u.cost.currency === "USD" ? `$${u.cost.amount.toFixed(2)}` : `${u.cost.amount.toFixed(2)} ${u.cost.currency}`;
  return `${context} · ~${amount} so far (estimate)`;
}

/**
 * The tool call's args and result, capped here - at write time - so what lands
 * in the event log is what every later reader sees. ACP's own fields come
 * first: `rawInput` is the arguments, `rawOutput` the structured result. An
 * agent that sends no `rawOutput` still sends `content` (the text, diff or
 * terminal output a host would render), so that stands in for the result
 * rather than leaving a finished call with nothing to expand.
 */
function toolBodies(u: {
  rawInput?: unknown;
  rawOutput?: unknown;
  content?: acp.ToolCallContent[] | null | undefined;
}): { args?: ToolCallBody; result?: ToolCallBody } {
  const args = toolCallBody(u.rawInput);
  const result = toolCallBody(u.rawOutput ?? (u.content?.length ? u.content : undefined));
  return { ...(args ? { args } : {}), ...(result ? { result } : {}) };
}
