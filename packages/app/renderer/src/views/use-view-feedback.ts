/**
 * The comments on one view (#1972): read while Comment is on, and the two acts that are the
 * person's own.
 *
 * **Read when asked for and again when the view's `seq` moves.** `seq` is the view's journal
 * position, which the list re-reads on `ui.changed`; a comment added or resolved, here or by
 * another client, moves it. So the comments are re-read exactly when something about this view
 * changed, and never on a timer. Off live nothing is asked and what is held stays.
 *
 * **A write answers with the comment after it**, which is folded in at once. A refusal changes
 * nothing held, is said against the panel, and is announced through the app's one announcer.
 * There is no call that reopens a resolved comment, so nothing here does.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ProtocolError, UiFeedbackAddParams, UiViewFeedbackItem } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { commentRefusal } from "./feedback-model.js";

export type FeedbackState =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  | { phase: "ready"; feedback: readonly UiViewFeedbackItem[]; asOf: string };

export interface FeedbackFeed {
  state: FeedbackState;
  /** A comment is on its way to the daemon. */
  adding: boolean;
  /** The comments with a resolve on its way. */
  resolving: ReadonlySet<string>;
  /** What the last refused write said, until the next write. */
  refusal: string | undefined;
  reload: () => void;
  /** Resolves true when the daemon kept the comment. */
  add: (params: UiFeedbackAddParams) => Promise<boolean>;
  resolve: (feedbackId: string) => Promise<boolean>;
}

const LOADING: FeedbackState = { phase: "loading" };
const NO_BRIDGE: ProtocolError = { code: "METHOD_NOT_FOUND", message: "This app cannot ask a daemon for comments." };

interface Held {
  viewId: string | undefined;
  state: FeedbackState;
}

export function useViewFeedback(
  viewId: string | undefined,
  seq: number | undefined,
  live: boolean,
  enabled: boolean,
): FeedbackFeed {
  const announce = useAnnounce();
  const [held, setHeld] = useState<Held>({ viewId: undefined, state: { phase: "loading" } });
  const [adding, setAdding] = useState(false);
  const [resolving, setResolving] = useState<ReadonlySet<string>>(() => new Set());
  const [refusal, setRefusal] = useState<string | undefined>(undefined);
  const [asked, setAsked] = useState(0);

  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  /* Another view's refusal is not this view's. */
  useEffect(() => setRefusal(undefined), [viewId]);

  useEffect(() => {
    if (!enabled || viewId === undefined || !live) return undefined;
    const list = window.orrery.ui?.feedback.list;
    if (list === undefined) {
      setHeld({ viewId, state: { phase: "error", error: NO_BRIDGE } });
      return undefined;
    }
    let current = true;
    void list({ viewId }).then((result) => {
      if (!current) return;
      if (result.ok) {
        setHeld({ viewId, state: { phase: "ready", feedback: result.result.feedback, asOf: result.result.asOf } });
        return;
      }
      /* A failed re-read keeps the comments in hand, as the list of views does. */
      setHeld((before) =>
        before.viewId === viewId && before.state.phase === "ready"
          ? before
          : { viewId, state: { phase: "error", error: result.error } },
      );
    });
    return () => {
      current = false;
    };
  }, [enabled, viewId, seq, live, asked]);

  const fold = useCallback((to: string, item: UiViewFeedbackItem): void => {
    setHeld((before) => {
      if (before.viewId !== to || before.state.phase !== "ready") return before;
      const { feedback } = before.state;
      const next = feedback.some((had) => had.id === item.id)
        ? feedback.map((had) => (had.id === item.id ? item : had))
        : [...feedback, item];
      return { viewId: to, state: { ...before.state, feedback: next } };
    });
  }, []);

  const refused = useCallback(
    (message: string): false => {
      setRefusal(message);
      announce(message);
      // A refusal usually means the view moved under the person: read where it is now.
      setAsked((count) => count + 1);
      return false;
    },
    [announce],
  );

  const add = useCallback(
    async (params: UiFeedbackAddParams): Promise<boolean> => {
      setRefusal(undefined);
      setAdding(true);
      const call = window.orrery.ui?.feedback.add;
      const result = call === undefined ? ({ ok: false, error: NO_BRIDGE } as const) : await call(params);
      if (!mounted.current) return result.ok;
      setAdding(false);
      if (!result.ok) return refused(commentRefusal("comment", result.error));
      fold(params.viewId, result.result.feedback);
      announce("Comment added.");
      return true;
    },
    [announce, fold, refused],
  );

  const resolve = useCallback(
    async (feedbackId: string): Promise<boolean> => {
      if (viewId === undefined) return false;
      setRefusal(undefined);
      setResolving((current) => new Set([...current, feedbackId]));
      const call = window.orrery.ui?.feedback.resolve;
      const result =
        call === undefined ? ({ ok: false, error: NO_BRIDGE } as const) : await call({ viewId, feedbackId });
      if (!mounted.current) return result.ok;
      setResolving((current) => new Set([...current].filter((id) => id !== feedbackId)));
      if (!result.ok) return refused(commentRefusal("resolve", result.error));
      fold(viewId, result.result.feedback);
      announce("Comment resolved.");
      return true;
    },
    [announce, fold, refused, viewId],
  );

  const reload = useCallback(() => setAsked((count) => count + 1), []);
  /* What is held is another view's: this one has not answered yet. */
  const state: FeedbackState = held.viewId === viewId ? held.state : LOADING;
  /* One object per change: the surface hands the panel up in an effect keyed on it. */
  return useMemo(
    () => ({ state, adding, resolving, refusal, reload, add, resolve }),
    [state, adding, resolving, refusal, reload, add, resolve],
  );
}
