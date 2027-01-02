/**
 * The one `claude` process a Claude Agent SDK session owns (#1120), started through the SDK's
 * `spawnClaudeCodeProcess`: in its own process group, with its exit observed. A session starts
 * one itself, or takes over the one a prewarmed spare started (#1143, `prewarm.ts`); either way
 * exactly one process is started, and only the executable Orrery's preflight checked.
 *
 * A normal close stops Claude Code itself and leaves what it started (#1951): `kill` signals that one
 * process. A stop that takes everything (a revoked host grant, a stuck or failed session, a spare no
 * session took) uses `killTree`: Claude Code's process group and, on Linux, every process carrying the
 * launch's marker (`launches.ts`), because Claude Code starts each command in a group of its own
 * (#1954). On macOS only the group is reached, so a command can outlive that stop there.
 *
 * Windows has no process groups and no signals (#1803). Every stop, `killTree` included, ends
 * Claude Code's own process at once; what it started can keep running. A feature that needs all of
 * it gone is refused on Windows (`host-grants.ts`).
 *
 * Windows does not end a process's children with it. When the daemon dies there, Claude Code
 * normally ends because Node (libuv) puts a child that is not `detached` in a job object, which
 * ends it when the daemon's process goes. Node goes on without the job if Windows refuses it, so
 * this is not a guarantee: nothing may rely on Claude Code being gone after the daemon crashed.
 */
import { spawn, type ChildProcess } from "node:child_process";
import type { SpawnedProcess, SpawnOptions } from "@anthropic-ai/claude-agent-sdk";
import { OrreryError, silentLogger, type Logger } from "@orrery/core";
import { endWithThisProcess } from "../host.js";
import {
  claudeLaunchProcesses,
  claudeLaunchStart,
  claudeLaunchToken,
  killClaudeLaunch,
  recordClaudeLaunch,
} from "./launches.js";
import { probeProcessGroup } from "./process-group.js";
import { CLAUDE_SDK_LAUNCH_VARIABLE, type ClaudeSdkRemoteLaunch } from "./remote.js";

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
  /** Signal Claude Code's own process only; nothing when it never started or has exited. */
  kill(signal: NodeJS.Signals): void;
  /**
   * SIGKILL its process group and, on Linux, everything that carries this launch's marker (on Windows,
   * its own process only); nothing when it never started or is gone.
   */
  killTree(): void;
  /** What is left of what `killTree` reaches: `unknown` when Orrery cannot tell. */
  probeTree(): "alive" | "gone" | "unknown";
}

export function ownedClaudeProcess(o: {
  agentId: string;
  /** The executable the preflight checked: the only program the SDK may start. */
  executable: string;
  /** Where it runs when the SDK names no directory. */
  cwd?: string | undefined;
  /** Claude Code on another machine (#1130): started there instead of as Orrery's own child. */
  remote?: ClaudeSdkRemoteLaunch | undefined;
  /** Where a local launch is recorded while it runs, so that the next daemon can stop it after a crash (`launches.ts`). */
  launchesDir?: string | undefined;
  logger?: Logger | undefined;
  /** Called when the SDK's own signal fires (after its stdin-EOF grace), beside the kill. */
  onSdkAbort?: (() => void) | undefined;
}): OwnedClaudeProcess {
  let child: ChildProcess | undefined;
  let spawned = false;
  let exitObserved = false;
  /** This launch's marker. On another machine the launch there has its own (`remote.ts`). */
  const token = o.remote ? undefined : claudeLaunchToken();
  /** When it started: what is older cannot be its. */
  let start: string | undefined;
  let forget: () => void = () => undefined;
  let resolveExit: () => void = () => undefined;
  const exited = new Promise<void>((r) => (resolveExit = r));
  const markExited = () => {
    exitObserved = true;
    forget();
    resolveExit();
  };
  const kill = (signal: NodeJS.Signals) => {
    // The child's own handle: once its exit is reaped this signals nothing, so a reused pid is safe.
    if (!child || exitObserved) return;
    try {
      child.kill(signal);
    } catch {
      // Already gone.
    }
  };
  const killTree = () => {
    if (process.platform === "win32") return kill("SIGKILL");
    const pid = child?.pid;
    if (pid === undefined) return;
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      // ESRCH: the group is already gone.
    }
    if (token) killClaudeLaunch({ token, start });
  };
  const probeTree = () => {
    const pid = child?.pid;
    if (pid === undefined) return "unknown" as const;
    const group = probeProcessGroup(pid);
    if (group !== "gone") return group;
    if (!token) return "gone" as const;
    const { pids, complete } = claudeLaunchProcesses({ token, start });
    if (pids.length > 0) return "alive" as const;
    // One that could not be read may be the launch's.
    return complete ? ("gone" as const) : ("unknown" as const);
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
    // A launch's own, never one inherited from a Claude Code that Orrery itself runs under.
    delete childEnv[CLAUDE_SDK_LAUNCH_VARIABLE];
    if (token) childEnv[CLAUDE_SDK_LAUNCH_VARIABLE] = token;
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
          // Its own process group. On Windows this would instead take its console away, and
          // every command it runs would open a window of its own.
          detached: process.platform !== "win32",
          windowsHide: true,
        });
    if (!proc.stdin || !proc.stdout) {
      proc.kill("SIGKILL");
      markExited();
      throw new OrreryError("INTERNAL", `agent ${o.agentId}: the Claude Code process has no stdin or stdout pipe`);
    }
    child = proc;
    endWithThisProcess(proc, () => (o.remote ? killTree() : kill("SIGKILL")));
    if (token && proc.pid !== undefined) start = claudeLaunchStart(proc.pid);
    if (token && proc.pid !== undefined && o.launchesDir)
      forget = recordClaudeLaunch(
        o.launchesDir,
        { token, pid: proc.pid, agentId: o.agentId },
        o.logger ?? silentLogger,
      );
    // The SDK waits on the process's exit from a few places (more for a prewarmed spare), each
    // adding listeners; a bounded number, not a leak.
    proc.setMaxListeners?.(32);
    proc.once("exit", markExited);
    proc.once("error", () => {
      // A spawn that failed has no process to wait for.
      if (proc.pid === undefined) markExited();
    });
    // The SDK's forwarded signal fires only after its own stdin-EOF grace, on a normal close too:
    // it stops Claude Code itself (#1951). On another machine the local process is ssh, whose
    // group is killed: what is stopped there is the host's (`remote.ts`).
    s.signal.addEventListener(
      "abort",
      () => {
        if (o.remote) killTree();
        else kill("SIGKILL");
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
    kill,
    killTree,
    probeTree,
  };
}
