/**
 * The digest behind Attention's memory section (#1403): read when the surface opens, on every new
 * subscription, and when the daemon says memory changed (`memory.changed`, sent only for a change
 * this caller can see). Answers go through the bridge one at a time per note, and the digest is
 * read again after each, so what is shown is always what the daemon holds.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { MemoryDigestResult } from "@orca/protocol";
import { useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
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
  /** Notes with an answer in flight: their controls are disabled until it returns. */
  pending: ReadonlySet<string>;
  /** The last answer's outcome, said once, next to the note it was about. */
  report: { id: string; message: string; failed: boolean } | undefined;
  reload: () => void;
  accept: (entry: { id: string; text: string }, words?: string) => void;
  reject: (id: string) => void;
  undo: (id: string) => void;
}

export function useMemoryReview(): MemoryReview {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const stream = useNotifications();
  const bridge = window.orca.memory;
  const support = memoryReviewSupport(connection.methods);
  const readable = support.read && bridge !== undefined;
  const [state, setState] = useState<MemoryReviewState>(readable ? { phase: "loading" } : { phase: "off" });
  const [attempt, setAttempt] = useState(0);
  const [pending, setPending] = useState<ReadonlySet<string>>(new Set());
  const [report, setReport] = useState<MemoryReview["report"]>(undefined);
  const inFlight = useRef(new Set<string>());

  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!readable) {
      setState({ phase: "off" });
      return;
    }
    let live = true;
    void bridge.digest({}).then((result) => {
      if (!live) return;
      setState(
        result.ok
          ? { phase: "ready", digest: result.result }
          : { phase: "error", message: `${result.error.code}: ${result.error.message}` },
      );
    });
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, generation]);

  useEffect(() => (readable ? stream.on("memory.changed", () => reload()) : undefined), [readable, stream, reload]);

  const answer = useCallback(
    (id: string, call: () => Promise<{ ok: boolean; error?: { message: string } }>, done: string) => {
      if (inFlight.current.has(id)) return;
      inFlight.current.add(id);
      setPending(new Set(inFlight.current));
      void call().then((result) => {
        inFlight.current.delete(id);
        setPending(new Set(inFlight.current));
        setReport(
          result.ok
            ? { id, message: done, failed: false }
            : { id, message: `Nothing changed: ${result.error?.message ?? "the daemon refused it"}.`, failed: true },
        );
        reload();
      });
    },
    [reload],
  );

  const canAnswer = support.answer && bridge !== undefined;
  return useMemo(
    () => ({
      state,
      canAnswer,
      pending,
      report,
      reload,
      accept: (entry, words) => {
        if (!bridge) return;
        const params = acceptParams(entry, words);
        answer(
          entry.id,
          () => bridge.accept(params),
          params.text ? "Accepted in your words. It is in memory now." : "Accepted. It is in memory now.",
        );
      },
      reject: (id) => bridge && answer(id, () => bridge.reject({ id }), "Rejected. It is forgotten."),
      undo: (id) => bridge && answer(id, () => bridge.undo({ id }), "Undone. It is forgotten."),
    }),
    [state, canAnswer, pending, report, reload, bridge, answer],
  );
}
