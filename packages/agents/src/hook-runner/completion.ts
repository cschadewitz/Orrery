/**
 * Hooks (#1935, incubating flag `hooks`; docs/hooks.md "The `command` handler's contract"): what
 * the runner knows about the end of everything a command hook started, and the one check a
 * dispatcher must pass a result through before it acts on it.
 *
 * - `verified`: the hook ran inside a containment whose end the kernel itself guarantees takes
 *   every process with it (a pid namespace or cgroup on Linux, a Job Object on Windows). No route
 *   produces it yet; that is #2073.
 * - `observed`: provisional. The program exited, both output pipes closed and a scan of `/proc`
 *   found nothing of the hook's still running. The scan is not containment: it cannot see a
 *   descendant that left the hook's session and process group and also dropped the scratch path
 *   from its environment and its working directory. So `observed` does not show that nothing the
 *   hook started is running, and it never authorizes a dispatch.
 * - `unknown`: the runner stopped the hook and did not see that end.
 * - `not-started`: no process was started.
 *
 * `requireVerifiedCompletion` passes only `verified`. The dispatcher (#1937) takes a hook's answer
 * only from what it returns; anything else counts as the event's failure decision. Until #2073 adds
 * a `verified` route, it refuses every command hook result.
 */
import type { HookEventName } from "@orrery/core";
import type { HookCommandResult } from "./command.js";

export type HookCompletion = "verified" | "observed" | "unknown" | "not-started";

declare const verifiedCompletion: unique symbol;

/** A result `requireVerifiedCompletion` passed. Nothing else makes one. */
export type VerifiedHookCommandResult<E extends HookEventName = HookEventName> = HookCommandResult<E> & {
  readonly completion: "verified";
  readonly [verifiedCompletion]: true;
};

/** A result whose completion is not `verified`: it cannot authorize a dispatch. */
export class HookCompletionUnverified extends Error {
  constructor(readonly completion: Exclude<HookCompletion, "verified">) {
    super(
      completion === "observed"
        ? "the hook's end was only observed (a /proc scan found nothing), not verified by a containment: its result cannot authorize a dispatch"
        : completion === "unknown"
          ? "the hook was stopped and its end was not seen: its result cannot authorize a dispatch"
          : "the hook did not start: its result cannot authorize a dispatch",
    );
    this.name = "HookCompletionUnverified";
  }
}

/** `result`, once its completion is `verified`. Throws `HookCompletionUnverified` otherwise. */
export function requireVerifiedCompletion<E extends HookEventName>(
  result: HookCommandResult<E>,
): VerifiedHookCommandResult<E> {
  const { completion } = result;
  if (completion !== "verified") throw new HookCompletionUnverified(completion);
  return result as VerifiedHookCommandResult<E>;
}
