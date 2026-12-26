/**
 * Sandbox host grants on the Claude Agent SDK route (#1150), judged or from a person, and the
 * restart that revokes them.
 *
 * Claude Code keeps a host it was allowed (`SandboxNetworkAccess`) for the rest of its session,
 * whatever Orrery decides later, so Orrery cannot take a grant back by answering differently: it can
 * only end the Claude Code that holds it. With the agent's sandbox on, Claude Code on Orrery's own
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
 * - the Orrery session itself goes on (`restartingClaudeSdkSession`): its next prompt (or the prompt
 *   whose check found the grant gone, which was never sent) starts a new
 *   Claude Code that resumes the same transcript, with no grants, under the same session id, the
 *   same listeners, the same model and effort, and the same tool-call telemetry. A restart that
 *   fails, or that cannot show the model and effort back as they were, ends the session;
 *   nothing is retried.
 * - live controls (#1144) reach the Claude Code running now. A restart takes the step's live
 *   permission mode and MCP servers turned off back too (a new Claude Code starts in `default`
 *   with every server on), with Claude Code's confirmation, or ends the session. Neither a
 *   diagnostics read nor a step's put-back starts a Claude Code: with none running, the put-back
 *   is what the next one starts with; with another one running, it is set on that one.
 */
import { OrreryError } from "@orrery/core";
import { claudeSandboxRequested } from "../claude-code-options.js";
import {
  startupTermination,
  type AgentReportInput,
  type AgentSession,
  type FileCheckpoints,
  type FileEditObservation,
  type SessionUpdateEvent,
} from "../session.js";
import type {
  LivePermissionMode,
  LiveSessionControls,
  LiveSettingRestored,
  LiveSettingsCheckpoint,
} from "../live-controls.js";
import { CLAUDE_SDK_EFFORT_OPTION, CLAUDE_SDK_MODEL_OPTION } from "./config-options.js";
import type { ClaudeSdkProcessHooks, ClaudeSdkSessionOptions } from "./session.js";
import { inProcessHookTelemetry, type InProcessHookTelemetry } from "./tool-telemetry.js";

/** How often a judged host grant is checked again while a turn runs. */
export const CLAUDE_SDK_HOST_GRANT_CHECK_MS = 2_000;
/** How long a stopped Claude Code and its process group get to be confirmed gone. */
export const CLAUDE_SDK_HOST_GRANT_STOP_MS = 5_000;

/** What a signal-0 probe of a process group finds: `gone` only on ESRCH. */
export type ProcessGroupProbe = (pgid: number) => "alive" | "gone" | "unknown";

export const probeProcessGroup: ProcessGroupProbe = (pgid) => {
  // No process groups there: the probe's ESRCH would say nothing about what Claude started (#1803).
  if (process.platform === "win32") return "unknown";
  try {
    process.kill(-pgid, 0);
    return "alive";
  } catch (error) {
    // EPERM (a member Orrery may not signal) or anything else proves nothing.
    return (error as NodeJS.ErrnoException).code === "ESRCH" ? "gone" : "unknown";
  }
};

/**
 * Whether the Claude Code that held a host grant is confirmed stopped: its exit observed within
 * `timeoutMs`, then its process group empty (killed again while anything is left in it). A group
 * Orrery cannot probe, a pid it never had, or a deadline passed is not confirmation.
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
 * the module comment. Never on Windows, where Orrery cannot confirm that everything Claude started
 * is gone (#1803); the command sandbox these grants belong to is refused there too.
 */
export function claudeSdkHostGrantsOn(
  options: Pick<
    ClaudeSdkSessionOptions,
    "agent" | "remote" | "judgePermission" | "judgeKinds" | "askPermission" | "subagents"
  >,
): boolean {
  const judge = options.judgePermission !== undefined && options.judgeKinds?.network !== undefined;
  return (
    process.platform !== "win32" &&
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
    throw new OrreryError(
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
        throw new OrreryError(
          "AGENT_TRANSPORT",
          `agent ${first.agentId}: Orrery could not confirm that a Claude Code stopped for a revoked host grant is gone`,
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
    ended = new OrreryError(
      "AGENT_TRANSPORT",
      `agent ${first.agentId}: ${message}`,
      { agentId: first.agentId, hostGrantRestart: "failed" },
      cause === undefined ? undefined : { cause },
    );
    await finish();
    throw ended;
  };

  /**
   * What a person's live controls (#1144) set on the running Claude Code and a new one would not
   * start with: the permission mode, and the MCP servers turned off. Kept from the controls that
   * took effect, and from a step's put-back.
   */
  let liveMode: LivePermissionMode = "default";
  let liveOff = new Set<string>();
  /**
   * The model and effort the next Claude Code starts with instead of the stopped one's, set by a
   * step's put-back when no Claude Code was running to take it (#1144): letting go of a session
   * never starts one.
   */
  let deferred: { id: string; value: AgentSession["configOptions"][number]["currentValue"] }[] | undefined;
  /**
   * The model and effort a step finds: while no Claude Code runs after a revoked grant, those the
   * next one starts with (a pending put-back, else the stopped one's); otherwise the running one's.
   */
  const effectiveConfig = () =>
    state.revoked() && deferred
      ? deferred.map((o) => ({ ...o }))
      : current.configOptions.map((o) => ({ id: o.id, value: o.currentValue }));

  /** The running process, or, after a revoked grant, a new one on the same transcript. */
  const running = async (): Promise<AgentSession> => {
    if (ended) throw ended;
    if (!state.revoked()) return current;
    if (closing) throw new OrreryError("AGENT_TRANSPORT", `agent ${first.agentId}: the session has ended`);
    reopening ??= (async () => {
      const before = current;
      const stopped = state.stopped();
      retire(before, stopped);
      // One Claude Code at a time, and the grant gone for certain: the stopped one, and every
      // command it started, confirmed gone first. Unconfirmed, nothing replaces it.
      if (!(await stopped))
        return fail(
          "Orrery could not confirm that the Claude Code holding a revoked host grant, and every command it started, stopped; no new Claude Code is started",
        );
      await before.closed.catch(() => undefined);
      // The person's choices as the stopped one had them, or, after a step's put-back that found no
      // Claude Code running, the settings that step started with (#1144).
      const chosen = deferred
        ? deferred.map(({ id, value }) => ({ id, currentValue: value }))
        : before.configOptions.map((o) => ({ id: o.id, currentValue: o.currentValue }));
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
        // What a person's live controls set on the stopped one (#1144): its permission mode and
        // the MCP servers it turned off, each confirmed by the new Claude Code.
        if (liveMode !== "default" || liveOff.size > 0) {
          const live = next.liveControls;
          if (!live) throw new Error("the live controls are not offered");
          if (liveMode !== "default") await live.apply({ kind: "permission-mode", mode: liveMode });
          for (const server of liveOff) await live.apply({ kind: "mcp-enabled", server, enabled: false });
        }
      } catch (error) {
        // Its own exit is its evidence; a close that could not confirm it keeps the session's slot.
        retire(next);
        await next.close().catch(() => undefined);
        return fail("the restarted Claude Code did not take the session's model, effort and live settings back", error);
      }
      detach();
      deferred = undefined;
      current = next;
      detach = attach(next);
      return next;
    })().finally(() => {
      reopening = undefined;
    });
    return reopening;
  };

  /** Live controls (#1144) on the Claude Code running now, its step's settings kept across a restart. */
  const restartingLiveControls = (firstLive: LiveSessionControls): LiveSessionControls => {
    const liveOf = (session: AgentSession): LiveSessionControls => {
      if (!session.liveControls)
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `agent ${first.agentId}: the restarted Claude Code offers no live controls`,
        );
      return session.liveControls;
    };
    const kindOf = (id: string): LiveSettingRestored["kind"] | undefined =>
      id === CLAUDE_SDK_MODEL_OPTION ? "model" : id === CLAUDE_SDK_EFFORT_OPTION ? "effort" : undefined;
    return {
      kinds: firstLive.kinds,
      // A read never starts a Claude Code: after a revoked grant there is none to ask until the next prompt.
      diagnostics: async () => {
        if (ended) throw ended;
        if (state.revoked())
          throw new OrreryError(
            "RUN_STATE",
            `agent ${first.agentId}: Claude Code is stopped after a revoked host grant and starts again at the next prompt`,
          );
        return liveOf(current).diagnostics();
      },
      apply: async (control, scope) => {
        // A step that let go starts no Claude Code either.
        if (scope && !scope.held())
          throw new OrreryError(
            "RUN_STATE",
            `agent ${first.agentId}: the step let go of the session; the ${control.kind} control changed nothing`,
          );
        const outcome = await liveOf(await running()).apply(control, scope);
        if (control.kind === "permission-mode") liveMode = control.mode;
        else if (control.kind === "mcp-enabled") {
          if (control.enabled) liveOff.delete(control.server);
          else liveOff.add(control.server);
        }
        return outcome;
      },
      checkpoint: (): LiveSettingsCheckpoint => {
        const process = current;
        const taken = current.liveControls?.checkpoint?.();
        const saved = {
          config: effectiveConfig(),
          mode: liveMode,
          off: new Set(liveOff),
        };
        return {
          restore: async () => {
            if (ended || closing) return [];
            // The same Claude Code: its own checkpoint puts back what changed, confirmed by it.
            if (current === process && !state.revoked()) {
              const restored = taken ? await taken.restore() : [];
              liveMode = saved.mode;
              liveOff = new Set(saved.off);
              return restored;
            }
            // No Claude Code runs (stopped after a revoked grant, none started since): letting go
            // starts none. The next one, if any prompt comes, starts with the step's settings.
            if (state.revoked()) {
              const restored: LiveSettingRestored[] = [];
              const was = new Map(effectiveConfig().map((o) => [o.id, o.value]));
              for (const { id, value } of saved.config) {
                const kind = kindOf(id);
                if (kind && was.get(id) !== value)
                  restored.push({
                    kind,
                    record: `${kind} put back to ${String(value)} (was ${String(was.get(id))}) as its step ended; the next Claude Code starts with it`,
                  });
              }
              if (liveMode !== saved.mode)
                restored.push({
                  kind: "permission-mode",
                  record: `permission mode put back to ${saved.mode} (was ${liveMode}) as its step ended; the next Claude Code starts with it`,
                });
              for (const server of new Set([...liveOff, ...saved.off]))
                if (liveOff.has(server) !== saved.off.has(server))
                  restored.push({
                    kind: "mcp-enabled",
                    record: `MCP server ${server} turned ${saved.off.has(server) ? "off" : "on"} again as its step ended; the next Claude Code starts so`,
                  });
              deferred = saved.config;
              liveMode = saved.mode;
              liveOff = new Set(saved.off);
              return restored;
            }
            // Another Claude Code took over: it carries the step's settings, so
            // each goes back to what the step started with, on the one running now.
            const restored: LiveSettingRestored[] = [];
            try {
              const now = await running();
              for (const { id, value } of saved.config) {
                const kind = kindOf(id);
                const was = now.configOptions.find((o) => o.id === id)?.currentValue;
                if (!kind || was === value) continue;
                await now.setConfigOption(id, value);
                if (now.configOptions.find((o) => o.id === id)?.currentValue !== value)
                  throw new Error(`${id} not put back`);
                restored.push({
                  kind,
                  record: `${kind} put back to ${String(value)} (was ${String(was)}) as its step ended`,
                });
              }
              if (liveMode !== saved.mode) {
                const was = liveMode;
                await liveOf(now).apply({ kind: "permission-mode", mode: saved.mode });
                liveMode = saved.mode;
                restored.push({
                  kind: "permission-mode",
                  record: `permission mode put back to ${saved.mode} (was ${was}) as its step ended`,
                });
              }
              for (const server of new Set([...liveOff, ...saved.off])) {
                const wasOff = saved.off.has(server);
                if (liveOff.has(server) === wasOff) continue;
                await liveOf(now).apply({ kind: "mcp-enabled", server, enabled: !wasOff });
                if (wasOff) liveOff.add(server);
                else liveOff.delete(server);
                restored.push({
                  kind: "mcp-enabled",
                  record: `MCP server ${server} turned ${wasOff ? "off" : "on"} again as its step ended`,
                });
              }
              return restored;
            } catch (error) {
              // Not put back: the session is not handed on with another step's settings.
              if (!ended) {
                const now = current;
                retire(now);
                await now.close().catch(() => undefined);
                await fail(
                  "a live control could not be put back on the restarted Claude Code when its step ended",
                  error,
                ).catch(() => undefined);
              }
              return restored;
            }
          },
        };
      },
    };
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
              throw new OrreryError("RUN_STATE", `agent ${first.agentId}: no role subagent ${taskId} is running`);
            return now.stopSubagent(taskId);
          },
        }
      : {}),
    ...(first.liveControls ? { liveControls: restartingLiveControls(first.liveControls) } : {}),
    get configOptions() {
      return current.configOptions;
    },
    async prompt(input, options) {
      try {
        return await (await running()).prompt(input, options);
      } catch (error) {
        // The check before the prompt found a grant gone: nothing was sent, so the restarted
        // Claude Code takes the prompt. A turn that was running when it stopped fails as it is.
        if (error instanceof OrreryError && error.details?.["promptSent"] === false && state.revoked())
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
