/**
 * Hooks (#1935, incubating flag `hooks`; docs/hooks.md "The `command` handler's contract"): run one
 * command hook once, on the daemon's host, and say what it decided.
 *
 * In order, every step inside the hook's timeout:
 *
 * 1. Refuse what cannot run as given: the flag off (throws), a timeout outside the event's bounds,
 *    an envelope that fails the contract's delivery-ready check (`checkDeliverableHookEnvelope`:
 *    unredacted, content text or an absolute path in a summary, over its byte bound, not
 *    canonical) or is for another hook, event or delivery, a command line `hookCommandLine`
 *    refuses.
 * 2. Wait for a daemon-wide slot (`HookProcessSlots`).
 * 3. Check the pinned program's bytes against its trusted digest.
 * 4. Read the hook's secret references (`resolveHookSecretEnv`), after one use check.
 * 5. Make a fresh owner-only scratch directory; build the allow-listed environment.
 * 6. Start the program in a process tree of its own, write the envelope to stdin and close it.
 * 7. Wait until it has exited and both output pipes have closed. At the timeout, at the
 *    caller's signal, or as soon as stdout passes 64 KiB, stop the whole tree: SIGTERM, then
 *    SIGKILL after two seconds (`taskkill /T /F` on Windows), through `processCleanup`. If the
 *    end is still not observed, it is reported as `unknown`, never as success.
 * 8. Remove the scratch directory; give the slot back.
 *
 * The result's `decision` is what this run counts as at its event: the hook's own decision when it
 * succeeded, else `hookFailureDecision(event, onFailure)`. Nothing calls this yet but tests: the
 * dispatcher (#1937) will, with the pinned program (#1934) and the envelope's bytes (#1936).
 */
import { performance } from "node:perf_hooks";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ChildProcess } from "node:child_process";
import {
  checkDeliverableHookEnvelope,
  featureEnabled,
  HOOK_LIMITS,
  hookFailureDecision,
  hookTimeoutSeconds,
  OrreryError,
  redactSecretValues,
  type EnvValue,
  type HookDecisionObject,
  type HookEventDecision,
  type HookEventName,
  type HookOnFailure,
  type HookShell,
} from "@orrery/core";
import type { ProcessExit } from "../host.js";
import { processCleanup } from "../process-cleanup.js";
import { captureHead, captureStdout, STDERR_HEAD_BYTES, stderrReason } from "./capture.js";
import { hookCommandLine, HookCommandRefused, type HookCommandLine } from "./command-line.js";
import { hookEnvironment } from "./environment.js";
import { hookExitOutcome, type HookCommandFailure, type HookExitOutcome } from "./outcome.js";
import { pinnedProgramMatches, type PinnedHookProgram } from "./pinned-program.js";
import { makeHookScratch, removeHookScratch } from "./scratch.js";
import { HookSecretUnavailable, resolveHookSecretEnv, type HookSecrets } from "./secret-env.js";
import { hookProcessHandle, spawnHookProcess } from "./process-tree.js";
import type { HookProcessSlots } from "./slots.js";

/** The incubating flag the runner is behind. */
export const HOOKS_FLAG = "hooks";

/** One delivery of one command hook, resolved by the dispatcher. */
export interface HookCommandRequest<E extends HookEventName = HookEventName> {
  readonly hookId: string;
  readonly event: E;
  readonly deliveryId: string;
  /** The definition's `onFailure`; only gates other than `tool.pre` and `permission.request` read it. */
  readonly onFailure?: HookOnFailure | undefined;
  /** The trust store's pinned copy and its trusted digest (#1934). */
  readonly program: PinnedHookProgram;
  /** The interpreter's absolute path, as resolved when the hook was trusted. */
  readonly interpreter?: string | undefined;
  readonly shell?: HookShell | undefined;
  /** Literal arguments, `${ORRERY_HOOKS_DIR}` and `${ORRERY_CONFIG_DIR}` already resolved. */
  readonly args?: readonly string[] | undefined;
  /** The definition's `env`: literals and secret references. */
  readonly env?: Readonly<Record<string, EnvValue>> | undefined;
  /**
   * The envelope as the builder serialized it (#1936): one JSON document, written to stdin as is,
   * once it passes the delivery-ready check again and names this hook, event and delivery.
   */
  readonly envelope: Uint8Array;
  /** Whole seconds, within the event's bound; the definition's or the event's default. */
  readonly timeoutSeconds: number;
  /** The run and step the delivery is for, when it has them. */
  readonly run?: {
    readonly id: string;
    readonly stepRunId?: string | undefined;
    readonly workspaceDir?: string | undefined;
  };
}

export interface HookRunnerOptions {
  /** The daemon's process limit, shared by every run. */
  readonly slots: HookProcessSlots;
  /** How `env`'s secret references are checked and read. Without it none is delivered. */
  readonly secrets?: HookSecrets | undefined;
  /** Values to redact from kept stderr and the decision's text, beside the secrets read here. */
  readonly redact?: readonly string[] | undefined;
  /** Stops the run (the daemon stopping); counts as a failure. */
  readonly signal?: AbortSignal | undefined;
  /** Where scratch directories are made; the daemon's temporary directory by default. */
  readonly scratchRoot?: string | undefined;
}

export interface HookCommandResult<E extends HookEventName = HookEventName> {
  /** `blocked` is a success whose decision is stricter than `continue`. */
  readonly outcome: "ok" | "blocked" | "failed" | "timeout";
  /** What this run counts as at its event. */
  readonly decision: HookEventDecision<E>;
  /** The hook's reason (or its exit-2 stderr), redacted. Absent on a failure. */
  readonly reason?: string;
  /** `prompt.pre` only: the context the hook returned, redacted. */
  readonly context?: string;
  /** `permission.request` only: the note the hook returned, redacted. */
  readonly note?: string;
  readonly failure?: HookCommandFailure;
  /** Why it failed, in Orrery's words; never stdout. */
  readonly message?: string;
  /** The program's own exit, when it was observed. */
  readonly exitCode: number | null;
  readonly signal: NodeJS.Signals | null;
  /**
   * `observed`: the program exited and every process holding its output let go. `unknown`: it
   * was stopped and that end was not observed. `not-started`: no process was started.
   */
  readonly ended: "observed" | "unknown" | "not-started";
  /** The first 2,000 characters of stderr, redacted. */
  readonly stderr: string;
  readonly scratchRemoved: boolean;
  readonly durationMs: number;
}

type Stop = "timeout" | "cancelled" | "over";

/** `cmd`'s path on this machine, for `shell: cmd`. */
function comSpec(): string | undefined {
  if (process.env.ComSpec) return process.env.ComSpec;
  return process.env.SystemRoot ? join(process.env.SystemRoot, "System32", "cmd.exe") : undefined;
}

/** Run `request` once. Throws only when the `hooks` flag is off; every other problem is a result. */
export async function runHookCommand<E extends HookEventName>(
  request: HookCommandRequest<E>,
  options: HookRunnerOptions,
): Promise<HookCommandResult<E>> {
  if (!featureEnabled(HOOKS_FLAG))
    throw new OrreryError(
      "NOT_SUPPORTED",
      "hooks are off: they are incubating; set ORRERY_INCUBATING=hooks to try them",
    );
  const started = performance.now();
  const needles = [...(options.redact ?? [])];
  let stderr = "";
  let scratchRemoved = true;
  let exit: ProcessExit = { code: null, signal: null };
  let ended: HookCommandResult["ended"] = "not-started";

  const finish = (outcome: HookExitOutcome<E> | { ok: false; failure: HookCommandFailure; message: string }) => {
    const common = {
      exitCode: exit.code,
      signal: exit.signal,
      ended,
      stderr,
      scratchRemoved,
      durationMs: Math.round(performance.now() - started),
    };
    if (!outcome.ok) {
      const failure: HookCommandResult<E> = {
        ...common,
        outcome: outcome.failure === "timeout" ? "timeout" : "failed",
        decision: hookFailureDecision(request.event, request.onFailure),
        failure: outcome.failure,
        message: outcome.message,
      };
      return failure;
    }
    const answer: HookDecisionObject = redactSecretValues(outcome.decision as HookDecisionObject, needles);
    const decision = (answer.decision ?? "continue") as HookEventDecision<E>;
    const success: HookCommandResult<E> = {
      ...common,
      outcome: decision === "continue" ? "ok" : "blocked",
      decision,
      ...(answer.reason !== undefined ? { reason: answer.reason } : {}),
      ...(answer.context !== undefined ? { context: answer.context } : {}),
      ...(answer.note !== undefined ? { note: answer.note } : {}),
    };
    return success;
  };
  const failed = (failure: HookCommandFailure, message: string) => finish({ ok: false, failure, message });

  // 1. What cannot run as given.
  const { max } = hookTimeoutSeconds(request.event);
  if (!Number.isInteger(request.timeoutSeconds) || request.timeoutSeconds < 1 || request.timeoutSeconds > max)
    return failed("refused", `the timeout is whole seconds from 1 to ${max} for ${request.event}`);
  const deliverable = checkDeliverableHookEnvelope(request.envelope);
  if (!deliverable.ok) return failed("refused", `the envelope is not deliverable: ${deliverable.problems.join("; ")}`);
  const { envelope } = deliverable;
  if (
    envelope.hookId !== request.hookId ||
    envelope.event !== request.event ||
    envelope.deliveryId !== request.deliveryId
  )
    return failed("refused", "the envelope is for another hook, event or delivery");
  let line: HookCommandLine;
  try {
    line = hookCommandLine({
      program: request.program.path,
      interpreter: request.interpreter,
      shell: request.shell,
      args: request.args,
      platform: process.platform,
      comSpec: comSpec(),
    });
  } catch (error) {
    if (error instanceof HookCommandRefused) return failed("refused", error.message);
    throw error;
  }

  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), request.timeoutSeconds * 1000);
  const stopped = options.signal ? AbortSignal.any([deadline.signal, options.signal]) : deadline.signal;
  const stopReason = (): Stop => (options.signal?.aborted ? "cancelled" : "timeout");
  const stopFailure = (stop: Stop, where: string) =>
    stop === "cancelled"
      ? failed("cancelled", `cancelled ${where}`)
      : stop === "timeout"
        ? failed("timeout", `did not finish within ${request.timeoutSeconds} s (${where})`)
        : failed("stdout-over-bound", "stdout is over 64 KiB");
  try {
    // 2. A slot.
    let release: () => void;
    try {
      release = await options.slots.acquire(stopped);
    } catch {
      return stopFailure(stopReason(), "while waiting for a process slot");
    }
    try {
      // 3. The pinned program.
      if (!(await pinnedProgramMatches(request.program)))
        return failed("refused", "the pinned program's bytes do not match the digest it was trusted with");
      if (stopped.aborted) return stopFailure(stopReason(), "before starting");
      // 4. Secrets.
      let hookEnv: Record<string, string>;
      try {
        const resolved = await resolveHookSecretEnv(request.env, {
          hookId: request.hookId,
          deliveryId: request.deliveryId,
          secrets: options.secrets,
        });
        hookEnv = resolved.env;
        needles.push(...resolved.values);
      } catch (error) {
        if (error instanceof HookSecretUnavailable) return failed("secret", error.message);
        throw error;
      }
      if (stopped.aborted) return stopFailure(stopReason(), "before starting");
      // 5. Scratch and environment.
      const scratch = await makeHookScratch(options.scratchRoot ?? tmpdir());
      try {
        let env: Record<string, string>;
        try {
          env = hookEnvironment({
            base: process.env,
            platform: process.platform,
            context: {
              event: request.event,
              hookId: request.hookId,
              deliveryId: request.deliveryId,
              runId: request.run?.id,
              stepRunId: request.run?.stepRunId,
              workspaceDir: request.run?.workspaceDir,
              scratch,
            },
            hookEnv,
          });
        } catch (error) {
          if (error instanceof HookCommandRefused) return failed("refused", error.message);
          throw error;
        }
        // 6 and 7.
        return await runProcess(line, scratch, env);
      } finally {
        // 8.
        scratchRemoved = await removeHookScratch(scratch);
      }
    } finally {
      release();
    }
  } finally {
    clearTimeout(timer);
  }

  async function runProcess(
    commandLine: HookCommandLine,
    cwd: string,
    env: Record<string, string>,
  ): Promise<HookCommandResult<E>> {
    let child: ChildProcess;
    try {
      child = spawnHookProcess(commandLine, { cwd, env });
    } catch (error) {
      return failed("spawn", `could not start: ${(error as NodeJS.ErrnoException).code ?? "an error"}`);
    }
    let onStop: (stop: Stop) => void = () => undefined;
    const stop = new Promise<Stop>((resolve) => (onStop = resolve));
    const out = captureStdout(child.stdout!, HOOK_LIMITS.stdoutBytes, () => onStop("over"));
    const err = captureHead(child.stderr!, STDERR_HEAD_BYTES);
    const closed = new Promise<ProcessExit>((resolve) =>
      child.once("close", (code, sig) => resolve({ code, signal: sig })),
    );
    const spawnError = new Promise<string>((resolve) =>
      child.once("error", (error: NodeJS.ErrnoException) => {
        // Only a failed start matters here; a running process's errors end in `close`.
        if (child.pid === undefined) resolve(error.code ?? "an error");
      }),
    );
    child.once("exit", (code, sig) => (exit = { code, signal: sig }));
    const onAbort = () => onStop(stopReason());
    stopped.addEventListener("abort", onAbort, { once: true });
    if (stopped.aborted) onAbort();
    // A program that exits without reading its stdin closes the pipe; that is its answer.
    child.stdin!.on("error", () => undefined);
    child.stdin!.end(request.envelope);
    try {
      const first = await Promise.race([
        closed.then((value) => ({ kind: "closed" as const, value })),
        stop.then((value) => ({ kind: "stop" as const, value })),
        spawnError.then((value) => ({ kind: "spawn" as const, value })),
      ]);
      if (first.kind === "spawn" || child.pid === undefined) {
        child.stdout?.destroy();
        child.stderr?.destroy();
        return failed("spawn", `could not start: ${first.kind === "spawn" ? first.value : "no process"}`);
      }
      if (first.kind === "closed") {
        ended = "observed";
        exit = first.value;
        stderr = stderrReason(err.bytes(), needles);
        if (out.over) return failed("stdout-over-bound", "stdout is over 64 KiB");
        return finish(hookExitOutcome(request.event, first.value, out.bytes(), stderr));
      }
      try {
        await processCleanup(hookProcessHandle(child, closed))();
        ended = "observed";
      } catch {
        ended = "unknown";
        child.stdout?.destroy();
        child.stderr?.destroy();
      }
      stderr = stderrReason(err.bytes(), needles);
      return stopFailure(first.value, "the process tree was stopped");
    } finally {
      stopped.removeEventListener("abort", onAbort);
    }
  }
}
