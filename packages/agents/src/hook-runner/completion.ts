/**
 * Hooks (#1935, #2073, experimental flag `hooks`; docs/hooks.md "The `command` handler's contract"):
 * what the runner knows about the end of everything a command hook started, and the one check a
 * dispatcher must pass a result through before it acts on it.
 *
 * - `verified`: the hook ran in a pid namespace of its own (`containment.ts`, the `pid-namespace`
 *   route) and the kernel showed the end of the namespace's first process, Orrery's holder, which
 *   it does not let happen before every other process in the namespace has gone. Nothing the hook
 *   starts can leave the namespace, so that end covers every descendant. It is a statement about
 *   process lifetime only: it says nothing about the files or the network the hook used.
 * - `observed`: the program exited, both output pipes closed and what Orrery watched showed
 *   nothing of the hook's still running, but a descendant could have left what was watched. Given
 *   by the `cgroup` route (the leaf's `populated 0`: the hook's account may move a descendant out
 *   of the leaf, so an empty leaf proves only what stayed in it) and by the diagnostic `/proc` scan
 *   (`hookProcScanObservation`, which cannot see a descendant that left the hook's session and
 *   process group and dropped its markers), and by the `job-object` route on Windows: Windows showed
 *   the hook's Job Object with no process left and its pipes closed, which covers every process in
 *   the job, but a program written to start a process under another process of the account leaves
 *   one outside it. The result's `completionReason` says which.
 * - `unknown`: the runner stopped the hook and did not see that end.
 * - `not-started`: the hook's program was not started.
 *
 * What was shown and what is acted on are separate. The `completion` is the evidence. An end the
 * Job Object showed also carries `assurance: "job"`, everywhere the completion is recorded, so that
 * it never reads as the pid namespace's `verified`. `requireAcceptedCompletion` is the policy: it
 * passes `verified`, and `observed` with `assurance: "job"`, which the owner accepts for the
 * programs they trust on Windows (docs/hooks.md "Containment"). The dispatcher (#1937) takes a
 * hook's answer only from what it returns; anything else counts as the event's failure decision.
 */
import type { HookAssurance, HookEventName } from "@orrery/core";
import type { HookCommandResult } from "./command.js";

export type HookCompletion = "verified" | "observed" | "unknown" | "not-started";

declare const acceptedCompletion: unique symbol;

/** A result `requireAcceptedCompletion` passed; its `completion` still says what was shown. Nothing else makes one. */
export type AcceptedHookCommandResult<E extends HookEventName = HookEventName> = HookCommandResult<E> & {
  readonly completion: "verified" | "observed";
  readonly [acceptedCompletion]: true;
};

/** A result whose end the policy does not accept: it cannot authorize a dispatch. */
export class HookCompletionNotAccepted extends Error {
  constructor(readonly completion: Exclude<HookCompletion, "verified">) {
    super(
      completion === "observed"
        ? "the hook's end was only observed (nothing was seen running where Orrery watched, but a descendant could have left it), not verified by a containment the hook cannot leave: its result cannot authorize a dispatch"
        : completion === "unknown"
          ? "the hook was stopped and its end was not seen: its result cannot authorize a dispatch"
          : "the hook did not start: its result cannot authorize a dispatch",
    );
    this.name = "HookCompletionNotAccepted";
  }
}

/** Whether a hook's answer counts given what was shown of its end: the policy, apart from the evidence. */
export function hookCompletionAccepted(seen: {
  readonly completion: HookCompletion;
  readonly assurance?: HookAssurance | undefined;
}): boolean {
  return seen.completion === "verified" || (seen.completion === "observed" && seen.assurance === "job");
}

/** `result`, once the policy accepts its end. Throws `HookCompletionNotAccepted` otherwise. */
export function requireAcceptedCompletion<E extends HookEventName>(
  result: HookCommandResult<E>,
): AcceptedHookCommandResult<E> {
  if (!hookCompletionAccepted(result))
    throw new HookCompletionNotAccepted(result.completion as Exclude<HookCompletion, "verified">);
  return result as AcceptedHookCommandResult<E>;
}

/**
 * Why the `cgroup` route's ends are only `observed`: the result's `completionReason` when it ran
 * there (docs/hooks.md "Containment").
 */
export const HOOK_CGROUP_OBSERVED_REASON =
  "cgroup only: the leaf was empty and the hook's pipes closed, but the hook's own account may move a descendant out of the leaf, so this shows what stayed in it, not that every descendant stopped";

/** Why the `job-object` route's ends are `observed`, with `assurance: "job"`: the result's `completionReason`. */
export const HOOK_JOB_OBSERVED_REASON =
  "Job Object: no process was left in the hook's job and its pipes closed, which covers every process in the job, not one a hook was written to start under a process outside it";

/** What a route saw of the end of a hook it ran, and that it had started the program. */
export type HookEndSeen =
  /** The cgroup leaf's `populated 0` and both of the hook's pipes closed, each within the grace. */
  | {
      readonly route: "cgroup";
      readonly started: boolean;
      readonly leafEmpty: boolean;
      readonly pipesClosed: boolean;
    }
  /** The end of the namespace's first process (the holder), read through Orrery's descriptor for it. */
  | { readonly route: "pid-namespace"; readonly started: boolean; readonly holderEnded: boolean }
  /** The Job Object's count of active processes at 0 and the hook's pipes closed, each within the grace. */
  | {
      readonly route: "job-object";
      readonly started: boolean;
      readonly jobEmpty: boolean;
      readonly pipesClosed: boolean;
    };

/**
 * The completion `seen` amounts to. Only the pid namespace's shown end is `verified`. The cgroup
 * leaf's, however complete, is `observed`, since membership of the leaf is not enforced independently
 * of the hook's account, and so is an empty Job Object's, since a hook can have a process started
 * outside the job. An end not seen is `unknown`; a program never started is
 * `not-started` once its end is seen.
 */
export function hookEndCompletion(seen: HookEndSeen): HookCompletion {
  const ended =
    seen.route === "cgroup"
      ? seen.leafEmpty && seen.pipesClosed
      : seen.route === "job-object"
        ? seen.jobEmpty && seen.pipesClosed
        : seen.holderEnded;
  if (!ended) return "unknown";
  if (!seen.started) return "not-started";
  return seen.route === "pid-namespace" ? "verified" : "observed";
}
