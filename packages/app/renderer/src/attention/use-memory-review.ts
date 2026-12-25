/**
 * The digest behind Attention's memory section (#1403): read when the surface opens, on every new
 * subscription, and when the daemon says memory changed (`memory.changed`, sent only for a change
 * this caller can see). Answers go through the bridge one at a time per note, and the digest is
 * read again after each, so what is shown is always what the daemon holds.
 *
 * Bound to the daemon and grant it was read under (#882, `use-connection-scope.ts`): the digest, the
 * answers in flight and the last outcome belong to one connection and one subscription. When either moves, what
 * the previous one read is hidden in the same render, before the new read returns, and an answer
 * that completes afterwards is dropped rather than said under the new grant.
 *
 * Every call carries that connection too, because this window hears of a move after the main
 * process has made it: a read or an answer for another connection is refused there before any
 * daemon is asked (`main/memory-binding.ts`), so words typed on one card never reach another daemon.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { MemoryDigestResult } from "@orrery/protocol";
import type { BridgeResult } from "../../../src/bridge.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { CONNECTION_STALE, readOn } from "../views/use-views.js";
import { acceptParams, memoryReviewSupport } from "./memory-review.js";

export type MemoryReviewState =
  | { phase: "off" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; digest: MemoryDigestResult };

export interface MemoryReview {
  state: MemoryReviewState;
  /** Whether the daemon takes answers (`memory.accept`, `reject`, `undo`) from this app. */
  canAnswer: boolean;
  /** Whether it takes answers to pin suggestions (`memory.pin`, `memory.declinePin`, #1404). */
  canPin: boolean;
  /** Notes with an answer in flight: their controls are disabled until it returns. */
  pending: ReadonlySet<string>;
  /** The last answer's outcome, said once, next to the note it was about. */
  report: { id: string; message: string; failed: boolean } | undefined;
  reload: () => void;
  accept: (entry: { id: string; text: string }, words?: string) => void;
  reject: (id: string) => void;
  undo: (id: string) => void;
  pin: (id: string) => void;
  declinePin: (id: string) => void;
}

type Report = MemoryReview["report"];
const NONE: ReadonlySet<string> = new Set();
const OFF: MemoryReviewState = { phase: "off" };
const LOADING: MemoryReviewState = { phase: "loading" };
const daysAgo = (days: number): string => new Date(Date.now() - days * 86_400_000).toISOString();

/** `days` is how far back the digest reads; absent, the daemon's own week. */
export function useMemoryReview(days?: number): MemoryReview {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  /** The daemon and the grant, as the binding the main process checks a call against. */
  const binding = useConnectionScope();
  const stream = useNotifications();
  const bridge = window.orrery.memory;
  const support = memoryReviewSupport(connection.methods);
  const readable = support.read && bridge !== undefined;
  /** The connection and subscription everything below was read or answered under. */
  const scope = `${binding}#${generation}`;
  const current = useRef(scope);
  current.current = scope;

  /** A digest of one period is never shown as another's: the period is part of what was read. */
  const wanted = `${scope}#${days ?? "default"}`;
  const [read, setRead] = useState<{ key: string; state: MemoryReviewState } | undefined>(undefined);
  const [attempt, setAttempt] = useState(0);
  const [pendingOf, setPendingOf] = useState<{ scope: string; ids: ReadonlySet<string> } | undefined>(undefined);
  const [reportOf, setReportOf] = useState<{ scope: string; report: Report } | undefined>(undefined);
  const inFlight = useRef({ scope, ids: new Set<string>() });

  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!readable) return;
    let live = true;
    void bridge
      .digest({ ...(days === undefined ? {} : { since: daysAgo(days) }), expected: binding })
      .then((answer) => {
        if (!live || current.current !== scope || readConnectionScope() !== binding) return;
        const result = readOn(answer, binding);
        setRead({
          key: wanted,
          state: result.ok
            ? { phase: "ready", digest: result.result }
            : { phase: "error", message: `${result.error.code}: ${result.error.message}` },
        });
      });
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope, binding, wanted, days]);

  useEffect(() => (readable ? stream.on("memory.changed", () => reload()) : undefined), [readable, stream, reload]);

  const answer = useCallback(
    (id: string, call: () => Promise<BridgeResult<{ binding: string }>>, done: string) => {
      const started = scope;
      // A card drawn for a connection this window has already left: nothing is sent.
      if (current.current !== started || readConnectionScope() !== binding) return;
      if (inFlight.current.scope !== started) inFlight.current = { scope: started, ids: new Set() };
      const ids = inFlight.current.ids;
      if (ids.has(id)) return;
      ids.add(id);
      setPendingOf({ scope: started, ids: new Set(ids) });
      void call().then((answered) => {
        const result = readOn(answered, binding);
        ids.delete(id);
        // Answered under a grant or subscription that has since moved: not this one's to say.
        if (current.current !== started || readConnectionScope() !== binding) return;
        setPendingOf({ scope: started, ids: new Set(ids) });
        setReportOf({
          scope: started,
          report: result.ok
            ? { id, message: done, failed: false }
            : {
                id,
                // The main process's own refusal says what is known of the outcome.
                message:
                  result.error.code === CONNECTION_STALE
                    ? result.error.message
                    : `Nothing changed: ${result.error.message}.`,
                failed: true,
              },
        });
        reload();
      });
    },
    [binding, reload, scope],
  );

  // What another grant or subscription read is never shown, not even while this one's read runs.
  const state = !readable ? OFF : read?.key === wanted ? read.state : LOADING;
  const pending = pendingOf?.scope === scope ? pendingOf.ids : NONE;
  const report = reportOf?.scope === scope ? reportOf.report : undefined;
  const canAnswer = support.answer && bridge !== undefined;
  const canPin = support.pin && bridge?.pin !== undefined && bridge.declinePin !== undefined;
  return useMemo(
    () => ({
      state,
      canAnswer,
      canPin,
      pending,
      report,
      reload,
      accept: (entry, words) => {
        if (!bridge) return;
        const params = acceptParams(entry, words);
        answer(
          entry.id,
          () => bridge.accept({ ...params, binding }),
          params.text ? "Accepted in your words. It is in memory now." : "Accepted. It is in memory now.",
        );
      },
      reject: (id) => bridge && answer(id, () => bridge.reject({ id, binding }), "Rejected. It is forgotten."),
      undo: (id) => bridge && answer(id, () => bridge.undo({ id, binding }), "Undone. It is forgotten."),
      pin: (id) =>
        bridge?.pin &&
        answer(
          id,
          () => bridge.pin({ id, reason: "pinned from a suggestion", binding }),
          "Pinned. Every brief starts with it now.",
        ),
      declinePin: (id) =>
        bridge?.declinePin &&
        answer(
          id,
          () => bridge.declinePin({ id, binding }),
          "Not pinned. It is not suggested again until later work confirms it.",
        ),
    }),
    [state, canAnswer, canPin, pending, report, reload, bridge, binding, answer],
  );
}
