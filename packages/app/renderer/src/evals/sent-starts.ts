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
  /** Which sending this is. Only that one's answer may change what is kept. */
  attempt: number;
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
  /** `again`: this sending was refused, after an earlier one whose outcome is still not known. */
  | { kind: "refused"; error: ProtocolError; again: boolean }
  | { kind: "unknown"; error: ProtocolError };

const sent = new Map<string, SentStart>();
let attempts = 0;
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
  const attempt = ++attempts;
  /* The experiment may have been found while this was on its way, and another start sent since. A
     late answer is then about nothing that is kept, and must not clear or replace the newer one. */
  const settle = (next: SentStart | undefined): void => {
    if (sent.get(key)?.attempt === attempt) put(key, next);
  };
  put(key, { plan, attempt, sending: true, ...(lost === undefined ? {} : { lost }) });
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
    settle(undefined);
    return { kind: "started" };
  }
  const { error } = answer;
  if (error.code === "REVISION_STALE") {
    // The daemon looks for the experiment before it compares the plan, so there is none.
    settle(undefined);
    return { kind: "changed" };
  }
  if (!settlesAct(error)) {
    settle({ plan, attempt, sending: false, lost: error });
    return { kind: "unknown", error };
  }
  // A refusal settles this sending, and says nothing of an earlier one that was lost.
  settle(lost === undefined ? undefined : { plan, attempt, sending: false, lost, refused: error });
  return { kind: "refused", error, again: lost !== undefined };
}

export interface SentStartFeed {
  start: SentStart | undefined;
  /** `undefined` when the daemon or the grant moved meanwhile; what is kept still says where it stands. */
  send: (plan: EvalsPlanResult, binding: string) => Promise<StartOutcome | undefined>;
  /** This experiment has been seen, so a start of it has nothing left to settle. */
  found: (experimentId: string) => void;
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
    found: useCallback(
      (experimentId) => {
        if (sent.get(key)?.plan.experimentId === experimentId) put(key, undefined);
      },
      [key],
    ),
  };
}

/** For a test: what one leaves must not reach the next. */
export const forgetSentStarts = (): void => sent.clear();
