/**
 * Hooks (#1935, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract" and
 * "Decisions"): what a finished command hook's exit and output mean. Pure.
 *
 * - Exit 0 and stdout empty (or only JSON whitespace): `continue`.
 * - Exit 0 and stdout exactly one JSON object that `hookDecisionSchema(event)` accepts: that
 *   decision. Anything else on stdout (text, two objects, an array, invalid UTF-8, a field or a
 *   value the event does not take) is a failure.
 * - Exit 2: the event's strongest decision (`strongestHookDecision`), with stderr as kept
 *   (redacted, at most 2,000 characters) as its reason when there is any. stdout is not read. On
 *   an observe event, whose strongest decision is `continue`, exit 2 is a failure.
 * - Any other exit code, or a signal: a failure.
 *
 * A failure counts as `hookFailureDecision(event, onFailure)`; that is applied by the runner.
 */
import {
  HOOK_LIMITS,
  hookDecisionSchema,
  isHookGateEvent,
  strongestHookDecision,
  type HookDecision,
  type HookEventName,
} from "@orrery/core";
import type { ProcessExit } from "../host.js";

/**
 * Why a command hook failed:
 * - `refused`: it could not run as given (command line, environment, platform, timeout, an
 *   envelope that is not deliverable or not this delivery's) or its pinned program's bytes do not
 *   match the digest it was trusted with.
 * - `secret`: a secret reference in its `env` could not be delivered.
 * - `spawn`: the process could not start.
 * - `timeout`: it did not finish (exit, output closed and nothing found running) within its
 *   timeout, which includes any wait for a concurrency slot.
 * - `cancelled`: the caller's signal stopped it.
 * - `left-running`: something it started was found still running after it exited (in `/proc`, by
 *   its session, process group, environment or working directory), whatever its exit and output
 *   said. That is stopped before the result is given.
 * - `stdout-over-bound`: it wrote more than 64 KiB to stdout.
 * - `stdout-invalid`: stdout after exit 0 was neither empty nor one JSON object.
 * - `decision-invalid`: one JSON object the event's decision schema refuses.
 * - `exit-code`: an exit other than 0 or 2, or 2 on an observe event.
 * - `signal`: a signal ended it.
 */
export type HookCommandFailure =
  | "refused"
  | "secret"
  | "spawn"
  | "timeout"
  | "cancelled"
  | "left-running"
  | "stdout-over-bound"
  | "stdout-invalid"
  | "decision-invalid"
  | "exit-code"
  | "signal";

export type HookExitOutcome<E extends HookEventName> =
  | { readonly ok: true; readonly decision: HookDecision<E> }
  | { readonly ok: false; readonly failure: HookCommandFailure; readonly message: string };

const fatalUtf8 = new TextDecoder("utf-8", { fatal: true });

/** stdout after exit 0, as `event`'s decision or a failure. */
export function parseHookStdout<E extends HookEventName>(event: E, stdout: Uint8Array): HookExitOutcome<E> {
  if (stdout.length > HOOK_LIMITS.stdoutBytes)
    return { ok: false, failure: "stdout-over-bound", message: "stdout is over 64 KiB" };
  let text: string;
  try {
    text = fatalUtf8.decode(stdout);
  } catch {
    return { ok: false, failure: "stdout-invalid", message: "stdout is not UTF-8" };
  }
  if (text.trim() === "") return { ok: true, decision: {} };
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return { ok: false, failure: "stdout-invalid", message: "stdout is not one JSON object" };
  }
  if (value === null || typeof value !== "object" || Array.isArray(value))
    return { ok: false, failure: "stdout-invalid", message: "stdout is not one JSON object" };
  const parsed = hookDecisionSchema(event).safeParse(value);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    const where = issue?.path.length ? `${issue.path.join(".")}: ` : "";
    return {
      ok: false,
      failure: "decision-invalid",
      message: `not a ${event} decision: ${where}${issue?.message ?? "invalid"}`,
    };
  }
  return { ok: true, decision: parsed.data };
}

/** A command hook's exit, its stdout and its kept stderr, as `event`'s decision or a failure. */
export function hookExitOutcome<E extends HookEventName>(
  event: E,
  exit: ProcessExit,
  stdout: Uint8Array,
  stderr: string,
): HookExitOutcome<E> {
  if (exit.signal !== null) return { ok: false, failure: "signal", message: `ended by ${exit.signal}` };
  if (exit.code === 0) return parseHookStdout(event, stdout);
  if (exit.code === 2) {
    if (!isHookGateEvent(event))
      return { ok: false, failure: "exit-code", message: `exit 2 on the observe event ${event}` };
    const decision = { decision: strongestHookDecision(event), ...(stderr !== "" ? { reason: stderr } : {}) };
    return { ok: true, decision };
  }
  return { ok: false, failure: "exit-code", message: `exit ${exit.code === null ? "unknown" : exit.code}` };
}
