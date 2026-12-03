/**
 * Sandbox host grants on the Claude Agent SDK route (#1150), judged or from a person, and the
 * restart that revokes them.
 *
 * Claude Code keeps a host it was allowed (`SandboxNetworkAccess`) for the rest of its session,
 * whatever ORCA decides later, so ORCA cannot take a grant back by answering differently: it can
 * only end the Claude Code that holds it. With the agent's sandbox on, Claude Code on ORCA's own
 * machine, no role subagents (#1141: a grant is the whole process's, so a role held to stricter
 * rules would share it), and a judge (its `networkHosts` class on) or a person to ask
 * (`claudeSdkHostGrantsOn`):
 *
 * - a host no rule covers may be allowed for the rest of one Claude Code process (the bridge's
 *   `hostGrants`): by the judge where a judged rule covers it, otherwise by a person on a card
 *   that says so ("Allow for this Claude session");
 * - every grant is checked against the policy as it is now at every tool call, every ask, before
 *   every prompt, and every `CLAUDE_SDK_HOST_GRANT_CHECK_MS` while a turn runs (a command may use
 *   the host between calls); once one no longer holds, or the policy cannot be read, Claude Code
 *   and every command it started are killed, and the live turn fails saying why;
 * - the grant is gone only once that is confirmed (`confirmClaudeSdkStopped`): Claude Code's exit
 *   was observed (the sandbox's proxy, which carries every allowed host, runs in it) and no
 *   process is left in its process group. Anything less, and the session ends with no
 *   replacement;
 * - the ORCA session itself goes on (`restartingClaudeSdkSession`): its next prompt (or the prompt
 *   whose check found the grant gone, which was never sent) starts a new
 *   Claude Code that resumes the same transcript, with no grants, under the same session id, the
 *   same listeners, the same model and effort, and the same tool-call telemetry. A restart that
 *   fails, or that cannot show the model and effort back as they were, ends the session;
 *   nothing is retried.
 */
import { OrcaError } from "@orca/core";
import { claudeSandboxRequested } from "../claude-code-options.js";
import {
  startupTermination,
  type AgentReportInput,
  type AgentSession,
  type FileCheckpoints,
  type FileEditObservation,
  type SessionUpdateEvent,
} from "../session.js";
import type { ClaudeSdkProcessHooks, ClaudeSdkSessionOptions } from "./session.js";
import { inProcessHookTelemetry, type InProcessHookTelemetry } from "./tool-telemetry.js";

/** How often a judged host grant is checked again while a turn runs. */
export const CLAUDE_SDK_HOST_GRANT_CHECK_MS = 2_000;
/** How long a stopped Claude Code and its process group get to be confirmed gone. */
export const CLAUDE_SDK_HOST_GRANT_STOP_MS = 5_000;

/** What a signal-0 probe of a process group finds: `gone` only on ESRCH. */
export type ProcessGroupProbe = (pgid: number) => "alive" | "gone" | "unknown";

export const probeProcessGroup: ProcessGroupProbe = (pgid) => {
  try {
    process.kill(-pgid, 0);
    return "alive";
  } catch (error) {
    // EPERM (a member ORCA may not signal) or anything else proves nothing.
    return (error as NodeJS.ErrnoException).code === "ESRCH" ? "gone" : "unknown";
  }
};

/**
 * Whether the Claude Code that held a host grant is confirmed stopped: its exit observed within
 * `timeoutMs`, then its process group empty (killed again while anything is left in it). A group
 * ORCA cannot probe, a pid it never had, or a deadline passed is not confirmation.
 */
export async function confirmClaudeSdkStopped(o: {
  pid: number | undefined;
  exited: Promise<unknown>;
  kill: () => void;
  probe?: ProcessGroupProbe | undefined;
  timeoutMs?: number | undefined;
  pollMs?: number | undefined;
}): Promise<boolean> {
  const probe = o.probe ?? probeProcessGroup;
  const deadline = Date.now() + (o.timeoutMs ?? CLAUDE_SDK_HOST_GRANT_STOP_MS);
  const pollMs = o.pollMs ?? 25;
  if (o.pid === undefined) return false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const exitSeen = await Promise.race([
    o.exited.then(
      () => true,
      () => false,
    ),
    new Promise<false>((r) => (timer = setTimeout(() => r(false), Math.max(0, deadline - Date.now())))),
  ]);
  clearTimeout(timer);
  if (!exitSeen) return false;
  for (;;) {
    const found = probe(o.pid);
    if (found === "gone") return true;
    if (found === "unknown" || Date.now() >= deadline) return false;
    o.kill();
    await new Promise((r) => setTimeout(r, pollMs));
  }
}

/**
 * Whether this session may grant sandbox hosts (#1150): the judge (its `networkHosts` class on)
 * or a person (an answerer is wired) can be asked, and no role subagent shares the process; see
 * the module comment.
 */
export function claudeSdkHostGrantsOn(
  options: Pick<
    ClaudeSdkSessionOptions,
    "agent" | "remote" | "judgePermission" | "judgeKinds" | "askPermission" | "subagents"
  >,
): boolean {
  const judge = options.judgePermission !== undefined && options.judgeKinds?.network !== undefined;
  return (
    claudeSandboxRequested(options.agent.claudeCode) &&
    options.remote === undefined &&
    // A grant is Claude Code's whole process's, and a command's later connections are no new
    // asks: a role subagent (#1141) held to stricter rules would share it unasked. None then.
    (options.subagents?.length ?? 0) === 0 &&
    (judge || options.askPermission !== undefined)
  );
}

/** What every Claude Code process of one restarting session shares. */
export interface ClaudeSdkRestartState {
  readonly hooks: ClaudeSdkProcessHooks;
  /** Wraps the first process's session; `reopen` starts the next on the same transcript. */
  wrap(first: AgentSession, reopen: (hooks: ClaudeSdkProcessHooks) => Promise<AgentSession>): AgentSession;
}

export function claudeSdkRestartState(keepTelemetry: boolean): ClaudeSdkRestartState {
  const telemetry: InProcessHookTelemetry | undefined = keepTelemetry ? inProcessHookTelemetry() : undefined;
  /** Set when the running process was stopped for a grant; cleared when the next one starts. */
  let revoked = false;
  /** Whether that stop was confirmed: no replacement starts until it is. */
  let stopped: Promise<boolean> = Promise.resolve(false);
  const hooks: ClaudeSdkProcessHooks = {
    ...(telemetry ? { telemetry } : {}),
    onHostGrantRevoked: (confirmed) => {
      revoked = true;
      stopped = confirmed.catch(() => false);
    },
  };
  return {
    hooks,
    wrap: (first, reopen) =>
      restartingClaudeSdkSession(first, reopen, {
        hooks,
        telemetry,
        revoked: () => revoked,
        stopped: () => stopped,
        started: () => {
          revoked = false;
        },
      }),
  };
}

function checkpointsOf(session: AgentSession): FileCheckpoints {
  if (!session.fileCheckpoints)
    throw new OrcaError(
      "AGENT_PROTOCOL",
      `agent ${session.agentId}: the restarted Claude Code keeps no file checkpoints`,
    );
  return session.fileCheckpoints;
}

function restartingClaudeSdkSession(
  first: AgentSession,
  reopen: (hooks: ClaudeSdkProcessHooks) => Promise<AgentSession>,
  state: {
    hooks: ClaudeSdkProcessHooks;
    telemetry: InProcessHookTelemetry | undefined;
    revoked: () => boolean;
    stopped: () => Promise<boolean>;
    started: () => void;
  },
): AgentSession {
  const hooks: ClaudeSdkProcessHooks = { ...state.hooks, sessionId: first.id };
  let current = first;
  let ended: Error | undefined;
  let closing = false;
  let reopening: Promise<AgentSession> | undefined;
  const listeners = new Set<(e: SessionUpdateEvent) => void>();
  const reportListeners = new Set<(r: AgentReportInput) => void>();
  let resolveClosed: () => void = () => undefined;
  const closed = new Promise<void>((r) => (resolveClosed = r));
  let finished: Promise<void> | undefined;
  /** The whole session is over: its telemetry handed over, then closed. */
  const finish = () =>
    (finished ??= (async () => {
      await state.telemetry?.finish().catch(() => undefined);
      resolveClosed();
    })());

  /**
   * Termination is not closure (`AgentSession.terminated`): the session is over for its callers
   * once `closed` settles, but its process is gone only once every Claude Code it started is
   * confirmed gone. One stopped for a revoked grant counts only with its stop confirmed; any
   * other, by its own `terminated`. Anything less rejects, so a session-capacity slot is kept.
   */
  const retired = new Set<AgentSession>();
  const evidence: Promise<void>[] = [];
  const gone = (session: AgentSession, stopped?: Promise<boolean>) =>
    (async () => {
      if (stopped && !(await stopped.catch(() => false)))
        throw new OrcaError(
          "AGENT_TRANSPORT",
          `agent ${first.agentId}: ORCA could not confirm that a Claude Code stopped for a revoked host grant is gone`,
          { agentId: first.agentId, hostGrantRestart: "unconfirmed" },
        );
      await (session.terminated ?? session.closed);
    })();
  const retire = (session: AgentSession, stopped?: Promise<boolean>) => {
    if (retired.has(session)) return;
    retired.add(session);
    const proof = gone(session, stopped);
    proof.catch(() => undefined);
    evidence.push(proof);
  };
  const terminated = closed.then(async () => {
    // The Claude Code running last: stopped for a grant (with no prompt since), or ended otherwise.
    retire(current, state.revoked() ? state.stopped() : undefined);
    await Promise.all(evidence);
  });
  terminated.catch(() => undefined);

  /** Who hears file edits (#1139): attached to every Claude Code of the session in turn. */
  const editListeners = new Set<(o: FileEditObservation) => Promise<void> | void>();
  const attach = (session: AgentSession) => {
    const edits = session.fileCheckpoints?.observe(async (o) => {
      for (const l of editListeners) await l(o);
    });
    const updates = session.onUpdate((e) => {
      for (const l of listeners) l(e.sessionId === first.id ? e : { ...e, sessionId: first.id });
    });
    const reports = session.onReport?.((r) => {
      for (const l of reportListeners) l(r);
    });
    // A process that ends for any reason but a revoked grant ends the session with it.
    void session.closed.then(() => {
      if (session === current && !(state.revoked() && !closing)) void finish();
    });
    return () => {
      updates();
      reports?.();
      edits?.();
    };
  };
  let detach = attach(first);

  const fail = async (message: string, cause?: unknown): Promise<never> => {
    ended = new OrcaError(
      "AGENT_TRANSPORT",
      `agent ${first.agentId}: ${message}`,
      { agentId: first.agentId, hostGrantRestart: "failed" },
      cause === undefined ? undefined : { cause },
    );
    await finish();
    throw ended;
  };

  /** The running process, or, after a revoked grant, a new one on the same transcript. */
  const running = async (): Promise<AgentSession> => {
    if (ended) throw ended;
    if (!state.revoked()) return current;
    if (closing) throw new OrcaError("AGENT_TRANSPORT", `agent ${first.agentId}: the session has ended`);
    reopening ??= (async () => {
      const before = current;
      const stopped = state.stopped();
      retire(before, stopped);
      // One Claude Code at a time, and the grant gone for certain: the stopped one, and every
      // command it started, confirmed gone first. Unconfirmed, nothing replaces it.
      if (!(await stopped))
        return fail(
          "ORCA could not confirm that the Claude Code holding a revoked host grant, and every command it started, stopped; no new Claude Code is started",
        );
      await before.closed.catch(() => undefined);
      const chosen = before.configOptions;
      state.started();
      let next: AgentSession;
      try {
        next = await reopen(hooks);
      } catch (error) {
        // A start that failed after its process began: that process's exit is evidence too.
        const startExit = startupTermination(error);
        if (startExit) {
          startExit.catch(() => undefined);
          evidence.push(startExit);
        }
        return fail("Claude Code could not be started again on its transcript after a host grant was revoked", error);
      }
      // The person's model and effort, as they were: a restart never changes them, and an option
      // the new Claude Code does not offer is not one put back.
      try {
        for (const option of chosen) {
          const now = next.configOptions.find((o) => o.id === option.id);
          if (!now) throw new Error(`${option.id} is not offered`);
          if (now.currentValue !== option.currentValue) await next.setConfigOption(option.id, option.currentValue);
          const after = next.configOptions.find((o) => o.id === option.id);
          if (after?.currentValue !== option.currentValue) throw new Error(`${option.id} not restored`);
        }
      } catch (error) {
        // Its own exit is its evidence; a close that could not confirm it keeps the session's slot.
        retire(next);
        await next.close().catch(() => undefined);
        return fail("the restarted Claude Code did not take the session's model and effort back", error);
      }
      detach();
      current = next;
      detach = attach(next);
      return next;
    })().finally(() => {
      reopening = undefined;
    });
    return reopening;
  };

  return {
    id: first.id,
    agentId: first.agentId,
    hostId: first.hostId,
    cwd: first.cwd,
    acpSessionId: first.acpSessionId,
    closed,
    terminated,
    ...(first.promptCapabilities ? { promptCapabilities: first.promptCapabilities } : {}),
    // A typed result (#1137) is fixed for the session: every Claude Code of it starts with it.
    ...(first.structuredOutput !== undefined ? { structuredOutput: first.structuredOutput } : {}),
    ...(state.telemetry
      ? {
          hookTelemetry: state.telemetry,
          onReport(listener: (report: AgentReportInput) => void) {
            reportListeners.add(listener);
            return () => void reportListeners.delete(listener);
          },
        }
      : {}),
    ...(first.ownMemory ? { ownMemory: first.ownMemory } : {}),
    // File checkpoints (#1139) live in the transcript, so the Claude Code running now winds back.
    ...(first.fileCheckpoints
      ? {
          fileCheckpoints: {
            sessionId: first.fileCheckpoints.sessionId,
            observe(listener) {
              editListeners.add(listener);
              return () => void editListeners.delete(listener);
            },
            preview: async (checkpoint) => checkpointsOf(await running()).preview(checkpoint),
            rewind: async (checkpoint) => checkpointsOf(await running()).rewind(checkpoint),
          } satisfies FileCheckpoints,
        }
      : {}),
    // A fork (#1140) is where the session came from; the Claude Code running now says how far
    // its history reaches.
    ...(first.forkedFrom ? { forkedFrom: first.forkedFrom } : {}),
    get forkPoint() {
      return current.forkPoint;
    },
    // Role subagents (#1141) run in the Claude Code running now; a stopped one took its own along.
    get subagentTasks() {
      return current.subagentTasks ?? [];
    },
    ...(first.stopSubagent
      ? {
          async stopSubagent(taskId: string) {
            const now = await running();
            if (!now.stopSubagent)
              throw new OrcaError("RUN_STATE", `agent ${first.agentId}: no role subagent ${taskId} is running`);
            return now.stopSubagent(taskId);
          },
        }
      : {}),
    get configOptions() {
      return current.configOptions;
    },
    async prompt(input, options) {
      try {
        return await (await running()).prompt(input, options);
      } catch (error) {
        // The check before the prompt found a grant gone: nothing was sent, so the restarted
        // Claude Code takes the prompt. A turn that was running when it stopped fails as it is.
        if (error instanceof OrcaError && error.details?.["promptSent"] === false && state.revoked())
          return (await running()).prompt(input, options);
        throw error;
      }
    },
    onUpdate(listener) {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    async setConfigOption(configId, value) {
      return (await running()).setConfigOption(configId, value);
    },
    async cancel() {
      if (!state.revoked()) await current.cancel();
    },
    async close() {
      closing = true;
      await reopening?.catch(() => undefined);
      try {
        await current.close();
      } finally {
        await finish();
      }
    },
  };
}
