/**
 * Restoring an interrupted step's files to its file checkpoint (#1139): an operator's explicit
 * action (`runs.restoreFiles`, `orrery recovery restore-files`), separate from the step's effect
 * review, which never touches a file.
 *
 * A step whose agent keeps Claude Code's file checkpoints (`claudeCode.fileCheckpoints: on`,
 * Claude Agent SDK route) records the id its first turn's message went under
 * (`agent.turn.started`), and a digest of each file Claude's edit tools were about to change and
 * had changed (`agent.file.observed`). A restore:
 *
 * 1. opens that Claude Code session again (resumed, required; no MCP server, no turn) and asks
 *    which files winding back would put back;
 * 2. reads each of them: unless every one still holds exactly what Claude's last edit of it left,
 *    nothing is restored and nothing is written, since Claude Code winds back all or nothing and
 *    would overwrite somebody's later change, or a change Orrery never saw;
 * 3. records `step.files.restore.started`, so that a lost answer or a failed append can never
 *    lead to a second restore, and reads each file once more after that record is durable, at
 *    the handoff: a file that changed meanwhile withdraws the restore (`withdrawn`, recorded)
 *    and Claude Code is never asked;
 * 4. asks for the rewind, reads each file again and records `step.files.restored`: `restored`
 *    only for a file that holds what it held before the step's first edit of it (or is gone, if
 *    the step created it), `unconfirmed` otherwise, whatever Claude Code said.
 *
 * Claude Code writes the files in place, and nothing Orrery holds (the run lease included) keeps
 * another writer out of the workspace. The last check narrows the window to the rewind itself but
 * cannot close it: an edit made while Claude Code writes may be overwritten without detection.
 * The readings after the rewind say which bytes are there, not what happened on the way, so
 * `restored` does not prove nobody edited a file meanwhile; only an edit whose bytes survive
 * shows (`unconfirmed`). So a restore runs only when the operator states that nothing else
 * writes these files until it ends (`exclusive`); Orrery does not promise it.
 *
 * Calls no checkpoint covers (a shell command, an MCP tool) are listed as not restored.
 */
import { fileDigest, type AgentRegistry, type AgentSession, type AuthorizeSecretUse } from "@orrery/agents";
import {
  describeError,
  type Clock,
  type FileRestore,
  type FileRestoreFile,
  type Logger,
  type MutationActor,
  type NotRestoredCall,
  type OrreryEvent,
  type OrreryEventInput,
  type StepRun,
} from "@orrery/core";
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
export function uncheckpointedCalls(events: readonly OrreryEvent[], stepRunId: string): NotRestoredCall[] {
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

/**
 * Per file the step's edit tools touched: what it held before the step's first edit of it
 * (`first`, when that edit's `before` was recorded) and the last content Orrery saw of it (`last`,
 * from an edit's `after`, or from a `before` whose call never reported: then the file is ours
 * only if that call did not change it).
 */
export function observedFiles(
  events: readonly OrreryEvent[],
  stepRunId: string,
): Map<string, { first: string | undefined; last: string }> {
  const files = new Map<string, { first: string | undefined; last: string }>();
  for (const e of events) {
    if (e.type !== "agent.file.observed" || e.payload.stepRunId !== stepRunId) continue;
    const { path, phase, digest } = e.payload;
    const seen = files.get(path);
    files.set(path, { first: seen ? seen.first : phase === "before" ? digest : undefined, last: digest });
  }
  return files;
}

/** Only a regular file's digest, or a file's absence, is something two readings can agree on. */
const comparable = (digest: string | undefined): digest is string =>
  digest !== undefined && (digest.startsWith("sha256:") || digest === "absent");

export interface StepFileRestoreOptions {
  events: readonly OrreryEvent[];
  step: StepRun;
  agents: AgentRegistry;
  sessionFactory: SessionFactory;
  authorizeSecretUse?: AuthorizeSecretUse | undefined;
  /** Who asked, recorded on `step.files.restore.started`. */
  actor?: MutationActor | undefined;
  /**
   * The operator states that nothing else writes the step's files until the restore ends. Orrery
   * cannot keep other writers out of a workspace; without this, nothing is restored.
   */
  exclusive?: boolean | undefined;
  /** Appends one event to the run's log (under the caller's lease). */
  append(
    event: Omit<Extract<OrreryEventInput, { type: "step.files.restore.started" | "step.files.restored" }>, "runId">,
  ): Promise<unknown>;
  logger: Logger;
  clock: Clock;
}

/**
 * Restore the step's files to its first file checkpoint, when every file Claude Code would put
 * back is still Claude's. A refusal (`outcome: "refused"`) wrote nothing and recorded nothing;
 * any other outcome was recorded. An error before `started` was recorded (the session would not
 * resume, Claude Code did not answer the preview) is thrown with nothing written; once it is, an
 * outcome that cannot be recorded leaves the step's restore `started`, never to be repeated.
 */
export async function restoreStepFiles(o: StepFileRestoreOptions): Promise<FileRestore> {
  const checkpoint = o.step.fileCheckpoint!;
  const notRestored = uncheckpointedCalls(o.events, o.step.id);
  const refused = (reason: string, files: FileRestoreFile[] = []): FileRestore => ({
    outcome: "refused",
    checkpoint,
    files,
    notRestored,
    reason: reason.slice(0, 500),
  });
  if (o.exclusive !== true)
    return refused(
      "Claude Code puts the files back in place and Orrery cannot keep other writers out of the workspace; restore only when nothing else is editing these files, and say so (exclusive)",
    );
  // The Orrery session whose turn named the checkpoint, and where it ran.
  const turn = o.events.find(
    (e) =>
      e.type === "agent.turn.started" &&
      e.payload.stepRunId === o.step.id &&
      e.payload.fileCheckpoint?.id === checkpoint.id,
  );
  const sessionId = turn?.type === "agent.turn.started" ? turn.payload.sessionId : undefined;
  const opened = o.events.find((e) => e.type === "agent.session.opened" && e.payload.sessionId === sessionId);
  if (opened?.type !== "agent.session.opened") return refused("the run log does not say which session the step ran in");
  let session: AgentSession | undefined;
  try {
    const { agent } = o.agents.resolve({ id: opened.payload.agentId });
    const host = o.agents.host(opened.payload.hostId);
    if (host.spec.type !== "local")
      return refused(`the step ran on host ${host.id}, where Orrery cannot read the files to check them`);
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
    const checkpoints = session.fileCheckpoints;
    if (!checkpoints)
      return refused(`agent ${agent.id} does not keep file checkpoints now (claudeCode.fileCheckpoints)`);
    const preview = await checkpoints.preview(checkpoint.id);
    if (!preview.canRewind) return refused(preview.error ?? "Claude Code cannot wind these files back");
    if (preview.files.length === 0)
      return refused("Claude's edit tools changed no file in this step: nothing to restore");

    // Every file must still be Claude's: Claude Code winds back all of them or none.
    const observed = observedFiles(o.events, o.step.id);
    const check = async (): Promise<FileRestoreFile[]> => {
      const checked: FileRestoreFile[] = [];
      for (const path of preview.files) {
        const seen = observed.get(path);
        const now = await fileDigest(path);
        checked.push({
          path,
          status: !seen ? "unobserved" : comparable(now) && now === seen.last ? "ours" : "changed",
        });
      }
      return checked;
    };
    const notOurs = (checked: FileRestoreFile[]) => {
      const n = checked.filter((f) => f.status !== "ours").length;
      return n === 0
        ? undefined
        : `${n} of the files Claude Code would put back ${n === 1 ? "is" : "are"} not as Claude's last edit left ${n === 1 ? "it" : "them"}; nothing was restored, so no later change is lost`;
    };
    const first = await check();
    const before = notOurs(first);
    if (before) return refused(before, first);

    // From here on, the outcome is recorded whatever happens; a lost one stays `started`.
    await o.append({
      type: "step.files.restore.started",
      payload: { stepRunId: o.step.id, checkpoint, files: preview.files, ...(o.actor ? { actor: o.actor } : {}) },
    });
    // Once more at the handoff, now that the intent is durable: a file changed since the check
    // above withdraws the restore before Claude Code is asked to write anything.
    const handoff = await check();
    const changed = notOurs(handoff);
    if (changed) {
      const withdrawn: FileRestore = {
        outcome: "withdrawn",
        checkpoint,
        files: handoff,
        notRestored,
        reason: `changed after the restore started: ${changed}`.slice(0, 500),
      };
      await o.append({
        type: "step.files.restored",
        payload: { stepRunId: o.step.id, ...withdrawn, outcome: "withdrawn" },
      });
      return withdrawn;
    }
    let applied: Awaited<ReturnType<typeof checkpoints.rewind>> | undefined;
    let lost: string | undefined;
    try {
      applied = await checkpoints.rewind(checkpoint.id);
    } catch (error) {
      lost = describeError(error).message;
    }
    const files: FileRestoreFile[] = [];
    for (const path of preview.files) {
      const first = observed.get(path)?.first;
      const now = await fileDigest(path);
      files.push({ path, status: comparable(first) && now === first ? "restored" : "unconfirmed" });
    }
    const all = files.every((f) => f.status === "restored");
    const none = files.every((f) => f.status === "unconfirmed");
    const untouched = await Promise.all(
      preview.files.map(async (p) => (await fileDigest(p)) === observed.get(p)!.last),
    );
    const outcome: FileRestore["outcome"] = all
      ? "restored"
      : applied && !applied.canRewind && untouched.every(Boolean)
        ? "failed"
        : applied?.canRewind && !none
          ? "partial"
          : "uncertain";
    const reason = applied && !applied.canRewind ? applied.error : lost;
    const result: FileRestore = {
      outcome,
      checkpoint,
      files,
      ...(applied?.skippedLinks !== undefined ? { skippedLinks: applied.skippedLinks } : {}),
      notRestored,
      ...(reason ? { reason: reason.slice(0, 500) } : {}),
    };
    await o.append({
      type: "step.files.restored",
      payload: { stepRunId: o.step.id, ...result, outcome },
    });
    return result;
  } finally {
    await session?.close().catch((error: unknown) =>
      o.logger.warn("the session opened to restore files did not close cleanly", {
        error: describeError(error).code,
      }),
    );
  }
}
