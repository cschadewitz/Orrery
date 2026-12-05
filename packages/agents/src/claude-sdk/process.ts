/**
 * The one `claude` process a Claude Agent SDK session owns (#1120), started through the SDK's
 * `spawnClaudeCodeProcess`: in its own process group, so that stopping it stops everything it
 * started, with its exit observed. A session starts one itself, or takes over the one a
 * prewarmed spare started (#1143, `prewarm.ts`); either way exactly one process is started, and
 * only the executable Orrery's preflight checked.
 */
import { spawn, type ChildProcess } from "node:child_process";
import type { SpawnedProcess, SpawnOptions } from "@anthropic-ai/claude-agent-sdk";
import { OrreryError } from "@orrery/core";
import type { ClaudeSdkRemoteLaunch } from "./remote.js";

export interface OwnedClaudeProcess {
  /** Given to the SDK as `spawnClaudeCodeProcess`; refuses a second start or another program. */
  readonly spawn: (o: SpawnOptions) => SpawnedProcess;
  /** Settles once the process has exited (or a start that failed left none). */
  readonly exited: Promise<void>;
  /** The process id, once started. */
  readonly pid: number | undefined;
  /** Whether the SDK started it. */
  readonly spawned: boolean;
  /** Whether its exit has been seen. */
  readonly exitObserved: boolean;
  /** Signal its whole process group; nothing when it never started or the group is gone. */
  killGroup(signal: NodeJS.Signals): void;
}

export function ownedClaudeProcess(o: {
  agentId: string;
  /** The executable the preflight checked: the only program the SDK may start. */
  executable: string;
  /** Where it runs when the SDK names no directory. */
  cwd?: string | undefined;
  /** Claude Code on another machine (#1130): started there instead of as Orrery's own child. */
  remote?: ClaudeSdkRemoteLaunch | undefined;
  /** Called when the SDK's own signal fires (after its stdin-EOF grace), beside the group kill. */
  onSdkAbort?: (() => void) | undefined;
}): OwnedClaudeProcess {
  let child: ChildProcess | undefined;
  let spawned = false;
  let exitObserved = false;
  let resolveExit: () => void = () => undefined;
  const exited = new Promise<void>((r) => (resolveExit = r));
  const markExited = () => {
    exitObserved = true;
    resolveExit();
  };
  const killGroup = (signal: NodeJS.Signals) => {
    const pid = child?.pid;
    if (pid === undefined) return;
    try {
      process.kill(-pid, signal);
    } catch {
      // ESRCH: the group is already gone.
    }
  };
  const spawnClaude = (s: SpawnOptions): SpawnedProcess => {
    if (spawned)
      throw new OrreryError("AGENT_PROTOCOL", "the Claude Agent SDK asked to start a second claude for one session");
    if (s.command !== o.executable)
      throw new OrreryError(
        "AGENT_PROTOCOL",
        "the Claude Agent SDK asked to start a program other than the checked claude",
        {
          executable: o.executable,
        },
      );
    spawned = true;
    const childEnv: NodeJS.ProcessEnv = {};
    for (const [k, v] of Object.entries(s.env)) if (v !== undefined) childEnv[k] = v;
    const proc = o.remote
      ? o.remote.spawn({
          command: s.command,
          args: [...s.args],
          cwd: s.cwd ?? o.cwd ?? process.cwd(),
          env: childEnv as Record<string, string>,
        })
      : spawn(s.command, s.args, {
          ...((s.cwd ?? o.cwd) ? { cwd: s.cwd ?? o.cwd } : {}),
          env: childEnv,
          // stderr is not read: nothing the CLI prints is kept.
          stdio: ["pipe", "pipe", "ignore"],
          detached: true,
          windowsHide: true,
        });
    if (!proc.stdin || !proc.stdout) {
      proc.kill("SIGKILL");
      markExited();
      throw new OrreryError("INTERNAL", `agent ${o.agentId}: the Claude Code process has no stdin or stdout pipe`);
    }
    child = proc;
    // The SDK waits on the process's exit from a few places (more for a prewarmed spare), each
    // adding listeners; a bounded number, not a leak.
    proc.setMaxListeners?.(32);
    proc.once("exit", markExited);
    proc.once("error", () => {
      // A spawn that failed has no process to wait for.
      if (proc.pid === undefined) markExited();
    });
    // The SDK's forwarded signal fires only after its own stdin-EOF grace: stop everything.
    s.signal.addEventListener(
      "abort",
      () => {
        killGroup("SIGKILL");
        o.onSdkAbort?.();
      },
      { once: true },
    );
    return proc as SpawnedProcess;
  };
  return {
    spawn: spawnClaude,
    exited,
    get pid() {
      return child?.pid;
    },
    get spawned() {
      return spawned;
    },
    get exitObserved() {
      return exitObserved;
    },
    killGroup,
  };
}
