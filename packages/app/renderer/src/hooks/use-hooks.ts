/**
 * The hooks behind Settings › Hooks (#1946): `hooks.list`, read when the section mounts, on every
 * new subscription or grant, and when the daemon says hooks changed (`hooks.changed`). Each act
 * goes through the bridge for one hook at a time and is followed by a fresh read, so what is shown
 * is what the daemon holds.
 *
 * Trust is two steps, as `orrery hooks trust` is: `review` asks `hooks.trust` without `reviewed`
 * (it trusts nothing and answers the review), and `confirm` sends exactly that review back. A
 * hook that changed in between is refused `REVISION_STALE`; the review is dropped and the person
 * is asked to review again.
 *
 * Bound to the grant and subscription it read under, like `use-memory-review.ts`: what another
 * grant read is never shown, and an answer that lands after either moved is dropped. Each act
 * also carries the `binding` the main process answered the list with (the connection target,
 * grant and daemon the rows were read from), and a review keeps the binding it was asked under;
 * the main process refuses an act whose binding is no longer the current connection's, so a
 * stale Trust, Revoke or Retry never reaches another daemon or a later grant.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { HookTrustReviewView, HookView, ProtocolError } from "@orrery/protocol";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { hookSupport, refusalText, reviewedParams, type HookSupport } from "./hooks-model.js";

export type HooksState =
  | { phase: "off" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; hooks: HookView[]; asOf: string; binding: string };

export interface HookReport {
  hookRef: string;
  message: string;
  failed: boolean;
}

export interface HooksFeed {
  state: HooksState;
  support: HookSupport;
  /** Hooks with an act in flight: their controls are disabled until it returns. */
  pending: ReadonlySet<string>;
  /** The review a person is looking at, by hook. At most one. */
  review: HookTrustReviewView | undefined;
  /** The last act's outcome, said once, on the hook it was about. */
  report: HookReport | undefined;
  reload: () => void;
  /** Ask for the review. Trusts nothing. */
  startReview: (hookRef: string) => void;
  /** Trust exactly the review on screen. */
  confirmTrust: () => void;
  cancelReview: () => void;
  revoke: (hookRef: string) => void;
  retry: (hookRef: string, deliveryId: string) => void;
}

const NONE: ReadonlySet<string> = new Set();
const OFF: HooksState = { phase: "off" };
const LOADING: HooksState = { phase: "loading" };
type Answer<T> = Promise<{ ok: true; result: T } | { ok: false; error: ProtocolError }>;

export function useHooks(announce: (sentence: string) => void): HooksFeed {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const bridge = window.orrery.hooks;
  const methods = connection.methods;
  const daemon = connection.versions?.daemon;
  const support = useMemo(
    () => hookSupport({ methods, ...(daemon ? { versions: { daemon } } : {}) }),
    [methods, daemon],
  );
  const readable = support.read && bridge !== undefined;
  const scope = `${authority ?? "refused"}#${generation}`;
  const current = useRef(scope);
  current.current = scope;

  const [read, setRead] = useState<{ scope: string; state: HooksState }>();
  const [attempt, setAttempt] = useState(0);
  const [pendingOf, setPendingOf] = useState<{ scope: string; refs: ReadonlySet<string> }>();
  const [reviewOf, setReviewOf] = useState<{ scope: string; review: HookTrustReviewView; binding: string }>();
  const [reportOf, setReportOf] = useState<{ scope: string; report: HookReport }>();
  const inFlight = useRef({ scope, refs: new Set<string>() });

  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  useEffect(() => {
    if (!readable) return;
    let live = true;
    void bridge.list({}).then((result) => {
      if (!live || current.current !== scope) return;
      setRead({
        scope,
        state: result.ok
          ? { phase: "ready", hooks: result.result.hooks, asOf: result.result.asOf, binding: result.result.binding }
          : { phase: "error", message: refusalText(result.error) },
      });
    });
    return () => {
      live = false;
    };
  }, [readable, bridge, attempt, scope]);

  useEffect(() => (readable ? stream.on("hooks.changed", () => reload()) : undefined), [readable, stream, reload]);

  /** One act on one hook: in flight, answered, reported, then the list read again. */
  const act = useCallback(
    <T>(
      hookRef: string,
      call: () => Answer<T>,
      done: (result: T) => string | undefined,
      after?: (result: T) => void,
    ) => {
      const started = current.current;
      if (inFlight.current.scope !== started) inFlight.current = { scope: started, refs: new Set() };
      const refs = inFlight.current.refs;
      if (refs.has(hookRef)) return;
      refs.add(hookRef);
      setPendingOf({ scope: started, refs: new Set(refs) });
      void call().then((result) => {
        refs.delete(hookRef);
        if (current.current !== started) return;
        setPendingOf({ scope: started, refs: new Set(refs) });
        if (result.ok) {
          after?.(result.result);
          const message = done(result.result);
          if (message !== undefined) {
            setReportOf({ scope: started, report: { hookRef, message, failed: false } });
            announce(`${hookRef}: ${message}`);
          }
        } else {
          const message = refusalText(result.error);
          // A stale review is no longer what the person would be trusting.
          if (result.error.code === "REVISION_STALE" || result.error.code === "CONNECTION_STALE")
            setReviewOf(undefined);
          setReportOf({ scope: started, report: { hookRef, message, failed: true } });
          announce(`${hookRef}: ${message}`);
        }
        reload();
      });
    },
    [announce, reload],
  );

  const state = !readable ? OFF : read?.scope === scope ? read.state : LOADING;
  const pending = pendingOf?.scope === scope ? pendingOf.refs : NONE;
  const reviewed = reviewOf?.scope === scope ? reviewOf : undefined;
  const review = reviewed?.review;
  /** The connection the rows on screen were read under; acts on them carry it. */
  const binding = state.phase === "ready" ? state.binding : undefined;
  const report = reportOf?.scope === scope ? reportOf.report : undefined;

  return useMemo<HooksFeed>(
    () => ({
      state,
      support,
      pending,
      review,
      report,
      reload,
      startReview: (hookRef) => {
        if (!bridge || !support.trust || binding === undefined) return;
        setReportOf(undefined);
        act(
          hookRef,
          () => bridge.trust({ hookRef, binding }),
          (result) => (result.trusted ? "Trusted." : undefined),
          (result) => {
            if (!result.trusted) setReviewOf({ scope: current.current, review: result.review, binding });
          },
        );
      },
      confirmTrust: () => {
        if (!bridge || !support.trust || !reviewed) return;
        // The review's own binding: trust is confirmed under the connection that answered it.
        const { review: shown, binding: under } = reviewed;
        const params = { ...reviewedParams(shown), binding: under };
        setReviewOf(undefined);
        act(
          shown.hookRef,
          () => bridge.trust(params),
          (result) => (result.trusted ? "Trusted exactly what you reviewed. It runs from its pinned copy." : undefined),
          (result) => {
            // A daemon that answers a review again trusted nothing: show what it asks about now.
            if (!result.trusted) setReviewOf({ scope: current.current, review: result.review, binding: under });
          },
        );
      },
      cancelReview: () => setReviewOf(undefined),
      revoke: (hookRef) => {
        if (!bridge || !support.revoke || binding === undefined) return;
        act(
          hookRef,
          () => bridge.revoke({ hookRef, binding }),
          (result) =>
            result.revoked
              ? "Revoked. It does not run from its next call on."
              : "It was not trusted, so nothing changed.",
        );
      },
      retry: (hookRef, deliveryId) => {
        if (!bridge || !support.retry || binding === undefined) return;
        act(
          hookRef,
          () => bridge.retryDelivery({ deliveryId, binding }),
          () => "Delivery queued again under the same id.",
        );
      },
    }),
    [state, support, pending, review, reviewed, binding, report, reload, bridge, act],
  );
}
