/**
 * The starts this window has sent and cannot yet say the outcome of (#2475).
 *
 * `evals.start` can make real, paid runs, and its answer can be lost after the daemon took it: the
 * connection drops, the daemon stops, or what comes back cannot be read. That is not a refusal. So
 * a start is written down before it is sent and crossed out only by an answer that settles it. Until
 * then the plan it was made from is kept, because that plan names the experiment: sending it again
 * can only reach the same experiment, where a fresh plan would start a second one.
 *
 * It is kept outside React, by workspace and suite, so that leaving the review, the surface or a
 * connection for a while forgets nothing. It does not outlive the window; an experiment that did
 * start is in the list by then.
 */
import { useCallback, useSyncExternalStore } from "react";
import type { EvalsPlanResult, ProtocolError } from "@orrery/protocol";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { settlesAct } from "./evals-model.js";

export interface SentStart {
  plan: EvalsPlanResult;
  /** An answer is still awaited. */
  sending: boolean;
  /** Set once an answer was lost: from then on only the experiment itself, or its absence, settles it. */
  lost?: ProtocolError;
  /** What the daemon said to sending it again, where that was a refusal. */
  refused?: ProtocolError;
}

export type StartOutcome =
  | { kind: "started" }
  /** Nothing has this experiment, and what it would run has changed. */
  | { kind: "changed" }
  | { kind: "refused"; error: ProtocolError }
  | { kind: "unknown"; error: ProtocolError };

const sent = new Map<string, SentStart>();
const listeners = new Set<() => void>();
const subscribe = (onChange: () => void): (() => void) => {
  listeners.add(onChange);
  return () => void listeners.delete(onChange);
};
function put(key: string, start: SentStart | undefined): void {
  if (start === undefined) sent.delete(key);
  else sent.set(key, start);
  for (const listener of [...listeners]) listener();
}

/** The workspace, which outlives a daemon's restart and a new grant; without one, this connection target. */
function keyOf(suiteId: string): string {
  const target = window.orrery.daemonConnection?.read();
  return JSON.stringify([target?.identity?.workspaceId ?? target?.epoch ?? 0, suiteId]);
}

/** Send the start `plan` describes, under `binding`, and keep it until its outcome is known. */
async function send(suiteId: string, plan: EvalsPlanResult, binding: string): Promise<StartOutcome> {
  const key = keyOf(suiteId);
  const before = sent.get(key);
  const lost = before?.plan.experimentId === plan.experimentId ? before.lost : undefined;
  put(key, { plan, sending: true, ...(lost === undefined ? {} : { lost }) });
  const { experimentId, suiteRevision, trials, planRevision } = plan;
  const evals = window.orrery.evals;
  const answer =
    evals === undefined
      ? ({
          ok: false,
          error: { code: "METHOD_NOT_FOUND", message: "This app cannot ask a daemon for evals." },
        } as const)
      : await evals
          .start({ experimentId, suiteId, suiteRevision, trials, planRevision, binding })
          .catch(
            (error: unknown) => ({ ok: false, error: { code: "AGENT_TRANSPORT", message: String(error) } }) as const,
          );
  if (answer.ok) {
    put(key, undefined);
    return { kind: "started" };
  }
  const { error } = answer;
  if (error.code === "REVISION_STALE") {
    // The daemon looks for the experiment before it compares the plan, so there is none.
    put(key, undefined);
    return { kind: "changed" };
  }
  if (!settlesAct(error)) {
    put(key, { plan, sending: false, lost: error });
    return { kind: "unknown", error };
  }
  // A refusal settles this sending, and says nothing of an earlier one that was lost.
  put(key, lost === undefined ? undefined : { plan, sending: false, lost, refused: error });
  return { kind: "refused", error };
}

export interface SentStartFeed {
  start: SentStart | undefined;
  /** `undefined` when the daemon or the grant moved meanwhile; what is kept still says where it stands. */
  send: (plan: EvalsPlanResult, binding: string) => Promise<StartOutcome | undefined>;
  /** Its experiment has been seen. */
  found: () => void;
}

export function useSentStart(suiteId: string): SentStartFeed {
  /* The workspace can move only with the scope, so a new scope looks the key up again. */
  useConnectionScope();
  const key = keyOf(suiteId);
  const start = useSyncExternalStore(
    subscribe,
    useCallback(() => sent.get(key), [key]),
  );
  return {
    start,
    send: useCallback(
      async (plan, binding) => {
        const at = readConnectionScope();
        const outcome = await send(suiteId, plan, binding);
        return readConnectionScope() === at ? outcome : undefined;
      },
      [suiteId],
    ),
    found: useCallback(() => put(key, undefined), [key]),
  };
}

/** For a test: what one leaves must not reach the next. */
export const forgetSentStarts = (): void => sent.clear();
