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
 *    refuses, a platform without a containment Orrery can read back (`hookContainmentRefusal`:
 *    anything but Linux, so Windows and macOS are refused).
 * 2. Wait for a daemon-wide slot (`HookProcessSlots`).
 * 3. Check the pinned program's bytes against its trusted digest.
 * 4. Read the hook's secret references (`resolveHookSecretEnv`), after one use check.
 * 5. Make a fresh owner-only scratch directory; build the allow-listed environment.
 * 6. Start the program leading a session of its own, write the envelope to stdin and close it.
 * 7. Wait until it has exited and both output pipes have closed, then scan `/proc` for anything
 *    of the hook's still running (`hookProcessTree`). Something found is a failure
 *    (`left-running`), looked for as soon as the program exits, and is stopped. At the timeout, at
 *    the caller's signal, or as soon as stdout passes 64 KiB, the same stop: SIGTERM, then SIGKILL
 *    after two seconds, to the program's group and to every process found
 *    (`stopHookProcessTree`). A stop whose end is not seen is `completion: unknown`. The hook's
 *    own decision is read only after the exit, both pipes closed and a scan that found nothing;
 *    that is `completion: observed`, a provisional observation and not containment
 *    (`completion.ts`): the scan cannot see every way a descendant can leave.
 * 8. Remove the scratch directory unless the completion is `unknown` (it is then kept, since
 *    something may still be using it); give the slot back.
 *
 * The result's `decision` is what this run would count as at its event: the hook's own decision
 * when it gave one, else `hookFailureDecision(event, onFailure)`. No result of this route is
 * `verified`, so `requireVerifiedCompletion` refuses every one, and a dispatcher must not act on
 * one without it. Nothing calls this yet but tests: the dispatcher (#1937) will, with the pinned
 * program (#1934) and the envelope's bytes (#1936), once #2073 gives a `verified` route.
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
import { captureHead, captureStdout, STDERR_HEAD_BYTES, stderrReason } from "./capture.js";
import { hookCommandLine, HookCommandRefused, type HookCommandLine } from "./command-line.js";
import type { HookCompletion } from "./completion.js";
import { hookEnvironment } from "./environment.js";
import { hookExitOutcome, type HookCommandFailure, type HookExitOutcome } from "./outcome.js";
import { pinnedProgramMatches, type PinnedHookProgram } from "./pinned-program.js";
import { makeHookScratch, removeHookScratch } from "./scratch.js";
import { HookSecretUnavailable, resolveHookSecretEnv, type HookSecrets } from "./secret-env.js";
import {
  hookContainmentRefusal,
  hookProcessTree,
  spawnHookProcess,
  stopHookProcessTree,
  type HookProcessTree,
} from "./process-tree.js";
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
  /**
   * What the hook answered: `ok` (`continue`) and `blocked` (a decision stricter than `continue`)
   * are its own answer; `failed` and `timeout` count as the failure decision. Says nothing about
   * whether what it started has ended: that is `completion`.
   */
  readonly outcome: "ok" | "blocked" | "failed" | "timeout";
  /** What this run would count as at its event, once `requireVerifiedCompletion` passes it. */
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
   * What is known of the end of everything the hook started (`completion.ts`). This route gives
   * `observed` (provisional: the program exited, both pipes closed and a `/proc` scan found
   * nothing), `unknown` (stopped, that end not seen; the scratch directory is then kept) or
   * `not-started`; never `verified`.
   */
  readonly completion: HookCompletion;
  /** The first 2,000 characters of stderr, redacted. */
  readonly stderr: string;
  readonly scratchRemoved: boolean;
  readonly durationMs: number;
}

type Stop = "timeout" | "cancelled" | "over" | "left-running";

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
  let completion: HookCompletion = "not-started";

  const finish = (outcome: HookExitOutcome<E> | { ok: false; failure: HookCommandFailure; message: string }) => {
    const common = {
      exitCode: exit.code,
      signal: exit.signal,
      completion,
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
    const answered: HookCommandResult<E> = {
      ...common,
      outcome: decision === "continue" ? "ok" : "blocked",
      decision,
      ...(answer.reason !== undefined ? { reason: answer.reason } : {}),
      ...(answer.context !== undefined ? { context: answer.context } : {}),
      ...(answer.note !== undefined ? { note: answer.note } : {}),
    };
    return answered;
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
  const uncontained = hookContainmentRefusal(process.platform);
  if (uncontained !== undefined) return failed("refused", uncontained);

  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), request.timeoutSeconds * 1000);
  const stopped = options.signal ? AbortSignal.any([deadline.signal, options.signal]) : deadline.signal;
  const stopReason = (): Stop => (options.signal?.aborted ? "cancelled" : "timeout");
  const stopFailure = (stop: Stop, where: string) =>
    stop === "cancelled"
      ? failed("cancelled", `cancelled ${where}`)
      : stop === "timeout"
        ? failed("timeout", `did not finish within ${request.timeoutSeconds} s (${where})`)
        : stop === "left-running"
          ? failed("left-running", `a process it started was still running after it exited (${where})`)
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
        // 8. Not while something of the hook's may still be using it. (`runProcess` sets `completion`.)
        const end = completion as HookCompletion;
        scratchRemoved = end === "unknown" ? false : await removeHookScratch(scratch);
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
    // In this turn, before Node can reap the program.
    const tree: HookProcessTree | undefined = child.pid === undefined ? undefined : hookProcessTree(child.pid, cwd);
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
    child.once("exit", (code, sig) => {
      exit = { code, signal: sig };
      // Anything of the hook's still running once the program has exited is left behind; it may
      // be what holds the pipes open, so it is looked for now, not at the timeout.
      void tree?.members().then(
        (members) => members.length > 0 && onStop("left-running"),
        () => undefined,
      );
    });
    const onAbort = () => onStop(stopReason());
    stopped.addEventListener("abort", onAbort, { once: true });
    if (stopped.aborted) onAbort();
    // A program that exits without reading its stdin closes the pipe; that is its answer.
    child.stdin!.on("error", () => undefined);
    child.stdin!.end(request.envelope);
    const stopTree = async (): Promise<void> => {
      if (await stopHookProcessTree(child, tree!, closed)) completion = "observed";
      else {
        completion = "unknown";
        child.stdout?.destroy();
        child.stderr?.destroy();
      }
      stderr = stderrReason(err.bytes(), needles);
    };
    try {
      const first = await Promise.race([
        closed.then((value) => ({ kind: "closed" as const, value })),
        stop.then((value) => ({ kind: "stop" as const, value })),
        spawnError.then((value) => ({ kind: "spawn" as const, value })),
      ]);
      if (first.kind === "spawn" || child.pid === undefined || tree === undefined) {
        child.stdout?.destroy();
        child.stderr?.destroy();
        return failed("spawn", `could not start: ${first.kind === "spawn" ? first.value : "no process"}`);
      }
      if (first.kind === "closed") {
        exit = first.value;
        // The pipes closing says only that nothing holds them; what closed them may still run.
        // An empty scan is an observation, not proof: see `completion.ts`.
        let left: boolean;
        try {
          left = (await tree.members()).length > 0;
        } catch {
          left = true;
        }
        if (left) {
          await stopTree();
          return stopFailure("left-running", "found after its output closed");
        }
        completion = "observed";
        stderr = stderrReason(err.bytes(), needles);
        if (out.over) return failed("stdout-over-bound", "stdout is over 64 KiB");
        return finish(hookExitOutcome(request.event, first.value, out.bytes(), stderr));
      }
      await stopTree();
      return stopFailure(
        first.value,
        first.value === "left-running" ? "found when it exited" : "the process tree was stopped",
      );
    } finally {
      stopped.removeEventListener("abort", onAbort);
    }
  }
}
