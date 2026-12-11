/**
 * The comments on one view (#1972): read while Comment is on, and the two acts that are the
 * person's own.
 *
 * **Read when asked for and again when the view's `seq` moves.** `seq` is the view's journal
 * position, which the list re-reads on `ui.changed`; a comment added or resolved, here or by
 * another client, moves it. So the comments are re-read exactly when something about this view
 * changed, and never on a timer. Off live nothing is asked and what is held stays.
 *
 * **What is held belongs to one daemon and one grant**, as the list of views does
 * (`use-views.ts`). The comments, what is on its way and the last refusal are kept beside the
 * connection scope they were read or made under and shown only while that is still the scope.
 * When another daemon is focused, or this one grants the app anew, they are hidden in that same
 * render and read again; a read's or a write's answer that lands after the move is dropped,
 * never folded into the comments now on screen.
 *
 * **The read names the connection it is for.** It carries the scope as the binding it
 * `expected`; the main process refuses it before asking any daemon unless that is the connection
 * of the moment, and an answer read on another is not shown (`use-views.ts`). So the comments on
 * screen were read on this window's own connection, whatever the main process has moved to
 * since.
 *
 * **A write is bound to the connection it was shown under.** The read answers with the opaque
 * connection `binding` it ran under (`main/ui-binding.ts`). A new comment sends the binding its
 * draft was begun under, with the revision it was written on; Resolve sends the binding of the
 * read its row came from. The main process refuses either before dispatch if the daemon or the
 * grant has changed since, and a write with nothing shown under this connection is not sent.
 * Neither is a write under any binding but this window's own scope: a draft never takes up a
 * grant this window has not heard of and cleared its screen for.
 *
 * **A write answers with the comment after it**, which is folded in at once. A refusal changes
 * nothing held, is said against the panel, and is announced through the app's one announcer.
 * There is no call that reopens a resolved comment, so nothing here does.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ProtocolError, UiFeedbackAddParams, UiViewFeedbackItem } from "@orrery/protocol";
import { useAnnounce } from "../a11y/announce-context.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { commentRefusal } from "./feedback-model.js";
import { CONNECTION_STALE, accessLost, readOn } from "./use-views.js";

export type FeedbackState =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  | {
      phase: "ready";
      feedback: readonly UiViewFeedbackItem[];
      asOf: string;
      /** The connection the comments were read under: what Resolve on one of them sends back. */
      binding: string;
    };

export interface FeedbackFeed {
  state: FeedbackState;
  /** A comment is on its way to the daemon. */
  adding: boolean;
  /** The comments with a resolve on its way. */
  resolving: ReadonlySet<string>;
  /** What the last refused write said, until the next write. */
  refusal: string | undefined;
  reload: () => void;
  /**
   * Add a comment under `binding`, the connection its draft was begun under. Resolves true when
   * the daemon kept the comment and the answer is still this connection's to show.
   */
  add: (params: UiFeedbackAddParams, binding: string | undefined) => Promise<boolean>;
  /** Resolve a comment on screen, under the binding of the read that showed it. */
  resolve: (feedbackId: string) => Promise<boolean>;
}

const LOADING: FeedbackState = { phase: "loading" };
const NO_BRIDGE: ProtocolError = { code: "METHOD_NOT_FOUND", message: "This app cannot ask a daemon for comments." };
/** A write with no read under this connection behind it: refused here, never sent. */
const NOT_SHOWN: ProtocolError = {
  code: CONNECTION_STALE,
  message: "The connection changed since this was shown. Nothing was changed.",
};
const NONE: ReadonlySet<string> = new Set();

interface Held {
  scope: string;
  viewId: string;
  state: FeedbackState;
}

export function useViewFeedback(
  viewId: string | undefined,
  seq: number | undefined,
  live: boolean,
  enabled: boolean,
): FeedbackFeed {
  const announce = useAnnounce();
  /** The daemon and the grant everything below was read, or sent, under. */
  const scope = useConnectionScope();
  const current = useRef(scope);
  current.current = scope;
  /** Whether what was started under `at` may still land: this hook's scope and the bridge's agree. */
  const still = useCallback((at: string): boolean => current.current === at && readConnectionScope() === at, []);

  const [held, setHeld] = useState<Held | undefined>(undefined);
  const [addingOf, setAddingOf] = useState<string | undefined>(undefined);
  const [resolvingOf, setResolvingOf] = useState<{ scope: string; ids: ReadonlySet<string> } | undefined>(undefined);
  const [refusalOf, setRefusalOf] = useState<{ scope: string; viewId: string; message: string } | undefined>(undefined);
  const [asked, setAsked] = useState(0);

  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  /* Another view's refusal is not this view's, and is not said again on the way back to it. */
  useEffect(() => setRefusalOf(undefined), [viewId]);

  /* Another daemon or another grant: what the last one read, sent or refused is let go of. The
     render before this runs already shows none of it. */
  useEffect(() => {
    setHeld((before) => (before?.scope === scope ? before : undefined));
    setAddingOf((before) => (before === scope ? before : undefined));
    setResolvingOf((before) => (before?.scope === scope ? before : undefined));
    setRefusalOf((before) => (before?.scope === scope ? before : undefined));
  }, [scope]);

  useEffect(() => {
    if (!enabled || viewId === undefined || !live) return undefined;
    const list = window.orrery.ui?.feedback.list;
    if (list === undefined) {
      setHeld({ scope, viewId, state: { phase: "error", error: NO_BRIDGE } });
      return undefined;
    }
    let wanted = true;
    void list({ viewId, expected: scope }).then((answer) => {
      /* Answered for another view, or across a move of daemon or grant: not this panel's to show. */
      if (!wanted || !still(scope)) return;
      /* Read on another connection than the one named: not this panel's either. */
      const result = readOn(answer, scope);
      if (result.ok) {
        const { feedback, asOf, binding } = result.result;
        setHeld({ scope, viewId, state: { phase: "ready", feedback, asOf, binding } });
        return;
      }
      const { error } = result;
      /* A failed re-read keeps the comments in hand, as the list of views does; a refusal of
         access does not. */
      setHeld((before) =>
        before?.scope === scope && before.viewId === viewId && before.state.phase === "ready" && !accessLost(error)
          ? before
          : { scope, viewId, state: { phase: "error", error } },
      );
    });
    return () => {
      wanted = false;
    };
  }, [enabled, viewId, seq, live, asked, scope, still]);

  const fold = useCallback((at: string, to: string, item: UiViewFeedbackItem): void => {
    setHeld((before) => {
      if (before?.scope !== at || before.viewId !== to || before.state.phase !== "ready") return before;
      const { feedback } = before.state;
      const next = feedback.some((had) => had.id === item.id)
        ? feedback.map((had) => (had.id === item.id ? item : had))
        : [...feedback, item];
      return { ...before, state: { ...before.state, feedback: next } };
    });
  }, []);

  const refused = useCallback(
    (at: string, about: string, message: string): false => {
      setRefusalOf({ scope: at, viewId: about, message });
      announce(message);
      // A refusal usually means the view moved under the person: read where it is now.
      setAsked((count) => count + 1);
      return false;
    },
    [announce],
  );

  const add = useCallback(
    async (params: UiFeedbackAddParams, binding: string | undefined): Promise<boolean> => {
      const at = current.current;
      setRefusalOf(undefined);
      setAddingOf(at);
      const call = window.orrery.ui?.feedback.add;
      const result =
        call === undefined
          ? ({ ok: false, error: NO_BRIDGE } as const)
          : /* A draft of no connection, or of another than this window is on: never sent. */
            binding === undefined || binding !== at
            ? ({ ok: false, error: NOT_SHOWN } as const)
            : await call({ ...params, binding });
      if (!mounted.current) return false;
      setAddingOf((before) => (before === at ? undefined : before));
      /* Answered after the daemon or the grant moved: neither the comment nor the refusal is
         the panel now on screen's. Nothing is folded, said or announced. */
      if (!still(at)) return false;
      if (!result.ok) return refused(at, params.viewId, commentRefusal("comment", result.error));
      fold(at, params.viewId, result.result.feedback);
      announce("Comment added.");
      return true;
    },
    [announce, fold, refused, still],
  );

  /* The binding of the comments on screen under this connection: what Resolve on one sends. */
  const shownBinding = useRef<string | undefined>(undefined);
  shownBinding.current =
    held !== undefined && held.scope === scope && held.viewId === viewId && held.state.phase === "ready"
      ? held.state.binding
      : undefined;

  const resolve = useCallback(
    async (feedbackId: string): Promise<boolean> => {
      if (viewId === undefined) return false;
      const at = current.current;
      const binding = shownBinding.current;
      setRefusalOf(undefined);
      setResolvingOf((before) => ({
        scope: at,
        ids: new Set([...(before?.scope === at ? before.ids : []), feedbackId]),
      }));
      const call = window.orrery.ui?.feedback.resolve;
      const result =
        call === undefined
          ? ({ ok: false, error: NO_BRIDGE } as const)
          : /* Comments of no connection, or of another than this window is on: nothing is sent. */
            binding === undefined || binding !== at
            ? ({ ok: false, error: NOT_SHOWN } as const)
            : await call({ viewId, feedbackId, binding });
      if (!mounted.current) return false;
      setResolvingOf((before) =>
        before?.scope === at ? { scope: at, ids: new Set([...before.ids].filter((id) => id !== feedbackId)) } : before,
      );
      if (!still(at)) return false;
      if (!result.ok) return refused(at, viewId, commentRefusal("resolve", result.error));
      fold(at, viewId, result.result.feedback);
      announce("Comment resolved.");
      return true;
    },
    [announce, fold, refused, still, viewId],
  );

  const reload = useCallback(() => setAsked((count) => count + 1), []);
  /* What is held is another view's, or another daemon's or grant's: this one has not answered yet. */
  const state: FeedbackState =
    held !== undefined && held.scope === scope && held.viewId === viewId ? held.state : LOADING;
  const adding = addingOf === scope;
  const resolving = resolvingOf !== undefined && resolvingOf.scope === scope ? resolvingOf.ids : NONE;
  /* Another view's refusal is not this view's, and another connection's is not this one's. */
  const refusal =
    refusalOf !== undefined && refusalOf.scope === scope && refusalOf.viewId === viewId ? refusalOf.message : undefined;
  /* One object per change: the surface hands the panel up in an effect keyed on it. */
  return useMemo(
    () => ({ state, adding, resolving, refusal, reload, add, resolve }),
    [state, adding, resolving, refusal, reload, add, resolve],
  );
}
