/**
 * Winding an interrupted step's files back before its effect review (#1139).
 *
 * A step whose agent keeps Claude Code's file checkpoints (`claudeCode.fileCheckpoints: on`,
 * Claude Agent SDK route) records, on its first `agent.turn.started`, the id of the message the
 * turn sent and Claude Code's session id. Reviewing the step, to run it again or to abandon the
 * run, first opens that Claude Code session again (resumed, never fresh) and asks it to put back
 * every file its edit tools (Edit, Write, NotebookEdit) changed since that message.
 *
 * What no checkpoint holds is said, never implied: a shell command or another tool may have
 * changed files too, and those calls are listed as not restored, whatever the outcome.
 */
import type { AgentRegistry, AgentSession, AuthorizeSecretUse } from "@orca/agents";
import {
  describeError,
  type Clock,
  type FileRewind,
  type Logger,
  type NotRestoredCall,
  type OrcaEvent,
  type StepRun,
} from "@orca/core";
import type { SessionFactory } from "./orchestrator.js";

/** Tool kinds whose calls change no file, or change files only through Claude's edit tools. */
const CHECKPOINTED_KINDS = new Set(["read", "edit", "search", "fetch", "think"]);
const COMMAND_MAX = 200;

/**
 * The step's tool calls that no checkpoint holds: every call of another kind it recorded (a
 * shell command, an MCP tool, anything Claude Code did not name as an edit or a read). A call
 * that was refused is listed too: whether it ran is not something the log can say for every
 * route, and listing it is the side that never claims a file is restored when it is not.
 */
export function uncheckpointedCalls(events: readonly OrcaEvent[], stepRunId: string): NotRestoredCall[] {
  const calls = new Map<string, NotRestoredCall>();
  let anonymous = 0;
  for (const e of events) {
    if (e.type !== "agent.update" || e.payload.stepRunId !== stepRunId) continue;
    const u = e.payload.update;
    if (u.kind !== "tool_call" || CHECKPOINTED_KINDS.has(u.toolKind ?? "other")) continue;
    const key = u.toolCallId ?? `#${anonymous++}`;
    if (calls.has(key)) continue;
    const command = u.toolKind === "execute" ? commandOf(u.args?.text) : undefined;
    calls.set(key, {
      ...(u.toolCallId ? { toolCallId: u.toolCallId } : {}),
      title: (u.title ?? "tool call").slice(0, COMMAND_MAX),
      ...(command ? { command } : {}),
    });
  }
  return [...calls.values()];
}

function commandOf(args: string | undefined): string | undefined {
  if (!args) return undefined;
  try {
    const parsed = JSON.parse(args) as unknown;
    const command = (parsed as { command?: unknown } | null)?.command;
    return typeof command === "string" ? command.slice(0, COMMAND_MAX) : undefined;
  } catch {
    // A body cut at the log's bound is no longer JSON: no command is claimed from it.
    return undefined;
  }
}

export interface StepFileRewindOptions {
  events: readonly OrcaEvent[];
  step: StepRun;
  agents: AgentRegistry;
  sessionFactory: SessionFactory;
  authorizeSecretUse?: AuthorizeSecretUse | undefined;
  logger: Logger;
  clock: Clock;
}

/**
 * Wind the step's files back to its first file checkpoint. Never throws: a rewind that could not
 * run is a `failed` outcome with its reason, for the review to record beside the decision.
 */
export async function rewindStepFiles(o: StepFileRewindOptions): Promise<FileRewind> {
  const checkpoint = o.step.fileCheckpoint!;
  const notRestored = uncheckpointedCalls(o.events, o.step.id);
  const failed = (reason: string): FileRewind => ({
    outcome: "failed",
    checkpoint,
    files: [],
    notRestored,
    reason: reason.slice(0, 500),
  });
  // The ORCA session whose turn named the checkpoint, and where it ran.
  const turn = o.events.find(
    (e) =>
      e.type === "agent.turn.started" &&
      e.payload.stepRunId === o.step.id &&
      e.payload.fileCheckpoint?.id === checkpoint.id,
  );
  const sessionId = turn?.type === "agent.turn.started" ? turn.payload.sessionId : undefined;
  const opened = o.events.find((e) => e.type === "agent.session.opened" && e.payload.sessionId === sessionId);
  if (opened?.type !== "agent.session.opened") return failed("the run log does not say which session the step ran in");
  let session: AgentSession | undefined;
  try {
    const { agent } = o.agents.resolve({ id: opened.payload.agentId });
    const host = o.agents.host(opened.payload.hostId);
    // Claude Code's session, resumed and nothing else: no MCP server, nobody to ask, no turn.
    session = await o.sessionFactory({
      host,
      agent: { ...agent, mcpServers: [] },
      cwd: opened.payload.cwd,
      logger: o.logger,
      clock: o.clock,
      secrets: o.agents.secrets(),
      ...(o.authorizeSecretUse ? { authorizeSecretUse: o.authorizeSecretUse } : {}),
      resumeSessionId: checkpoint.session,
      requireContextRecovery: true,
    });
    if (!session.fileCheckpoints)
      return failed(`agent ${agent.id} does not keep file checkpoints now (claudeCode.fileCheckpoints)`);
    const result = await session.fileCheckpoints.rewind(checkpoint.id);
    if (!result.canRewind) return failed(result.error ?? "Claude Code could not wind the files back");
    return {
      outcome: result.files.length > 0 ? "restored" : "unchanged",
      checkpoint,
      files: result.files,
      ...(result.insertions !== undefined ? { insertions: result.insertions } : {}),
      ...(result.deletions !== undefined ? { deletions: result.deletions } : {}),
      ...(result.skippedLinks !== undefined ? { skippedLinks: result.skippedLinks } : {}),
      notRestored,
    };
  } catch (error) {
    return failed(describeError(error).message);
  } finally {
    await session?.close().catch((error: unknown) =>
      o.logger.warn("the session opened to wind files back did not close cleanly", {
        error: describeError(error).code,
      }),
    );
  }
}
