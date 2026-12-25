/**
 * Orrery's own tools on the Claude Agent SDK route (#1142), served to Claude as one in-process SDK
 * MCP server named `orrery` (`type: "sdk"`, so Claude sees `mcpServer.source: "sdk"`).
 *
 * **`read_file`.** With the agent's `claudeCode.read: orrery`, Claude's built-in `Read` is taken
 * away (`disallowedTools`) and its name points at this tool (`toolAliases`), so every file Claude
 * reads is read by Orrery, as an ACP agent's `fs/read_text_file` is (`acp-session.ts`), with the
 * same checks in the same order:
 *
 * 1. The session must be admitted and the turn live.
 * 2. The path must be absolute and inside the session's directories (the working directory and
 *    `additionalDirectories`), and not one of Orrery's own files (C4-01).
 * 3. Links are followed and the file it reaches must still be inside those directories; the
 *    policy decides both the path as written and the file reached, and the stricter answer
 *    stands (`resolveOwnedFsTarget`, `stricterExplanation`).
 * 4. Only an ordinary file is read, bound to the identity the decision saw (`bindOwnedFs`).
 * 5. The policy decides the read as `Read <path>` of kind `read`: an allow reads it; an ask goes
 *    to a person with one-time options only, and the policy is read again after the answer; a
 *    deny, or anything else, refuses it (`authorizeRead` in `permission-bridge.ts`).
 * 6. With the engine's recorder, the authorization is recorded durably before the I/O
 *    (`agent.fs.authorized`), and its outcome after (`agent.fs.completed`); a record that
 *    cannot be written refuses the read.
 * 7. In the step that starts the I/O: the policy is read again and must still allow it, the turn
 *    must be the same live one, and the path must still reach the very file bound. The read then
 *    checks that identity again on the open descriptor (`readBound`).
 * 8. After the read and its record, before anything is returned: the policy is read again, and
 *    the turn and the authorization must still hold; otherwise the read stays recorded as it
 *    happened and Claude gets no contents.
 *
 * Nothing about what a path leads to (a link out of the directories, a directory, a path that
 * cannot be resolved) is told before the read is authorized: such a path is decided as written
 * first, and a caller refused there hears what any refused read hears.
 *
 * The file's text goes to Claude as Claude Code's own `Read` gives it: numbered lines from
 * `offset` (1-based), at most `limit` of them (2000 by default), long lines cut. Nothing in it is
 * redacted, as on the ACP route: what Claude edits has to match the file.
 *
 * Only on Orrery's own machine: on an SSH host (#1130) the files Claude works on are there, and
 * Orrery would read its own instead, so the session is refused (`claudeSdkOrreryReadRefusal`).
 *
 * **`report_deliverable` and `update_plan`** are on every session of this route. Claude tells
 * Orrery through them what the step asked of it, and both show on the step as the run records it:
 *
 * - `report_deliverable` names one of this turn's deliverables (by its name or its path, as the
 *   prompt's deliverables block lists them) once its file is written. Orrery checks that it is one
 *   of them and that the file is there, says so on the step (a notice, `Deliverable reported`),
 *   and tells Claude. It changes nothing: the step still collects and checks every deliverable
 *   when the turn ends, as before, so a report is never taken as a deliverable that is valid.
 * - `update_plan` replaces the step's plan with the entries given, as Claude Code's own
 *   `TodoWrite` does (both become the same `plan` update).
 *
 * Both answer only in a live turn, and neither touches a file or is a call the policy is asked
 * about. Claude's text in them is bounded before it reaches the step.
 */
import type { McpSdkServerConfigWithInstance } from "@anthropic-ai/claude-agent-sdk";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { CallToolRequestSchema, ListToolsRequestSchema, type CallToolResult } from "@modelcontextprotocol/sdk/types.js";
import type * as acp from "@agentclientprotocol/sdk";
import { describeError, OrreryError, type Logger, type PermissionPolicy } from "@orrery/core";
import { isAbsolute, relative } from "node:path";
import { randomUUID } from "node:crypto";
import { fsDisplay, type FsAuthorizationRecord, type FsOutcomeRecorder } from "../acp-session.js";
import { isHostFileMissing, type AgentHost } from "../host.js";
import { resolveOwnedFsTarget } from "../owned-fs-gate.js";
import { bindOwnedFs, OwnedFsNotDispatched, OwnedFsTooLarge, stillBound } from "../owned-fs-io.js";
import { protectedPathFor, type PermissionRuleRecord, type ProtectedPaths } from "../permissions.js";
import type { TurnDeliverable } from "../session.js";
import { callLocalMcpTool, type LocalMcpServer } from "../mcp-relay.js";
import { MEMORY_TOOL_POLICY_REFUSALS } from "../memory-tools-in-process.js";
import { boundedPeerSignal } from "../peer-tool-policy.js";

/** The in-process server's name: Claude's tools from it are `mcp__orrery__<tool>`. */
export const ORRERY_SDK_SERVER = "orrery";
export const ORRERY_READ_TOOL = "read_file";
/** The name Claude calls Orrery's read by. */
export const CLAUDE_ORRERY_READ = `mcp__${ORRERY_SDK_SERVER}__${ORRERY_READ_TOOL}`;
export const ORRERY_DELIVERABLE_TOOL = "report_deliverable";
export const ORRERY_PLAN_TOOL = "update_plan";
/** The names Claude calls Orrery's step tools by. */
export const CLAUDE_ORRERY_DELIVERABLE = `mcp__${ORRERY_SDK_SERVER}__${ORRERY_DELIVERABLE_TOOL}`;
export const CLAUDE_ORRERY_PLAN = `mcp__${ORRERY_SDK_SERVER}__${ORRERY_PLAN_TOOL}`;
/** Most entries a plan holds, and most characters of one entry or of a deliverable's note. */
export const ORRERY_PLAN_MAX_ENTRIES = 50;
export const ORRERY_TEXT_MAX = 500;
/** Claude Code's own tool that Orrery's read replaces. */
export const CLAUDE_NATIVE_READ = "Read";
/** Lines read when Claude names no `limit`, as Claude Code's `Read`. */
export const ORRERY_READ_DEFAULT_LIMIT = 2000;
/** Longest line given whole; the rest of a longer one is cut, as Claude Code's `Read`. */
export const ORRERY_READ_LINE_MAX = 2000;
/**
 * The largest file Orrery reads for Claude (bytes). The read itself is bounded on the verified descriptor
 * (`readBound`'s `maxBytes`): Orrery never takes more of a file into memory than this and one byte.
 */
export const ORRERY_READ_MAX_FILE_BYTES = 4 * 1024 * 1024;
/** Most characters one read returns; past it the text stops and says where to go on from. */
export const ORRERY_READ_MAX_CHARS = 256 * 1024;

/** What Claude is told when Orrery does not read a file. Fixed text: nothing from the file system. */
export const ORRERY_READ_REFUSALS = {
  notAdmitted: "Orrery did not read the file: the session was not admitted.",
  noTurn: "Orrery reads files only during a live turn; the file was not read.",
  badInput:
    "Orrery did not read the file: file_path must be an absolute path, and offset and limit positive whole numbers.",
  outside: "Orrery did not read the file: it is outside the session's directories.",
  outsideLinked: "Orrery did not read the file: once links are followed it is outside the session's directories.",
  unresolvable: "Orrery did not read the file: its path cannot be resolved.",
  protected: "Orrery keeps this path from agents; the file was not read.",
  notFile: "Orrery did not read the file: it is not an ordinary file, or its identity cannot be established.",
  missing: "File does not exist.",
  tooLarge: `Orrery did not read the file: it is larger than ${ORRERY_READ_MAX_FILE_BYTES / (1024 * 1024)} MiB, the most Orrery reads. Read a smaller file, or look into this one with a shell command.`,
  unrecorded: "Orrery did not read the file: the read could not be recorded, so it did not start.",
  changed: "Orrery did not read the file: the policy, the turn or the file changed before the read started.",
  withheld:
    "Orrery did not hand over the file's contents: the turn ended or the policy changed before they could be delivered.",
  failed: "Orrery could not read the file.",
} as const;

/** What Claude is told by the step tools. Fixed text, apart from the names Orrery itself gave the step. */
export const ORRERY_STEP_REFUSALS = {
  noTurn: "Orrery takes this only during a live turn.",
  badPlan: `Orrery did not take the plan: entries must be 1 to ${ORRERY_PLAN_MAX_ENTRIES} items, each with content (at most ${ORRERY_TEXT_MAX} characters) and status pending, in_progress or completed.`,
  badReport: `Orrery did not take the report: deliverable must name one of this step's deliverables, and note be at most ${ORRERY_TEXT_MAX} characters.`,
  noDeliverables: "This step asks for no deliverables, so there is nothing to report.",
  failed: "Orrery could not check the deliverable.",
} as const;

/** What the step tools see of the session: its live turn, that turn's deliverables, and the step's record. */
export interface OrreryStepToolsOptions {
  liveTurn: () => { id: string } | undefined;
  /** This turn's deliverables, as the step gave them (`PromptOptions.turn`); none outside a step. */
  deliverables: () => readonly TurnDeliverable[];
  /** Whether a deliverable's file is there now, on the agent's host. */
  exists: (path: string) => Promise<boolean>;
  /** Puts an update on the step, as the session's own updates are. */
  emit: (update: acp.SessionUpdate) => void;
  logger: Logger;
}

/**
 * The peer tools on this route (#376; experimental `peer-collaboration`): the engine's `orrery-peers`
 * server (`peerToolsMcpServer`), answered on the in-process `orrery` server under the same tool
 * names. Claude's role subagents share the session's participant, so their calls are the step's.
 */
export interface OrreryPeerToolsOptions {
  server: LocalMcpServer;
  liveTurn: () => { id: string; signal: AbortSignal } | undefined;
  /** Orrery's policy for this call (`authorizePeerTool`): a refusal's text, or undefined to run it. */
  authorize: (tool: string, toolUseId: string | undefined, signal: AbortSignal) => Promise<string | undefined>;
}

/**
 * Orrery's project memory tools on this route (#1815): the engine's `orrery-memory` server
 * (`inProcessMemoryServer`), answered on the in-process `orrery` server as `mcp__orrery__memory_search`, ….
 * Always in Claude's tool list, never deferred behind its ToolSearch, as on the ACP route.
 */
export interface OrreryMemoryToolsOptions {
  server: LocalMcpServer;
  liveTurn: () => { id: string; signal: AbortSignal } | undefined;
  /** Orrery's policy for this call (`authorizeMemoryTool`): a refusal's text, or undefined to run it. */
  authorize: (
    tool: string,
    args: unknown,
    toolUseId: string | undefined,
    signal: AbortSignal,
  ) => Promise<string | undefined>;
  logger: Logger;
}

/** What the permission bridge decided for one read (`authorizeRead`). */
export interface OrreryReadAuthorization {
  /** The live turn it was authorized in. */
  turnId: string;
  /** `allow` by the policy, `judged` by a plain-language rule (#1148), or `ask:allow_once` by a person. */
  decision: string;
  /**
   * A judged read (#1148): the opened file must still have a single hard link, so no other name of it
   * can sit outside the directories or under a protected path, as when the judge was shown it.
   */
  singleLink?: true | undefined;
  rule?: PermissionRuleRecord | undefined;
  /** Whether `policy`, read again just before the I/O, still lets this read through. */
  stillAllowed: (policy: PermissionPolicy) => boolean;
  /** Whether the turn it was authorized in is still the live one. */
  live: () => boolean;
}

/** A read the bridge refused, with what Claude is told. */
export class OrreryReadRefused extends Error {}

export interface OrreryReadOptions {
  /** The session's directories: its working directory first, then `additionalDirectories`. */
  roots: readonly string[];
  protectedPaths?: ProtectedPaths | undefined;
  /** Orrery's own machine, which reads bound to a file's identity (`fs.bound`). */
  host: Pick<AgentHost, "fs">;
  /** Resolves true once the session is open, false if it never is: nothing is read before. */
  admitted: Promise<boolean>;
  /** The live turn, or undefined: checked first, before anything else is looked at. */
  liveTurn: () => { id: string } | undefined;
  /** Decides the read by Orrery's policy and people (`permission-bridge.ts`); throws `OrreryReadRefused`. */
  authorize: (
    path: string,
    resolved: string,
    toolUseId: string | undefined,
    signal: AbortSignal,
    /** The existing file the read is bound to: only a read of this very file may be judged (#1148). */
    binding?: { readonly identity: string; readonly exists: boolean },
  ) => Promise<OrreryReadAuthorization>;
  /** The policy as it is now, for the check in the step that starts the I/O. */
  currentPolicy: () => Promise<PermissionPolicy>;
  /**
   * The engine's durable record of Orrery's own file executor (#703). Required: no read starts
   * without its authorization recorded first, so a session without a recorder reads nothing.
   */
  recordFsOperation: ((record: FsAuthorizationRecord) => Promise<FsOutcomeRecorder>) | undefined;
  /** A refusal before the policy was read, for the run log (`fs:` decisions, as on the ACP route). */
  onRefused?: ((info: { toolCallId?: string; title: string; decision: string }) => void) | undefined;
  logger: Logger;
}

/** Claude's tool-use key in an MCP request's `_meta`. */
const TOOL_USE_META = "claudecode/toolUseId";

/** Keeps a tool in Claude's list from the start, never behind its ToolSearch (the SDK's `alwaysLoad`). */
const ALWAYS_LOAD_META = "anthropic/alwaysLoad";

const READ_INPUT_SCHEMA = {
  type: "object",
  properties: {
    file_path: { type: "string", description: "The absolute path to the file to read" },
    offset: {
      type: "integer",
      minimum: 1,
      description: "The line number to start reading from. Only provide if the file is too large to read at once",
    },
    limit: {
      type: "integer",
      minimum: 1,
      description: "The number of lines to read. Only provide if the file is too large to read at once",
    },
  },
  required: ["file_path"],
  additionalProperties: false,
} as const;

const READ_DESCRIPTION =
  "Reads a text file from the local filesystem. Orrery performs the read itself, after checking its permission " +
  "policy, and may ask a person first. file_path must be an absolute path inside the session's directories. " +
  `By default it reads up to ${ORRERY_READ_DEFAULT_LIMIT} lines from the start of the file; offset (1-based line ` +
  `number) and limit read part of a longer file. Lines longer than ${ORRERY_READ_LINE_MAX} characters are cut. ` +
  "The result numbers each line, cat -n style, starting at 1; the numbers are not part of the file.";

const PLAN_INPUT_SCHEMA = {
  type: "object",
  properties: {
    entries: {
      type: "array",
      minItems: 1,
      maxItems: ORRERY_PLAN_MAX_ENTRIES,
      items: {
        type: "object",
        properties: {
          content: { type: "string", maxLength: ORRERY_TEXT_MAX, description: "What this step of the plan does" },
          status: { type: "string", enum: ["pending", "in_progress", "completed"] },
          priority: { type: "string", enum: ["high", "medium", "low"] },
        },
        required: ["content", "status"],
        additionalProperties: false,
      },
    },
  },
  required: ["entries"],
  additionalProperties: false,
} as const;

const DELIVERABLE_INPUT_SCHEMA = {
  type: "object",
  properties: {
    deliverable: {
      type: "string",
      description: "The deliverable's name, or its exact path, as the deliverables block in the task lists it",
    },
    note: { type: "string", maxLength: ORRERY_TEXT_MAX, description: "One or two sentences on what it holds" },
  },
  required: ["deliverable"],
  additionalProperties: false,
} as const;

/** Claude's view of Orrery's own tools: one in-process server, `orrery`, with the tools it is given. */
export function claudeSdkOrreryServer(o: {
  read?: OrreryReadOptions | undefined;
  step?: OrreryStepToolsOptions | undefined;
  peers?: OrreryPeerToolsOptions | undefined;
  memory?: OrreryMemoryToolsOptions | undefined;
}): McpSdkServerConfigWithInstance {
  const instance = new McpServer({ name: ORRERY_SDK_SERVER, version: "1" }, { capabilities: { tools: {} } });
  const read = o.read ? orreryRead(o.read) : undefined;
  const step = o.step;
  const peers = o.peers;
  const memory = o.memory;
  instance.server.setRequestHandler(ListToolsRequestSchema, () => ({
    tools: [
      ...(read
        ? [
            {
              name: ORRERY_READ_TOOL,
              description: READ_DESCRIPTION,
              inputSchema: READ_INPUT_SCHEMA as unknown as { type: "object" },
              annotations: { readOnlyHint: true, openWorldHint: false },
            },
          ]
        : []),
      ...(step
        ? [
            {
              name: ORRERY_DELIVERABLE_TOOL,
              description:
                "Tells Orrery that one of this step's deliverables is written. Name it as the task's deliverables block " +
                "does, by name or exact path, once its file is in place. Orrery checks the file is there and shows the " +
                "report on the step; every deliverable is still checked when your turn ends.",
              inputSchema: DELIVERABLE_INPUT_SCHEMA as unknown as { type: "object" },
              annotations: { readOnlyHint: true, openWorldHint: false },
            },
            {
              name: ORRERY_PLAN_TOOL,
              description:
                "Replaces the plan Orrery shows on this step with these entries, in order. Keep one entry in_progress " +
                "while you work on it, and send the whole plan each time.",
              inputSchema: PLAN_INPUT_SCHEMA as unknown as { type: "object" },
              annotations: { readOnlyHint: true, openWorldHint: false },
            },
          ]
        : []),
      // The peer tools (#376), as the node's grant lists them: `mcp__orrery__peer_send`, …
      ...(peers
        ? peers.server.tools.map((tool) => ({ ...tool, inputSchema: tool.inputSchema as { type: "object" } }))
        : []),
      // The project memory tools (#1815) the owner opted in to: `mcp__orrery__memory_search`, …
      ...(memory
        ? memory.server.tools.map((tool) => ({
            ...tool,
            inputSchema: tool.inputSchema as { type: "object" },
            _meta: { [ALWAYS_LOAD_META]: true },
          }))
        : []),
    ],
  }));
  instance.server.setRequestHandler(CallToolRequestSchema, async (request, extra): Promise<CallToolResult> => {
    const meta = request.params._meta as Record<string, unknown> | undefined;
    const toolUseId = typeof meta?.[TOOL_USE_META] === "string" ? meta[TOOL_USE_META] : undefined;
    const name = request.params.name;
    if (name === ORRERY_READ_TOOL && read) return read(request.params.arguments, toolUseId, extra.signal);
    if (name === ORRERY_PLAN_TOOL && step) return updatePlan(step, request.params.arguments);
    if (name === ORRERY_DELIVERABLE_TOOL && step)
      return reportDeliverable(step, request.params.arguments, extra.signal);
    if (peers && peers.server.tools.some((tool) => tool.name === name)) {
      // Answered in Orrery's process for the session's live turn; outside one the handlers refuse.
      const turn = peers.liveTurn();
      if (turn) {
        // Orrery's policy decides it as on the ACP relay: the grant stands in for the default only.
        const refused = await peers.authorize(name, toolUseId, extra.signal);
        if (refused !== undefined) return refusal(refused);
      }
      // Bound by the request, the turn (the call ends with it) and the server's own deadline.
      const signal = boundedPeerSignal(
        turn ? AbortSignal.any([extra.signal, turn.signal]) : extra.signal,
        peers.server,
      );
      const answer = await peers.server.call(name, request.params.arguments ?? {}, signal, {
        ...(turn ? { turnId: turn.id } : {}),
        // Claude's own tool use id: a repeated delivery of one call derives the same send key.
        ...(toolUseId ? { toolCallId: toolUseId } : {}),
      });
      return { content: answer.content, ...(answer.isError ? { isError: true } : {}) };
    }
    if (memory && memory.server.tools.some((tool) => tool.name === name)) {
      const args = request.params.arguments ?? {};
      const turn = memory.liveTurn();
      // Decided, and recorded on the step, as on the ACP relay; outside a live turn it is refused.
      const refused = await memory.authorize(name, args, toolUseId, extra.signal);
      if (refused !== undefined) return refusal(refused);
      // The turn it was asked in, never a later one; the server's deadline runs from here.
      if (!turn || memory.liveTurn()?.id !== turn.id) return refusal(MEMORY_TOOL_POLICY_REFUSALS["no-turn"]);
      const answer = await callLocalMcpTool(
        memory.server,
        name,
        args,
        boundedPeerSignal(AbortSignal.any([extra.signal, turn.signal]), memory.server),
        { turnId: turn.id, toolCallId: toolUseId, logger: memory.logger },
      );
      return { content: answer.content, ...(answer.isError ? { isError: true } : {}) };
    }
    return refusal(`Orrery has no tool named ${JSON.stringify(String(name).slice(0, 64))}.`);
  });
  return { type: "sdk", name: ORRERY_SDK_SERVER, instance };
}

/** `update_plan`: the step's plan, replaced whole, as `TodoWrite` replaces it. */
function updatePlan(o: OrreryStepToolsOptions, args: unknown): CallToolResult {
  if (!o.liveTurn()) return refusal(ORRERY_STEP_REFUSALS.noTurn);
  const raw = (args as { entries?: unknown } | null | undefined)?.entries;
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > ORRERY_PLAN_MAX_ENTRIES)
    return refusal(ORRERY_STEP_REFUSALS.badPlan);
  const entries: acp.PlanEntry[] = [];
  for (const e of raw as unknown[]) {
    const entry = e as { content?: unknown; status?: unknown; priority?: unknown } | null;
    if (
      typeof entry?.content !== "string" ||
      entry.content.trim() === "" ||
      entry.content.length > ORRERY_TEXT_MAX ||
      !PLAN_STATUSES.has(entry.status as string) ||
      (entry.priority !== undefined && !PLAN_PRIORITIES.has(entry.priority as string))
    )
      return refusal(ORRERY_STEP_REFUSALS.badPlan);
    entries.push({
      content: entry.content,
      status: entry.status as acp.PlanEntryStatus,
      priority: (entry.priority as acp.PlanEntryPriority | undefined) ?? "medium",
    });
  }
  o.emit({ sessionUpdate: "plan", entries });
  const done = entries.filter((e) => e.status === "completed").length;
  return { content: [{ type: "text", text: `Plan updated: ${entries.length} entries, ${done} completed.` }] };
}

/** `report_deliverable`: one of this turn's deliverables, said on the step once its file is there. */
async function reportDeliverable(
  o: OrreryStepToolsOptions,
  args: unknown,
  signal: AbortSignal,
): Promise<CallToolResult> {
  // The turn the call came in: a report lands on that step or on none (a pooled session moves on).
  const turn = o.liveTurn();
  if (!turn || signal.aborted) return refusal(ORRERY_STEP_REFUSALS.noTurn);
  const a = args as { deliverable?: unknown; note?: unknown } | null | undefined;
  const asked = a?.deliverable;
  const note = a?.note;
  if (typeof asked !== "string" || (note !== undefined && (typeof note !== "string" || note.length > ORRERY_TEXT_MAX)))
    return refusal(ORRERY_STEP_REFUSALS.badReport);
  const all = o.deliverables();
  if (all.length === 0) return refusal(ORRERY_STEP_REFUSALS.noDeliverables);
  const wanted = asked.trim();
  const found = all.find((d) => d.path === wanted) ?? all.find((d) => d.name !== undefined && d.name === wanted);
  if (!found)
    return refusal(
      `${ORRERY_STEP_REFUSALS.badReport} This step's deliverables: ${all.map((d) => d.name ?? d.path).join(", ")}.`,
    );
  const label = found.name ?? found.path;
  let there: boolean;
  try {
    there = await o.exists(found.path);
  } catch (error) {
    o.logger.warn("Orrery could not check a reported deliverable", { error: describeError(error) });
    return refusal(ORRERY_STEP_REFUSALS.failed);
  }
  // The turn may have ended, or the call been cancelled, while the host was asked: nothing is said
  // on a step after it, and never on a later turn's step.
  if (o.liveTurn()?.id !== turn.id || signal.aborted) return refusal(ORRERY_STEP_REFUSALS.noTurn);
  if (!there) return refusal(`Nothing is at ${found.path} yet. Write the deliverable there first, then report it.`);
  const text = typeof note === "string" ? note.trim() : "";
  o.emit({
    sessionUpdate: "notice",
    severity: "info",
    title: `Deliverable reported: ${label}`,
    ...(text ? { description: text } : {}),
    _meta: { orrery: { deliverableReported: { path: found.path, ...(found.name ? { name: found.name } : {}) } } },
  });
  return {
    content: [
      {
        type: "text",
        text: `Reported ${label} (${found.path}). Orrery checks every deliverable when your turn ends.`,
      },
    ],
  };
}

const PLAN_STATUSES: ReadonlySet<string> = new Set(["pending", "in_progress", "completed"]);
const PLAN_PRIORITIES: ReadonlySet<string> = new Set(["high", "medium", "low"]);

/**
 * Why a session cannot have Orrery's read, or undefined when it can: only where Orrery reads the
 * very files Claude works on, with reads bound to a file's identity.
 */
export function claudeSdkOrreryReadRefusal(
  agentId: string,
  o: {
    remoteHostId?: string | undefined;
    host?: Pick<AgentHost, "fs"> | undefined;
    /** Whether the session records each read before its I/O (`recordFsOperation`). */
    recorded: boolean;
  },
): OrreryError | undefined {
  if (o.remoteHostId !== undefined)
    return new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agentId} has claudeCode.read: orrery, but its Claude Code runs on host ${o.remoteHostId}, whose files Orrery ` +
        `does not read. Orrery refuses the session rather than read its own files instead; remove read: orrery to run it there.`,
      { agentId, host: o.remoteHostId },
    );
  if (!o.host?.fs.bound)
    return new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agentId} has claudeCode.read: orrery, and this host cannot bind a read to the file it decided.`,
      { agentId },
    );
  if (!o.recorded)
    return new OrreryError(
      "NOT_SUPPORTED",
      `agent ${agentId} has claudeCode.read: orrery, and this session has no record of Orrery's file reads; ` +
        `Orrery reads nothing it has not first recorded.`,
      { agentId },
    );
  return undefined;
}

function orreryRead(o: OrreryReadOptions) {
  return async (args: unknown, toolUseId: string | undefined, signal: AbortSignal): Promise<CallToolResult> => {
    const input = readInput(args);
    const title = `Read ${input?.path ?? ""}`.trimEnd();
    const refused = (decision: string, text: string): CallToolResult => {
      o.onRefused?.({ ...(toolUseId ? { toolCallId: toolUseId } : {}), title, decision: `fs:${decision}` });
      return refusal(text);
    };
    if (!(await o.admitted)) return refused("not-admitted", ORRERY_READ_REFUSALS.notAdmitted);
    if (!o.liveTurn() || signal.aborted) return refused("no-turn", ORRERY_READ_REFUSALS.noTurn);
    if (!input) return refused("bad-input", ORRERY_READ_REFUSALS.badInput);
    const { path } = input;
    if (!withinRoots(path, o.roots)) return refused("outside", ORRERY_READ_REFUSALS.outside);
    if (protectedPathFor(path, "read", o.protectedPaths) !== undefined) {
      o.logger.warn("Claude's read refused: the path is Orrery's own", { path });
      return refused("deny:protected", ORRERY_READ_REFUSALS.protected);
    }
    // Where it really lands, links followed, and the file there by identity (#703).
    const target = resolveOwnedFsTarget(path, o.roots);
    const bound = o.host.fs.bound;
    const binding = target.ok && bound ? bindOwnedFs(target.io) : undefined;
    if (!target.ok || !bound || !binding) {
      // Nothing about the target is told before the read is authorized (#1623 review): the path as
      // written is decided first, so a caller refused there hears what any refused read hears,
      // whatever lies behind the path. Only an authorized caller learns why nothing was read.
      try {
        await o.authorize(path, path, toolUseId, signal);
      } catch (error) {
        if (error instanceof OrreryReadRefused) return refusal(error.message);
        o.logger.warn("Orrery could not decide Claude's read; refusing it", { error: describeError(error) });
        return refused("failed", ORRERY_READ_REFUSALS.failed);
      }
      if (!target.ok)
        return refused(
          target.reason,
          target.reason === "outside" ? ORRERY_READ_REFUSALS.outsideLinked : ORRERY_READ_REFUSALS.unresolvable,
        );
      return refused("not-a-file", ORRERY_READ_REFUSALS.notFile);
    }
    // The policy and its people: the bridge records each decision it reaches.
    let authorized: OrreryReadAuthorization;
    try {
      authorized = await o.authorize(path, target.asWritten, toolUseId, signal, binding);
    } catch (error) {
      if (error instanceof OrreryReadRefused) return refusal(error.message);
      o.logger.warn("Orrery could not decide Claude's read; refusing it", { error: describeError(error) });
      return refused("failed", ORRERY_READ_REFUSALS.failed);
    }
    // No recorder, no read: every read Orrery performs is recorded before its I/O.
    if (!o.recordFsOperation) return refused("unrecorded", ORRERY_READ_REFUSALS.unrecorded);
    let recordOutcome: FsOutcomeRecorder | undefined;
    {
      try {
        recordOutcome = await o.recordFsOperation({
          operationId: randomUUID(),
          turnId: authorized.turnId,
          access: "read",
          display: fsDisplay(path, o.roots),
          ...(target.io !== path ? { linked: true as const } : {}),
          io: "bound",
          decision: authorized.decision,
          ...(authorized.rule ? { rule: authorized.rule } : {}),
        });
      } catch (error) {
        o.logger.warn("the read's authorization could not be recorded; refusing it", {
          path,
          error: describeError(error),
        });
        return refusal(ORRERY_READ_REFUSALS.unrecorded);
      }
    }
    const outcome = async (result: "completed" | "failed" | "not-dispatched") => {
      await recordOutcome?.(result).catch((error: unknown) =>
        o.logger.warn("the read's outcome could not be recorded", { path, error: describeError(error) }),
      );
    };
    // Recording took time: the policy as it is now, the same live turn, the very file bound.
    let current: PermissionPolicy | undefined;
    try {
      current = await o.currentPolicy();
    } catch {
      current = undefined;
    }
    if (
      current === undefined ||
      signal.aborted ||
      !authorized.live() ||
      !authorized.stillAllowed(current) ||
      !stillBound(path, binding)
    ) {
      await outcome("not-dispatched");
      return refusal(ORRERY_READ_REFUSALS.changed);
    }
    let content: string;
    try {
      content = await bound.read(binding, {
        maxBytes: ORRERY_READ_MAX_FILE_BYTES,
        ...(authorized.singleLink ? { singleLink: true } : {}),
      });
    } catch (error) {
      if (error instanceof OwnedFsNotDispatched) {
        await outcome("not-dispatched");
        return refusal(ORRERY_READ_REFUSALS.changed);
      }
      if (error instanceof OwnedFsTooLarge) {
        await outcome("failed");
        return refused("too-large", ORRERY_READ_REFUSALS.tooLarge);
      }
      await outcome("failed");
      // Past the policy, so a path the policy refuses never learns whether it exists.
      if (isHostFileMissing(error)) return refusal(ORRERY_READ_REFUSALS.missing);
      o.logger.warn("Orrery's read of a file failed", { path, error: describeError(error) });
      return refusal(ORRERY_READ_REFUSALS.failed);
    }
    // The read happened, and is recorded as it happened.
    await outcome("completed");
    // The contents go to Claude only while the turn and the authorization still hold after every
    // wait since the last check (the read, the outcome's record, this policy read) (#1623 review).
    let after: PermissionPolicy | undefined;
    try {
      after = await o.currentPolicy();
    } catch {
      after = undefined;
    }
    if (after === undefined || signal.aborted || !authorized.live() || !authorized.stillAllowed(after))
      return refused("withheld", ORRERY_READ_REFUSALS.withheld);
    return { content: [{ type: "text", text: numbered(content, input.offset, input.limit) }] };
  };
}

function readInput(args: unknown): { path: string; offset: number; limit: number } | undefined {
  if (typeof args !== "object" || args === null) return undefined;
  const a = args as Record<string, unknown>;
  const path = a["file_path"];
  if (typeof path !== "string" || !isAbsolute(path)) return undefined;
  const positive = (v: unknown, fallback: number) =>
    v === undefined || v === null ? fallback : Number.isSafeInteger(v) && (v as number) >= 1 ? (v as number) : NaN;
  const offset = positive(a["offset"], 1);
  const limit = positive(a["limit"], ORRERY_READ_DEFAULT_LIMIT);
  if (Number.isNaN(offset) || Number.isNaN(limit)) return undefined;
  return { path, offset, limit };
}

/** The lines from `offset`, at most `limit`, numbered cat -n style, within `ORRERY_READ_MAX_CHARS`. */
export function numbered(content: string, offset: number, limit: number): string {
  const lines = content.split(/\r?\n/);
  // A final newline ends the last line; it does not start another.
  if (lines.length > 1 && lines[lines.length - 1] === "") lines.pop();
  if (content === "") return "<system-reminder>The file exists but is empty.</system-reminder>";
  if (offset > lines.length)
    return `<system-reminder>The file has ${lines.length} lines; offset ${offset} is past its end.</system-reminder>`;
  const out: string[] = [];
  let size = 0;
  const end = Math.min(lines.length, offset - 1 + limit);
  for (let i = offset - 1; i < end; i++) {
    const line = lines[i]!;
    const text = `${String(i + 1).padStart(6)}\t${line.length > ORRERY_READ_LINE_MAX ? `${line.slice(0, ORRERY_READ_LINE_MAX)}…` : line}`;
    if (size + text.length + 1 > ORRERY_READ_MAX_CHARS) {
      out.push(`<system-reminder>Output cut at line ${i}; read on with offset ${i + 1}.</system-reminder>`);
      return out.join("\n");
    }
    out.push(text);
    size += text.length + 1;
  }
  if (end < lines.length)
    out.push(
      `<system-reminder>Showing lines ${offset}-${end} of ${lines.length}; read on with offset ${end + 1}.</system-reminder>`,
    );
  return out.join("\n");
}

function withinRoots(path: string, roots: readonly string[]): boolean {
  return roots.some((root) => {
    const rel = relative(root, path);
    return rel === "" || (!rel.startsWith("..") && !isAbsolute(rel));
  });
}

function refusal(text: string): CallToolResult {
  return { content: [{ type: "text", text }], isError: true };
}
