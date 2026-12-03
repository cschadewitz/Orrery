/**
 * ORCA's own tools on the Claude Agent SDK route (#1142), served to Claude as one in-process SDK
 * MCP server named `orca` (`type: "sdk"`, so Claude sees `mcpServer.source: "sdk"`).
 *
 * **`read_file`.** With the agent's `claudeCode.read: orca`, Claude's built-in `Read` is taken
 * away (`disallowedTools`) and its name points at this tool (`toolAliases`), so every file Claude
 * reads is read by ORCA, as an ACP agent's `fs/read_text_file` is (`acp-session.ts`), with the
 * same checks in the same order:
 *
 * 1. The session must be admitted and the turn live.
 * 2. The path must be absolute and inside the session's directories (the working directory and
 *    `additionalDirectories`), and not one of ORCA's own files (C4-01).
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
 * Only on ORCA's own machine: on an SSH host (#1130) the files Claude works on are there, and
 * ORCA would read its own instead, so the session is refused (`claudeSdkOrcaReadRefusal`).
 */
import type { McpSdkServerConfigWithInstance } from "@anthropic-ai/claude-agent-sdk";
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { CallToolRequestSchema, ListToolsRequestSchema, type CallToolResult } from "@modelcontextprotocol/sdk/types.js";
import { describeError, OrcaError, type Logger, type PermissionPolicy } from "@orca/core";
import { isAbsolute, relative } from "node:path";
import { randomUUID } from "node:crypto";
import { fsDisplay, type FsAuthorizationRecord, type FsOutcomeRecorder } from "../acp-session.js";
import { isHostFileMissing, type AgentHost } from "../host.js";
import { resolveOwnedFsTarget } from "../owned-fs-gate.js";
import { bindOwnedFs, OwnedFsNotDispatched, OwnedFsTooLarge, stillBound } from "../owned-fs-io.js";
import { protectedPathFor, type PermissionRuleRecord, type ProtectedPaths } from "../permissions.js";

/** The in-process server's name: Claude's tools from it are `mcp__orca__<tool>`. */
export const ORCA_SDK_SERVER = "orca";
export const ORCA_READ_TOOL = "read_file";
/** The name Claude calls ORCA's read by. */
export const CLAUDE_ORCA_READ = `mcp__${ORCA_SDK_SERVER}__${ORCA_READ_TOOL}`;
/** Claude Code's own tool that ORCA's read replaces. */
export const CLAUDE_NATIVE_READ = "Read";
/** Lines read when Claude names no `limit`, as Claude Code's `Read`. */
export const ORCA_READ_DEFAULT_LIMIT = 2000;
/** Longest line given whole; the rest of a longer one is cut, as Claude Code's `Read`. */
export const ORCA_READ_LINE_MAX = 2000;
/**
 * The largest file ORCA reads for Claude (bytes). The read itself is bounded on the verified descriptor
 * (`readBound`'s `maxBytes`): ORCA never takes more of a file into memory than this and one byte.
 */
export const ORCA_READ_MAX_FILE_BYTES = 4 * 1024 * 1024;
/** Most characters one read returns; past it the text stops and says where to go on from. */
export const ORCA_READ_MAX_CHARS = 256 * 1024;

/** What Claude is told when ORCA does not read a file. Fixed text: nothing from the file system. */
export const ORCA_READ_REFUSALS = {
  notAdmitted: "ORCA did not read the file: the session was not admitted.",
  noTurn: "ORCA reads files only during a live turn; the file was not read.",
  badInput:
    "ORCA did not read the file: file_path must be an absolute path, and offset and limit positive whole numbers.",
  outside: "ORCA did not read the file: it is outside the session's directories.",
  outsideLinked: "ORCA did not read the file: once links are followed it is outside the session's directories.",
  unresolvable: "ORCA did not read the file: its path cannot be resolved.",
  protected: "ORCA keeps this path from agents; the file was not read.",
  notFile: "ORCA did not read the file: it is not an ordinary file, or its identity cannot be established.",
  missing: "File does not exist.",
  tooLarge: `ORCA did not read the file: it is larger than ${ORCA_READ_MAX_FILE_BYTES / (1024 * 1024)} MiB, the most ORCA reads. Read a smaller file, or look into this one with a shell command.`,
  unrecorded: "ORCA did not read the file: the read could not be recorded, so it did not start.",
  changed: "ORCA did not read the file: the policy, the turn or the file changed before the read started.",
  withheld:
    "ORCA did not hand over the file's contents: the turn ended or the policy changed before they could be delivered.",
  failed: "ORCA could not read the file.",
} as const;

/** What the permission bridge decided for one read (`authorizeRead`). */
export interface OrcaReadAuthorization {
  /** The live turn it was authorized in. */
  turnId: string;
  /** `allow` by the policy, or `ask:allow_once` by a person. */
  decision: string;
  rule?: PermissionRuleRecord | undefined;
  /** Whether `policy`, read again just before the I/O, still lets this read through. */
  stillAllowed: (policy: PermissionPolicy) => boolean;
  /** Whether the turn it was authorized in is still the live one. */
  live: () => boolean;
}

/** A read the bridge refused, with what Claude is told. */
export class OrcaReadRefused extends Error {}

export interface OrcaReadOptions {
  /** The session's directories: its working directory first, then `additionalDirectories`. */
  roots: readonly string[];
  protectedPaths?: ProtectedPaths | undefined;
  /** ORCA's own machine, which reads bound to a file's identity (`fs.bound`). */
  host: Pick<AgentHost, "fs">;
  /** Resolves true once the session is open, false if it never is: nothing is read before. */
  admitted: Promise<boolean>;
  /** The live turn, or undefined: checked first, before anything else is looked at. */
  liveTurn: () => { id: string } | undefined;
  /** Decides the read by ORCA's policy and people (`permission-bridge.ts`); throws `OrcaReadRefused`. */
  authorize: (
    path: string,
    resolved: string,
    toolUseId: string | undefined,
    signal: AbortSignal,
  ) => Promise<OrcaReadAuthorization>;
  /** The policy as it is now, for the check in the step that starts the I/O. */
  currentPolicy: () => Promise<PermissionPolicy>;
  /**
   * The engine's durable record of ORCA's own file executor (#703). Required: no read starts
   * without its authorization recorded first, so a session without a recorder reads nothing.
   */
  recordFsOperation: ((record: FsAuthorizationRecord) => Promise<FsOutcomeRecorder>) | undefined;
  /** A refusal before the policy was read, for the run log (`fs:` decisions, as on the ACP route). */
  onRefused?: ((info: { toolCallId?: string; title: string; decision: string }) => void) | undefined;
  logger: Logger;
}

/** Claude's tool-use key in an MCP request's `_meta`. */
const TOOL_USE_META = "claudecode/toolUseId";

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
  "Reads a text file from the local filesystem. ORCA performs the read itself, after checking its permission " +
  "policy, and may ask a person first. file_path must be an absolute path inside the session's directories. " +
  `By default it reads up to ${ORCA_READ_DEFAULT_LIMIT} lines from the start of the file; offset (1-based line ` +
  `number) and limit read part of a longer file. Lines longer than ${ORCA_READ_LINE_MAX} characters are cut. ` +
  "The result numbers each line, cat -n style, starting at 1; the numbers are not part of the file.";

/** Claude's view of ORCA's own tools: one in-process server, `orca`, with the tools it is given. */
export function claudeSdkOrcaServer(o: { read?: OrcaReadOptions | undefined }): McpSdkServerConfigWithInstance {
  const instance = new McpServer({ name: ORCA_SDK_SERVER, version: "1" }, { capabilities: { tools: {} } });
  const read = o.read ? orcaRead(o.read) : undefined;
  instance.server.setRequestHandler(ListToolsRequestSchema, () => ({
    tools: read
      ? [
          {
            name: ORCA_READ_TOOL,
            description: READ_DESCRIPTION,
            inputSchema: READ_INPUT_SCHEMA as unknown as { type: "object" },
            annotations: { readOnlyHint: true, openWorldHint: false },
          },
        ]
      : [],
  }));
  instance.server.setRequestHandler(CallToolRequestSchema, async (request, extra): Promise<CallToolResult> => {
    const meta = request.params._meta as Record<string, unknown> | undefined;
    const toolUseId = typeof meta?.[TOOL_USE_META] === "string" ? meta[TOOL_USE_META] : undefined;
    if (request.params.name === ORCA_READ_TOOL && read) return read(request.params.arguments, toolUseId, extra.signal);
    return refusal(`ORCA has no tool named ${JSON.stringify(String(request.params.name).slice(0, 64))}.`);
  });
  return { type: "sdk", name: ORCA_SDK_SERVER, instance };
}

/**
 * Why a session cannot have ORCA's read, or undefined when it can: only where ORCA reads the
 * very files Claude works on, with reads bound to a file's identity.
 */
export function claudeSdkOrcaReadRefusal(
  agentId: string,
  o: {
    remoteHostId?: string | undefined;
    host?: Pick<AgentHost, "fs"> | undefined;
    mcpServers: readonly { name: string }[];
    /** Whether the session records each read before its I/O (`recordFsOperation`). */
    recorded: boolean;
  },
): OrcaError | undefined {
  if (o.remoteHostId !== undefined)
    return new OrcaError(
      "NOT_SUPPORTED",
      `agent ${agentId} has claudeCode.read: orca, but its Claude Code runs on host ${o.remoteHostId}, whose files ORCA ` +
        `does not read. ORCA refuses the session rather than read its own files instead; remove read: orca to run it there.`,
      { agentId, host: o.remoteHostId },
    );
  if (!o.host?.fs.bound)
    return new OrcaError(
      "NOT_SUPPORTED",
      `agent ${agentId} has claudeCode.read: orca, and this host cannot bind a read to the file it decided.`,
      { agentId },
    );
  if (!o.recorded)
    return new OrcaError(
      "NOT_SUPPORTED",
      `agent ${agentId} has claudeCode.read: orca, and this session has no record of ORCA's file reads; ` +
        `ORCA reads nothing it has not first recorded.`,
      { agentId },
    );
  if (o.mcpServers.some((s) => s.name === ORCA_SDK_SERVER))
    return new OrcaError(
      "CONFIG_INVALID",
      `agent ${agentId} has claudeCode.read: orca and an MCP server named "${ORCA_SDK_SERVER}", the name of ORCA's own tools ` +
        `on this route. Rename that server.`,
      { agentId, server: ORCA_SDK_SERVER },
    );
  return undefined;
}

function orcaRead(o: OrcaReadOptions) {
  return async (args: unknown, toolUseId: string | undefined, signal: AbortSignal): Promise<CallToolResult> => {
    const input = readInput(args);
    const title = `Read ${input?.path ?? ""}`.trimEnd();
    const refused = (decision: string, text: string): CallToolResult => {
      o.onRefused?.({ ...(toolUseId ? { toolCallId: toolUseId } : {}), title, decision: `fs:${decision}` });
      return refusal(text);
    };
    if (!(await o.admitted)) return refused("not-admitted", ORCA_READ_REFUSALS.notAdmitted);
    if (!o.liveTurn() || signal.aborted) return refused("no-turn", ORCA_READ_REFUSALS.noTurn);
    if (!input) return refused("bad-input", ORCA_READ_REFUSALS.badInput);
    const { path } = input;
    if (!withinRoots(path, o.roots)) return refused("outside", ORCA_READ_REFUSALS.outside);
    if (protectedPathFor(path, "read", o.protectedPaths) !== undefined) {
      o.logger.warn("Claude's read refused: the path is ORCA's own", { path });
      return refused("deny:protected", ORCA_READ_REFUSALS.protected);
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
        if (error instanceof OrcaReadRefused) return refusal(error.message);
        o.logger.warn("ORCA could not decide Claude's read; refusing it", { error: describeError(error) });
        return refused("failed", ORCA_READ_REFUSALS.failed);
      }
      if (!target.ok)
        return refused(
          target.reason,
          target.reason === "outside" ? ORCA_READ_REFUSALS.outsideLinked : ORCA_READ_REFUSALS.unresolvable,
        );
      return refused("not-a-file", ORCA_READ_REFUSALS.notFile);
    }
    // The policy and its people: the bridge records each decision it reaches.
    let authorized: OrcaReadAuthorization;
    try {
      authorized = await o.authorize(path, target.asWritten, toolUseId, signal);
    } catch (error) {
      if (error instanceof OrcaReadRefused) return refusal(error.message);
      o.logger.warn("ORCA could not decide Claude's read; refusing it", { error: describeError(error) });
      return refused("failed", ORCA_READ_REFUSALS.failed);
    }
    // No recorder, no read: every read ORCA performs is recorded before its I/O.
    if (!o.recordFsOperation) return refused("unrecorded", ORCA_READ_REFUSALS.unrecorded);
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
        return refusal(ORCA_READ_REFUSALS.unrecorded);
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
      return refusal(ORCA_READ_REFUSALS.changed);
    }
    let content: string;
    try {
      content = await bound.read(binding, { maxBytes: ORCA_READ_MAX_FILE_BYTES });
    } catch (error) {
      if (error instanceof OwnedFsNotDispatched) {
        await outcome("not-dispatched");
        return refusal(ORCA_READ_REFUSALS.changed);
      }
      if (error instanceof OwnedFsTooLarge) {
        await outcome("failed");
        return refused("too-large", ORCA_READ_REFUSALS.tooLarge);
      }
      await outcome("failed");
      // Past the policy, so a path the policy refuses never learns whether it exists.
      if (isHostFileMissing(error)) return refusal(ORCA_READ_REFUSALS.missing);
      o.logger.warn("ORCA's read of a file failed", { path, error: describeError(error) });
      return refusal(ORCA_READ_REFUSALS.failed);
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
      return refused("withheld", ORCA_READ_REFUSALS.withheld);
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
  const limit = positive(a["limit"], ORCA_READ_DEFAULT_LIMIT);
  if (Number.isNaN(offset) || Number.isNaN(limit)) return undefined;
  return { path, offset, limit };
}

/** The lines from `offset`, at most `limit`, numbered cat -n style, within `ORCA_READ_MAX_CHARS`. */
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
    const text = `${String(i + 1).padStart(6)}\t${line.length > ORCA_READ_LINE_MAX ? `${line.slice(0, ORCA_READ_LINE_MAX)}…` : line}`;
    if (size + text.length + 1 > ORCA_READ_MAX_CHARS) {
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
