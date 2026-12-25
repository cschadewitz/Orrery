/**
 * Orrery's own tools on the Codex app-server route (#1173), given to Codex as app-server dynamic
 * tools: one namespace, `orrery`, declared on `thread/start` (`dynamicTools`, experimental, so the
 * handshake asks for Codex's experimental API), each call coming back to Orrery as an
 * `item/tool/call` request that Orrery answers itself. The tools and their texts are the Claude
 * SDK route's (#1142, `claude-sdk/orrery-tools.ts`), so a model sees the same tools on both.
 *
 * - **`read_file`**: a file read Orrery performs itself, on Orrery's host and outside Codex's
 *   sandbox, so it is **off unless explicitly admitted** (`read`, with the engine's recorder):
 *   a session without it neither declares the tool nor reads, and refuses a call to it (a
 *   resumed thread may still offer it) before anything is looked at (#1638 review). Admitted, it
 *   gets the checks an ACP agent's `fs/read_text_file` gets (`acp-session.ts`), in the same order:
 *   1. The call must be for this session's thread and its live turn.
 *   2. The path must be absolute and inside the session's directories, and not one of Orrery's
 *      own files (C4-01).
 *   3. Links are followed and the file reached must still be inside those directories; the
 *      policy decides both the path as written and the file reached, and the stricter answer
 *      stands (`resolveOwnedFsTarget`, `stricterExplanation`).
 *   4. Only an ordinary file is read, bound to the identity the decision saw (`bindOwnedFs`).
 *   5. The policy decides the read as `Read <path>` of kind `read`: an allow reads it; an ask
 *      goes to a person with one-time options only, and the policy is read again after the
 *      answer; a deny, or anything else, refuses it.
 *   6. The authorization is recorded durably before the I/O (`agent.fs.authorized`), and its
 *      outcome after (`agent.fs.completed`); there is no read without that record: one that
 *      cannot be written, or a recorder that is missing, refuses the read before any I/O.
 *   7. In the step that starts the I/O the policy is read again and must still allow it, the
 *      turn must be the same live one, and the path must still reach the very file bound; the
 *      read checks that identity again on the open descriptor (`readBound`), bounded in size.
 *   8. After the read and its record, before anything is returned, the policy, the turn and
 *      the authorization must still hold; otherwise Codex gets no contents.
 *
 *   Nothing about what a path leads to is told before the read is authorized: such a path is
 *   decided as written first, and a caller refused there hears what any refused read hears.
 *   Codex's own shell reads are untouched: they still run in its sandbox (a non-goal of #1173).
 * - **`update_plan`**: the step's plan, replaced whole, as an ACP `plan` update.
 * - **`report_deliverable`**: one of this turn's deliverables said on the step once its file is
 *   there; the step still checks every deliverable when the turn ends.
 *
 * Arguments are untrusted: each is checked before anything is looked at. A refused call is
 * answered `success: false` with a fixed text and performs no I/O. Calls from any other thread
 * (a subagent's, #1183) are refused: Orrery's tools answer the session's own thread only.
 */
import { randomUUID } from "node:crypto";
import { isAbsolute, relative } from "node:path";
import type * as acp from "@agentclientprotocol/sdk";
import { describeError, type JudgedDecision, type Logger, type PermissionPolicy } from "@orrery/core";
import {
  fsDisplay,
  type FsAuthorizationRecord,
  type FsOutcomeRecorder,
  type PermissionInvocation,
} from "./acp-session.js";
import { isHostFileMissing, type AgentHost } from "./host.js";
import { callLocalMcpTool, type LocalMcpServer } from "./mcp-relay.js";
import { isOrreryMemoryTool, ORRERY_MEMORY_SERVER } from "./memory-tool-names.js";
import { MEMORY_TOOL_POLICY_REFUSALS } from "./memory-tools-in-process.js";
import {
  boundedPeerSignal,
  decidePeerToolCall,
  PEER_TOOL_POLICY_REFUSALS,
  peerToolPolicyTitle,
} from "./peer-tool-policy.js";
import { explainFsCall, fsToolCall, resolveOwnedFsTarget, stricterExplanation } from "./owned-fs-gate.js";
import { judgedAllowStillHolds, type JudgedLane } from "./judged-lane.js";
import { bindOwnedFs, OwnedFsNotDispatched, OwnedFsTooLarge, stillBound, type OwnedFsBinding } from "./owned-fs-io.js";
import {
  permissionRuleRecord,
  protectedPathFor,
  resolvePermission,
  type PermissionEvalContext,
  type PermissionRuleRecord,
  type ProtectedPaths,
} from "./permissions.js";
import type { TurnDeliverable } from "./session.js";
import type { DynamicToolCallResponse } from "./codex-protocol/0.171.0/v2/DynamicToolCallResponse.js";
import type { DynamicToolSpec } from "./codex-protocol/0.171.0/v2/DynamicToolSpec.js";
import type { JsonValue } from "./codex-protocol/0.171.0/serde_json/JsonValue.js";

/** The namespace Codex shows Orrery's tools under, as the Claude route's in-process server is named. */
export const CODEX_ORRERY_NAMESPACE = "orrery";
export const ORRERY_READ_TOOL = "read_file";
export const ORRERY_DELIVERABLE_TOOL = "report_deliverable";
export const ORRERY_PLAN_TOOL = "update_plan";
/** Lines read when the model names no `limit`. */
export const ORRERY_READ_DEFAULT_LIMIT = 2000;
/** Longest line given whole; the rest of a longer one is cut. */
export const ORRERY_READ_LINE_MAX = 2000;
/** The largest file Orrery reads (bytes); bounded on the verified descriptor (`readBound`'s `maxBytes`). */
export const ORRERY_READ_MAX_FILE_BYTES = 4 * 1024 * 1024;
/** Most characters one read returns; past it the text stops and says where to go on from. */
export const ORRERY_READ_MAX_CHARS = 256 * 1024;
/** Most entries a plan holds, and most characters of one entry or of a deliverable's note. */
export const ORRERY_PLAN_MAX_ENTRIES = 50;
export const ORRERY_TEXT_MAX = 500;

/** What Codex is told when Orrery does not read a file. Fixed text: nothing from the file system. */
export const ORRERY_READ_REFUSALS = {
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
  denied: "Orrery's permission policy does not allow this read; the file was not read.",
  declined: "A person declined this read; the file was not read.",
  noAnswerer: "Orrery's policy asks a person about this read, and no one can answer here; the file was not read.",
  unanswered: "No one allowed this read; the file was not read.",
  failed: "Orrery could not read the file.",
} as const;

/** What Codex is told by the step tools. Fixed text, apart from the names Orrery itself gave the step. */
export const ORRERY_STEP_REFUSALS = {
  noTurn: "Orrery takes this only during a live turn.",
  badPlan: `Orrery did not take the plan: entries must be 1 to ${ORRERY_PLAN_MAX_ENTRIES} items, each with content (at most ${ORRERY_TEXT_MAX} characters) and status pending, in_progress or completed.`,
  badReport: `Orrery did not take the report: deliverable must name one of this step's deliverables, and note be at most ${ORRERY_TEXT_MAX} characters.`,
  noDeliverables: "This step asks for no deliverables, so there is nothing to report.",
  failed: "Orrery could not check the deliverable.",
} as const;

/** What Codex is told about a call Orrery does not take at all. */
export const ORRERY_TOOL_REFUSALS = {
  /** A thread that has Orrery's tools from an earlier session (Codex keeps them with the thread) but not from this one. */
  off: "Orrery's tools are not on in this session; nothing was done.",
  /** Orrery's read runs on Orrery's host, outside Codex's sandbox: only where it is admitted. */
  readOff: "Orrery's file read is not admitted in this session; the file was not read.",
  /** A resumed thread can keep the memory tools of an earlier session after the owner turned them off. */
  memoryOff: "Orrery's project memory tools are not on in this session; nothing was searched or kept.",
  otherThread: "Orrery's tools answer only the session's own thread; nothing was done.",
  unknown: "Orrery has no such tool; nothing was done.",
} as const;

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
};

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
};

const PLAN_DESCRIPTION =
  "Replaces the plan Orrery shows for this step with the entries given, in order. Send the whole plan each time, " +
  "marking entries in_progress and completed as the work goes on.";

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
};

const DELIVERABLE_DESCRIPTION =
  "Tells Orrery that one of this step's deliverables is written. Write the file at its exact path first. Orrery " +
  "still checks every deliverable when the turn ends.";

/**
 * The `dynamicTools` Orrery declares on `thread/start`: one namespace, `orrery`, with the plan and
 * deliverable tools, and the read only when `read` admits it.
 */
export function codexOrreryToolSpecs(o: {
  read: boolean;
  peers?: LocalMcpServer | undefined;
  memory?: LocalMcpServer | undefined;
}): DynamicToolSpec[] {
  return [
    {
      type: "namespace",
      name: CODEX_ORRERY_NAMESPACE,
      description: "Orrery's own tools: Orrery runs them itself, under its permission policy.",
      tools: [
        ...(o.read
          ? [
              {
                type: "function" as const,
                name: ORRERY_READ_TOOL,
                description: READ_DESCRIPTION,
                inputSchema: READ_INPUT_SCHEMA,
              },
            ]
          : []),
        { type: "function", name: ORRERY_PLAN_TOOL, description: PLAN_DESCRIPTION, inputSchema: PLAN_INPUT_SCHEMA },
        {
          type: "function",
          name: ORRERY_DELIVERABLE_TOOL,
          description: DELIVERABLE_DESCRIPTION,
          inputSchema: DELIVERABLE_INPUT_SCHEMA,
        },
        // The peer tools (#376), as the node's grant lists them, and the project memory tools (#1815)
        // the owner opted in to.
        ...[...(o.peers?.tools ?? []), ...(o.memory?.tools ?? [])].map((tool) => ({
          type: "function" as const,
          name: tool.name,
          description: tool.description,
          // JSON Schema as the server lists it: plain JSON.
          inputSchema: tool.inputSchema as JsonValue,
        })),
      ],
    },
  ];
}

/** The live turn a call is answered in, as the session sees it. */
export interface CodexOrreryTurn {
  /** Codex's turn id. */
  id: string;
  /** Aborted when the turn is cancelled or ends. */
  signal: AbortSignal;
  /** Whether this is still the session's live, uncancelled turn on the same connection. */
  live: () => boolean;
  /** This turn's deliverables, as the step gave them (`PromptOptions.turn`); none outside a step. */
  deliverables: readonly TurnDeliverable[];
}

export interface CodexOrreryToolsOptions {
  /** The session's id, for the asks it puts to a person. */
  sessionId: string;
  /** The session's thread: calls from any other are refused. */
  threadId: () => string;
  /** The live turn when it is the one named, or undefined (none, another one, cancelled). */
  liveTurn: (turnId: string) => Promise<CodexOrreryTurn | undefined>;
  /** The session's directories: its working directory first. */
  roots: readonly string[];
  /** Orrery's own files: never read, whatever the policy says (C4-01). */
  protectedPaths?: ProtectedPaths | undefined;
  /** Orrery's own machine, which reads bound to a file's identity (`fs.bound`) and checks deliverables. */
  host: Pick<AgentHost, "fs">;
  /** The policy as it is now, read again for every decision. */
  policy: () => Promise<PermissionPolicy>;
  scope: PermissionEvalContext;
  /**
   * Who answers a read the policy puts to a person: the chosen option, or undefined. Omitted, no one. `judged` is
   * the judge's view of the read (#1186), when one was asked and did not allow it.
   */
  askPermission?:
    | ((
        req: acp.RequestPermissionRequest,
        invocation?: PermissionInvocation,
        judged?: JudgedDecision,
      ) => Promise<string | undefined>)
    | undefined;
  /**
   * The judged read lane (#1186), off unless given: a plain-language rule may allow one read the typed rules ask
   * about, once, of an existing file Orrery resolved with no link, shown to the judge by its verified
   * workspace-relative path and bound by identity. The read then opens that file and checks it again on the
   * descriptor, and the lane's whole check runs again before the contents go back.
   */
  judgeRead?: JudgedLane | undefined;
  /** A host that cannot hold or record an ask fails the turn, as on the ACP route. */
  onAskFailed?: ((turnId: string, error: unknown) => void) | undefined;
  /**
   * Orrery's read, admitted explicitly; omitted, every call to it is refused before anything is
   * looked at. `recordFsOperation` is the engine's durable record of Orrery's own file executor
   * (#703), required: no read happens without its authorization recorded first.
   */
  read?: { recordFsOperation: (record: FsAuthorizationRecord) => Promise<FsOutcomeRecorder> } | undefined;
  /** Each decision about a read, for the run log (`fs:` decisions, as on the ACP route). */
  onPermission?:
    ((info: { toolCallId?: string; title: string; decision: string; rule?: PermissionRuleRecord }) => void) | undefined;
  /** The session's updates: a plan, a reported deliverable. */
  emit: (update: acp.SessionUpdate) => void;
  /**
   * The peer tools (#376; experimental `peer-collaboration`): the engine's `orrery-peers` server, its
   * tools answered in this namespace. Only for the session's own thread, as every tool here: a
   * subagent thread's call is refused, and it shares no participant of its own.
   */
  peers?: LocalMcpServer | undefined;
  /**
   * Orrery's project memory tools (#1815): the engine's `orrery-memory` server (`inProcessMemoryServer`),
   * those this session is offered now. Each call is decided by the policy as `orrery-memory: <tool>`.
   */
  memory?: LocalMcpServer | undefined;
  logger: Logger;
}

/** A read the policy and its people allowed, and what must still hold for it. */
interface ReadAuthorization {
  decision: "allow" | "ask:allow_once" | "judged";
  rule?: PermissionRuleRecord | undefined;
  stillAllowed: (policy: PermissionPolicy) => boolean;
}

class ReadRefused extends Error {}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

const answer = (text: string, success: boolean): DynamicToolCallResponse => ({
  contentItems: [{ type: "inputText", text }],
  success,
});
const refusal = (text: string) => answer(text, false);

/**
 * Codex's `item/tool/call`, answered. `o` undefined: the session has none of Orrery's tools (a
 * resumed thread keeps the ones an earlier session declared), so every call is refused.
 */
export async function answerCodexOrreryTool(
  o: CodexOrreryToolsOptions | undefined,
  params: unknown,
): Promise<DynamicToolCallResponse> {
  if (!o) return refusal(ORRERY_TOOL_REFUSALS.off);
  const p = isObject(params) ? params : {};
  if (p.threadId !== o.threadId()) return refusal(ORRERY_TOOL_REFUSALS.otherThread);
  const callId = typeof p.callId === "string" && p.callId ? p.callId : undefined;
  if (p.namespace !== CODEX_ORRERY_NAMESPACE) return refusal(ORRERY_TOOL_REFUSALS.unknown);
  const liveTurn = () => (typeof p.turnId === "string" && p.turnId ? o.liveTurn(p.turnId) : undefined);
  switch (p.tool) {
    case ORRERY_READ_TOOL: {
      // Not admitted, or admitted without its record: refused before the turn, the path or the
      // policy is looked at.
      const record = o.read?.recordFsOperation;
      if (typeof record !== "function") {
        o.onPermission?.({
          ...(callId ? { toolCallId: callId } : {}),
          title: "Read",
          decision: "fs:read-not-admitted",
        });
        return refusal(ORRERY_TOOL_REFUSALS.readOff);
      }
      return readFile(o, record, await liveTurn(), callId, p.arguments);
    }
    case ORRERY_PLAN_TOOL:
      return updatePlan(o, await liveTurn(), p.arguments);
    case ORRERY_DELIVERABLE_TOOL:
      return reportDeliverable(o, await liveTurn(), callId, p.arguments);
    default: {
      const peers = o.peers;
      if (typeof p.tool === "string" && peers?.tools.some((tool) => tool.name === p.tool)) {
        const tool = p.tool;
        // Outside the live turn the handlers refuse it; inside, the call ends with the turn.
        const turn = await liveTurn();
        if (turn) {
          // Orrery's policy decides it as on the ACP relay: the grant stands in for the default only.
          const decided = await decidePeerToolCall({
            tool,
            toolCallId: callId,
            sessionId: o.sessionId,
            policy: o.policy,
            scope: o.scope,
            turn,
            live: turn.live,
            ask: o.askPermission ? (request, invocation) => o.askPermission!(request, invocation) : undefined,
            onAskFailed: o.onAskFailed,
            note: (decision, rule) =>
              o.onPermission?.({
                ...(callId ? { toolCallId: callId } : {}),
                title: peerToolPolicyTitle(tool),
                decision,
                ...(rule ? { rule } : {}),
              }),
          });
          if (!decided.allowed) return refusal(PEER_TOOL_POLICY_REFUSALS[decided.refusal]);
        }
        const ended = new AbortController();
        if (!turn) ended.abort();
        // Bound by the turn and by the server's own deadline, as on the relay.
        const result = await peers.call(
          tool,
          p.arguments ?? {},
          boundedPeerSignal(turn?.signal ?? ended.signal, peers),
          {
            ...(turn ? { turnId: turn.id } : {}),
            // Codex's own id for this call: a repeated delivery of it derives the same send key.
            ...(callId ? { toolCallId: callId } : {}),
          },
        );
        return answer(result.content.map((c) => c.text).join("\n"), result.isError !== true);
      }
      if (typeof p.tool === "string" && isOrreryMemoryTool(ORRERY_MEMORY_SERVER, p.tool))
        return callMemoryTool(o, await liveTurn(), p.tool, callId, p.arguments ?? {});
      return refusal(ORRERY_TOOL_REFUSALS.unknown);
    }
  }
}

/** One of Orrery's project memory tools (#1815), decided and recorded on the step as on the ACP relay. */
async function callMemoryTool(
  o: CodexOrreryToolsOptions,
  turn: CodexOrreryTurn | undefined,
  tool: string,
  callId: string | undefined,
  args: unknown,
): Promise<DynamicToolCallResponse> {
  const note = (decision: string, rule?: PermissionRuleRecord) =>
    o.onPermission?.({
      ...(callId ? { toolCallId: callId } : {}),
      title: peerToolPolicyTitle(tool, ORRERY_MEMORY_SERVER),
      decision,
      ...(rule ? { rule } : {}),
    });
  const memory = o.memory;
  if (!memory?.tools.some((offered) => offered.name === tool)) {
    note("orrery:not-offered");
    return refusal(ORRERY_TOOL_REFUSALS.memoryOff);
  }
  if (!turn) {
    note("orrery:no-turn");
    return refusal(MEMORY_TOOL_POLICY_REFUSALS["no-turn"]);
  }
  const decided = await decidePeerToolCall({
    server: ORRERY_MEMORY_SERVER,
    tool,
    rawInput: args,
    toolCallId: callId,
    sessionId: o.sessionId,
    policy: o.policy,
    scope: o.scope,
    turn,
    live: turn.live,
    ask: o.askPermission ? (request, invocation) => o.askPermission!(request, invocation) : undefined,
    onAskFailed: o.onAskFailed,
    note,
  });
  if (!decided.allowed) return refusal(MEMORY_TOOL_POLICY_REFUSALS[decided.refusal]);
  // Bound by the turn and by the server's own deadline, from here.
  const result = await callLocalMcpTool(memory, tool, args, boundedPeerSignal(turn.signal, memory), {
    turnId: turn.id,
    toolCallId: callId,
    logger: o.logger,
  });
  return answer(result.content.map((c) => c.text).join("\n"), result.isError !== true);
}

async function readFile(
  o: CodexOrreryToolsOptions,
  record: (record: FsAuthorizationRecord) => Promise<FsOutcomeRecorder>,
  turn: CodexOrreryTurn | undefined,
  callId: string | undefined,
  args: unknown,
): Promise<DynamicToolCallResponse> {
  const input = readInput(args);
  const title = `Read ${input?.path ?? ""}`.trimEnd();
  const note = (decision: string, rule?: PermissionRuleRecord) =>
    o.onPermission?.({
      ...(callId ? { toolCallId: callId } : {}),
      title,
      decision: `fs:${decision}`,
      ...(rule ? { rule } : {}),
    });
  const refused = (decision: string, text: string) => {
    note(decision);
    return refusal(text);
  };
  if (!turn || !turn.live()) return refused("no-turn", ORRERY_READ_REFUSALS.noTurn);
  if (!input) return refused("bad-input", ORRERY_READ_REFUSALS.badInput);
  const { path } = input;
  if (!withinRoots(path, o.roots)) return refused("outside", ORRERY_READ_REFUSALS.outside);
  if (protectedPathFor(path, "read", o.protectedPaths) !== undefined) {
    o.logger.warn("Codex's read through Orrery refused: the path is Orrery's own", { path });
    return refused("deny:protected", ORRERY_READ_REFUSALS.protected);
  }
  // Where it really lands, links followed, and the file there by identity (#703).
  const target = resolveOwnedFsTarget(path, o.roots);
  const bound = o.host.fs.bound;
  const binding = target.ok && bound ? bindOwnedFs(target.io) : undefined;
  const authorize = async (resolved: string): Promise<ReadAuthorization | DynamicToolCallResponse> => {
    try {
      return await authorizeRead(o, turn, path, resolved, callId, title, binding);
    } catch (error) {
      if (error instanceof ReadRefused) return refusal(error.message);
      o.logger.warn("Orrery could not decide Codex's read; refusing it", { error: describeError(error) });
      return refused("failed", ORRERY_READ_REFUSALS.failed);
    }
  };
  if (!target.ok || !bound || !binding) {
    // Nothing about the target is told before the read is authorized: the path as written is
    // decided first, so a caller refused there hears what any refused read hears.
    const decided = await authorize(path);
    if ("contentItems" in decided) return decided;
    if (!target.ok)
      return refused(
        target.reason,
        target.reason === "outside" ? ORRERY_READ_REFUSALS.outsideLinked : ORRERY_READ_REFUSALS.unresolvable,
      );
    return refused("not-a-file", ORRERY_READ_REFUSALS.notFile);
  }
  const authorized = await authorize(target.asWritten);
  if ("contentItems" in authorized) return authorized;
  // No read without its authorization recorded first.
  let recordOutcome: FsOutcomeRecorder;
  try {
    recordOutcome = await record({
      operationId: randomUUID(),
      turnId: turn.id,
      access: "read",
      display: fsDisplay(path, o.roots),
      ...(target.io !== path ? { linked: true as const } : {}),
      io: "bound",
      decision: authorized.decision,
      ...(authorized.rule ? { rule: authorized.rule } : {}),
    });
    if (typeof recordOutcome !== "function") throw new Error("the recorder returned no outcome recorder");
  } catch (error) {
    o.logger.warn("the read's authorization could not be recorded; refusing it", {
      path,
      error: describeError(error),
    });
    return refusal(ORRERY_READ_REFUSALS.unrecorded);
  }
  const outcome = async (result: "completed" | "failed" | "not-dispatched") => {
    await recordOutcome(result).catch((error: unknown) =>
      o.logger.warn("the read's outcome could not be recorded", { path, error: describeError(error) }),
    );
  };
  // Recording took time: the policy as it is now, the same live turn, the very file bound.
  const current = await o.policy().catch(() => undefined);
  if (current === undefined || !turn.live() || !authorized.stillAllowed(current) || !stillBound(path, binding)) {
    await outcome("not-dispatched");
    return refusal(ORRERY_READ_REFUSALS.changed);
  }
  let content: string;
  try {
    // A judged read (#1186) opens only a file with one hard link, checked on the opened descriptor before any byte is
    // read, as on the ACP route; a typed or a person's allow reads as before.
    content = await bound.read(binding, {
      maxBytes: ORRERY_READ_MAX_FILE_BYTES,
      ...(authorized.decision === "judged" ? { singleLink: true } : {}),
    });
  } catch (error) {
    if (error instanceof OwnedFsNotDispatched) {
      await outcome("not-dispatched");
      return refusal(ORRERY_READ_REFUSALS.changed);
    }
    await outcome("failed");
    if (error instanceof OwnedFsTooLarge) return refused("too-large", ORRERY_READ_REFUSALS.tooLarge);
    // Past the policy, so a path the policy refuses never learns whether it exists.
    if (isHostFileMissing(error)) return refusal(ORRERY_READ_REFUSALS.missing);
    o.logger.warn("Orrery's read of a file for Codex failed", { path, error: describeError(error) });
    return refusal(ORRERY_READ_REFUSALS.failed);
  }
  // The read happened, and is recorded as it happened.
  await outcome("completed");
  // The contents go to Codex only while the turn and the authorization still hold after every
  // wait since the last check (the read, the outcome's record, this policy read).
  const after = await o.policy().catch(() => undefined);
  if (after === undefined || !turn.live() || !authorized.stillAllowed(after))
    return refused("withheld", ORRERY_READ_REFUSALS.withheld);
  return answer(numbered(content, input.offset, input.limit), true);
}

/** One read decided by the policy and its people; throws `ReadRefused` with what Codex is told. */
async function authorizeRead(
  o: CodexOrreryToolsOptions,
  turn: CodexOrreryTurn,
  path: string,
  resolved: string,
  callId: string | undefined,
  title: string,
  binding?: OwnedFsBinding,
): Promise<ReadAuthorization> {
  const note = (decision: string, rule?: PermissionRuleRecord) =>
    o.onPermission?.({
      ...(callId ? { toolCallId: callId } : {}),
      title,
      decision: `fs:${decision}`,
      ...(rule ? { rule } : {}),
    });
  const refuse = (decision: string, message: string, rule?: PermissionRuleRecord): never => {
    note(decision, rule);
    throw new ReadRefused(message);
  };
  const explain = (policy: PermissionPolicy) => {
    const written = explainFsCall(policy, path, "read", o.scope);
    return resolved === path ? written : stricterExplanation(written, explainFsCall(policy, resolved, "read", o.scope));
  };
  let loaded: PermissionPolicy;
  try {
    loaded = await o.policy();
  } catch {
    return refuse("failed", ORRERY_READ_REFUSALS.failed);
  }
  if (!turn.live()) return refuse("turn-ended", ORRERY_READ_REFUSALS.noTurn);
  const explained = explain(loaded);
  const rule = permissionRuleRecord(explained);
  if (explained.decision === "allow") {
    note("allow", rule);
    // A rule's allow holds only while the policy still allows it.
    return { decision: "allow", rule, stillAllowed: (now) => explain(now).decision === "allow" };
  }
  if (explained.decision !== "ask")
    return refuse(
      explained.basis === "protected" ? "deny:protected" : explained.decision,
      explained.basis === "protected" ? ORRERY_READ_REFUSALS.protected : ORRERY_READ_REFUSALS.denied,
      rule,
    );
  // The judged lane (#1186): only for an existing file the I/O is bound to, reached with no link, so the file the
  // judge is shown, the file the decision covers and the file read are one. Anything else goes to the person.
  let advice: JudgedDecision | undefined;
  if (o.judgeRead && binding?.exists === true && resolved === path) {
    // One canonical request for every check of this read, at decision and at I/O: the file gate's own.
    const canonical: acp.RequestPermissionRequest = {
      sessionId: o.sessionId,
      toolCall: fsToolCall(path, "read"),
      options: [],
    };
    const identities = [binding.identity];
    let lane: Awaited<ReturnType<JudgedLane>>;
    try {
      lane = await o.judgeRead(loaded, canonical, o.scope, turn.signal, identities);
    } catch {
      return refuse("judged:failed", ORRERY_READ_REFUSALS.failed, rule);
    }
    if (!turn.live()) return refuse("judged:turn-ended", ORRERY_READ_REFUSALS.noTurn, rule);
    if (
      lane.decision === "allow" &&
      lane.basis === "judged" &&
      lane.judged?.ruleId !== undefined &&
      lane.judged.ruleRevision !== undefined
    ) {
      const by = { ruleId: lane.judged.ruleId, ruleRevision: lane.judged.ruleRevision };
      const judgedRule = permissionRuleRecord(lane);
      note("judged", judgedRule);
      return {
        decision: "judged",
        rule: judgedRule,
        // At the I/O and again before the contents go back: the lane's whole check on the same canonical request,
        // against the policy as it is then, as the very file bound. Once: nothing is remembered.
        stillAllowed: (now) => judgedAllowStillHolds(now, canonical, o.scope, by, identities),
      };
    }
    // A typed deny or protected path since the first read of the policy refuses it, without asking anyone.
    if (lane.decision === "deny")
      return refuse(
        lane.basis === "protected" ? "deny:protected" : "deny",
        lane.basis === "protected" ? ORRERY_READ_REFUSALS.protected : ORRERY_READ_REFUSALS.denied,
        permissionRuleRecord(lane),
      );
    if (lane.decision === "allow") {
      note("allow", permissionRuleRecord(lane));
      return {
        decision: "allow",
        rule: permissionRuleRecord(lane),
        stillAllowed: (now) => explain(now).decision === "allow",
      };
    }
    // Why the judge did not allow it goes with the ask.
    advice = lane.judged;
  }
  let personNote: string | undefined;
  const invocation: PermissionInvocation = {
    sessionId: o.sessionId,
    turnId: turn.id,
    invocationId: randomUUID(),
    signal: turn.signal,
    onNote: (text) => {
      if (text.trim()) personNote = text.trim();
    },
  };
  let asked: Awaited<ReturnType<typeof resolvePermission>>;
  try {
    asked = await resolvePermission(loaded, {
      request: {
        sessionId: o.sessionId,
        toolCall: fsToolCall(resolved, "read", callId ?? `orrery-fs-${randomUUID()}`),
        // One-time options only: nothing a person answers here is remembered.
        options: [
          { optionId: "accept", name: "Allow once", kind: "allow_once" },
          { optionId: "decline", name: "Decline", kind: "reject_once" },
        ],
      },
      signal: turn.signal,
      scope: o.scope,
      ...(o.askPermission
        ? {
            ask: async (request: acp.RequestPermissionRequest) => {
              try {
                return await (advice
                  ? o.askPermission!(request, invocation, advice)
                  : o.askPermission!(request, invocation));
              } catch (error) {
                // A retired ask has nothing left to fail; a live one fails its turn.
                if (turn.live()) o.onAskFailed?.(turn.id, error);
                throw error;
              }
            },
          }
        : {}),
    });
  } catch {
    return refuse("ask:failed", ORRERY_READ_REFUSALS.failed, rule);
  }
  if (!turn.live()) return refuse(`${asked.decision}:turn-ended`, ORRERY_READ_REFUSALS.noTurn, rule);
  // Only a person's one-time allow for this very read.
  if (asked.decision !== "ask:allow_once")
    return refuse(
      asked.decision,
      asked.decision === "ask:no-answerer"
        ? ORRERY_READ_REFUSALS.noAnswerer
        : asked.decision.startsWith("ask:reject")
          ? personNote
            ? `${ORRERY_READ_REFUSALS.declined} They said: ${personNote}`
            : ORRERY_READ_REFUSALS.declined
          : ORRERY_READ_REFUSALS.unanswered,
      asked.rule ?? rule,
    );
  // The wait may have been long: the policy again, and the turn must still be live.
  let after: PermissionPolicy;
  try {
    after = await o.policy();
  } catch {
    return refuse("ask:allow_once:failed", ORRERY_READ_REFUSALS.failed, rule);
  }
  const now = explain(after);
  if (now.decision === "deny")
    return refuse("ask:allow_once:denied-since", ORRERY_READ_REFUSALS.changed, permissionRuleRecord(now));
  if (!turn.live()) return refuse("ask:allow_once:turn-ended", ORRERY_READ_REFUSALS.noTurn, rule);
  note("ask:allow_once", rule);
  // A person's one-time answer holds unless the policy now denies it.
  return { decision: "ask:allow_once", rule, stillAllowed: (later) => explain(later).decision !== "deny" };
}

/** `update_plan`: the step's plan, replaced whole. */
function updatePlan(
  o: CodexOrreryToolsOptions,
  turn: CodexOrreryTurn | undefined,
  args: unknown,
): DynamicToolCallResponse {
  if (!turn?.live()) return refusal(ORRERY_STEP_REFUSALS.noTurn);
  const raw = isObject(args) ? args.entries : undefined;
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > ORRERY_PLAN_MAX_ENTRIES)
    return refusal(ORRERY_STEP_REFUSALS.badPlan);
  const entries: acp.PlanEntry[] = [];
  for (const e of raw as unknown[]) {
    if (
      !isObject(e) ||
      typeof e.content !== "string" ||
      e.content.trim() === "" ||
      e.content.length > ORRERY_TEXT_MAX ||
      !PLAN_STATUSES.has(e.status as string) ||
      (e.priority !== undefined && !PLAN_PRIORITIES.has(e.priority as string))
    )
      return refusal(ORRERY_STEP_REFUSALS.badPlan);
    entries.push({
      content: e.content,
      status: e.status as acp.PlanEntryStatus,
      priority: (e.priority as acp.PlanEntryPriority | undefined) ?? "medium",
    });
  }
  o.emit({ sessionUpdate: "plan", entries });
  const done = entries.filter((e) => e.status === "completed").length;
  return answer(`Plan updated: ${entries.length} entries, ${done} completed.`, true);
}

/** `report_deliverable`: one of this turn's deliverables, said on the step once its file is there. */
async function reportDeliverable(
  o: CodexOrreryToolsOptions,
  turn: CodexOrreryTurn | undefined,
  callId: string | undefined,
  args: unknown,
): Promise<DynamicToolCallResponse> {
  if (!turn?.live()) return refusal(ORRERY_STEP_REFUSALS.noTurn);
  const asked = isObject(args) ? args.deliverable : undefined;
  const note = isObject(args) ? args.note : undefined;
  if (typeof asked !== "string" || (note !== undefined && (typeof note !== "string" || note.length > ORRERY_TEXT_MAX)))
    return refusal(ORRERY_STEP_REFUSALS.badReport);
  const all = turn.deliverables;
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
    there = await o.host.fs.exists(found.path);
  } catch (error) {
    o.logger.warn("Orrery could not check a reported deliverable", { error: describeError(error) });
    return refusal(ORRERY_STEP_REFUSALS.failed);
  }
  // The turn may have ended while the host was asked: nothing is said on a step after it.
  if (!turn.live()) return refusal(ORRERY_STEP_REFUSALS.noTurn);
  if (!there) return refusal(`Nothing is at ${found.path} yet. Write the deliverable there first, then report it.`);
  const text = typeof note === "string" ? note.trim() : "";
  // Said on the call's own tool call, which Codex's dynamicToolCall item opened.
  if (callId)
    o.emit({
      sessionUpdate: "tool_call_update",
      toolCallId: callId,
      title: `Deliverable reported: ${label}`,
      ...(text ? { content: [{ type: "content", content: { type: "text", text } }] } : {}),
      _meta: { orrery: { deliverableReported: { path: found.path, ...(found.name ? { name: found.name } : {}) } } },
    });
  return answer(`Reported ${label} (${found.path}). Orrery checks every deliverable when your turn ends.`, true);
}

const PLAN_STATUSES: ReadonlySet<string> = new Set(["pending", "in_progress", "completed"]);
const PLAN_PRIORITIES: ReadonlySet<string> = new Set(["high", "medium", "low"]);

function readInput(args: unknown): { path: string; offset: number; limit: number } | undefined {
  if (!isObject(args)) return undefined;
  const path = args["file_path"];
  if (typeof path !== "string" || !isAbsolute(path)) return undefined;
  const positive = (v: unknown, fallback: number) =>
    v === undefined || v === null ? fallback : Number.isSafeInteger(v) && (v as number) >= 1 ? (v as number) : NaN;
  const offset = positive(args["offset"], 1);
  const limit = positive(args["limit"], ORRERY_READ_DEFAULT_LIMIT);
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
