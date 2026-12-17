/**
 * The Views surface's data (#1971): the person's own views, one view's revision, and the five
 * choices that are theirs.
 *
 * **The list is read once and again when the daemon says a view changed.** `ui.changed` names a
 * view and its journal's last sequence number and carries nothing else, so it is an
 * invalidation, not a patch: `ui.views.list` is read again, and a deleted view is simply absent
 * from the answer. Reads are coalesced: a change that arrives while one is on its way is
 * followed by exactly one more. There is no polling. A new subscription generation, and the
 * way back to live, are a recovery read each.
 *
 * **What is held belongs to one daemon and one grant** (the coordinator panel's fence,
 * `chrome/use-connection-scope.ts`). The list, the open revision, what is busy and the last
 * write's report are each kept beside the connection scope they were read or made under, and
 * shown only while that is still the scope: when another daemon is focused, or this one grants
 * the app anew, what the last one read is hidden in that same render and let go, and it is read
 * again. An answer that lands after the move, a read's or a write's, is dropped: it is never
 * folded into the list now on screen.
 *
 * **A read names the connection it is for, and is shown only if it was read on that one.** This
 * window hears of a switch, or of a new grant, by a pushed update, so the main process can
 * already be on the next connection when a read leaves here. Each read therefore carries the
 * scope as the binding it `expected`, and the main process refuses it before asking any daemon
 * unless that is the connection of the moment (`main/ui-binding.ts`). An answer whose own
 * `binding` is not the scope it was asked under is not this screen's, whatever it holds: it is
 * treated as that refusal. Neither is retried: the scope's own move, when it is heard, reads
 * again.
 *
 * **A choice is bound to the connection it was shown under.** Each read answers with the opaque
 * connection `binding` it ran under (`main/ui-binding.ts`). A choice (use a revision, keep, pin,
 * unpin, rename, delete) sends back the binding of the read its control, or its confirmation,
 * was drawn from, and the main process refuses it before dispatch if the daemon or the grant has
 * changed since. A choice with nothing shown under this connection is not sent at all.
 *
 * **What is held outlives a transient loss of the same connection.** Off live nothing is asked,
 * and the list in hand is marked as last known rather than dropped. A read the daemon refuses
 * for want of access is not that: what was held is let go and the refusal is said.
 *
 * **One view's revision is read when it is opened and when its `seq` moves.** `seq` is the
 * view's own journal position (`UiViewSummary.seq`, the number `ui.changed` names), so a rename,
 * a new revision or a change of current revision re-reads the open view once, and a change to
 * some other view does not.
 *
 * **A write answers with the view after it**, which is folded into the list at once, so the
 * screen does not wait for the push that follows; the push then re-reads the same thing. A
 * refused write changes nothing here and is reported against the view it was about. Writes the
 * daemon does not push to this window as words (a delete's result, a refusal) are said through
 * the app's one announcer.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AUTH_ERROR_CODES,
  type ProtocolError,
  type UiViewSummary,
  type UiViewsDeleteResult,
  type UiViewsGetResult,
  type UiViewsListResult,
} from "@orrery/protocol";
import type { BridgeResult, UiBound } from "../../../src/bridge.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import { deletedSentence, isMissing, refusalSentence, type ViewAct } from "./views-model.js";

export type ViewsState =
  | { phase: "loading" }
  | { phase: "error"; error: ProtocolError }
  | {
      phase: "ready";
      views: readonly UiViewSummary[];
      quotas: UiViewsListResult["quotas"];
      /** When the daemon answered the read the list came from. */
      asOf: string;
      /** The connection the list was read under: what a choice about one of its rows sends back. */
      binding: string;
    };

/** What the last write said, against the view it was about. */
export interface ViewReport {
  viewId: string;
  message: string;
  failed: boolean;
}

export interface ViewsFeed {
  state: ViewsState;
  /** The view ids with a write on its way. */
  busy: ReadonlySet<string>;
  /** The last write's result, until the next write. */
  report: ViewReport | undefined;
  reload: () => void;
  /*
   * The five choices. Each names the `binding` of the read its control or its confirmation was
   * drawn from; with none (nothing shown under this connection) nothing is sent. Each resolves
   * true when the daemon took it and the answer is still this connection's to show.
   */
  /** Make `revision` the one the person sees. Keeps a draft. */
  activate: (viewId: string, revision: number, binding: string | undefined) => Promise<boolean>;
  pin: (viewId: string, binding: string | undefined) => Promise<boolean>;
  unpin: (viewId: string, binding: string | undefined) => Promise<boolean>;
  rename: (viewId: string, title: string, binding: string | undefined) => Promise<boolean>;
  remove: (view: UiViewSummary, binding: string | undefined) => Promise<boolean>;
}

const NO_BRIDGE: ProtocolError = { code: "METHOD_NOT_FOUND", message: "This app cannot ask a daemon for views." };
/** The code the main process refuses a read or a choice from another connection with (`main/ui-binding.ts`). */
export const CONNECTION_STALE = "CONNECTION_STALE";
/** A choice with no read under this connection behind it: refused here, never sent. */
const NOT_SHOWN: ProtocolError = {
  code: CONNECTION_STALE,
  message:
    "The connection changed since this was shown. Nothing was changed; look again and repeat it if it still applies.",
};
/** An answer read on another connection than the one its read named: no answer for this screen. */
const READ_ELSEWHERE: ProtocolError = {
  code: CONNECTION_STALE,
  message: "The connection changed since this was shown. It is read again from the daemon in front now.",
};

/**
 * A read's answer, for the screen that asked under `expected`: an answer the main process read
 * on any other connection, or on one it did not name, is the refusal it should have been.
 */
export function readOn<T extends { binding: string }>(result: BridgeResult<T>, expected: string): BridgeResult<T> {
  return result.ok && result.result.binding !== expected ? { ok: false, error: READ_ELSEWHERE } : result;
}
const LOADING: ViewsState = { phase: "loading" };
const NONE_BUSY: ReadonlySet<string> = new Set();

/** A refusal that says this caller may not read here at all: not a passing failure. */
export const accessLost = (error: ProtocolError): boolean =>
  (AUTH_ERROR_CODES as readonly string[]).includes(error.code) || error.code === "PROTOCOL_METHOD";

/**
 * Whether what was started under `at` may still land: the surface's scope and the bridge's
 * agree. React's copy follows a render behind, so the bridge is asked as well.
 */
const still = (current: { readonly current: string }, at: string): boolean =>
  current.current === at && readConnectionScope() === at;

export function useViews(live: boolean): ViewsFeed {
  const stream = useNotifications();
  const announce = useAnnounce();
  const generation = useSubscriptionGeneration();
  /** The daemon and the grant everything below was read, or sent, under. */
  const scope = useConnectionScope();
  const current = useRef(scope);
  current.current = scope;

  const [held, setHeld] = useState<{ scope: string; state: ViewsState } | undefined>(undefined);
  const [busyOf, setBusyOf] = useState<{ scope: string; ids: ReadonlySet<string> } | undefined>(undefined);
  const [reportOf, setReportOf] = useState<{ scope: string; report: ViewReport } | undefined>(undefined);

  const mounted = useRef(true);
  /** The scope of the read on its way, so a read under the last scope never holds up this one's. */
  const reading = useRef<string | undefined>(undefined);
  const again = useRef(false);
  const liveRef = useRef(live);
  liveRef.current = live;

  /* Another daemon or another grant: what the last one read is let go of, not kept out of sight.
     The render before this runs already shows none of it: nothing below is shown under a scope
     other than `scope`. */
  useEffect(() => {
    setHeld((before) => (before?.scope === scope ? before : undefined));
    setBusyOf((before) => (before?.scope === scope ? before : undefined));
    setReportOf((before) => (before?.scope === scope ? before : undefined));
  }, [scope]);

  const read = useCallback((): void => {
    if (!liveRef.current) return;
    const at = current.current;
    if (reading.current === at) {
      again.current = true;
      return;
    }
    const list = window.orrery.ui?.views.list;
    if (list === undefined) {
      setHeld({ scope: at, state: { phase: "error", error: NO_BRIDGE } });
      return;
    }
    reading.current = at;
    again.current = false;
    void list({ expected: at }).then((answer) => {
      if (reading.current === at) reading.current = undefined;
      /* Answered across a move of daemon or grant: not this connection's to show. */
      if (!mounted.current || !still(current, at)) return;
      /* Read on another connection than the one named (the main process had moved and this
         window has not heard): not this screen's, and a refusal like the one below. */
      const result = readOn(answer, at);
      if (result.ok) {
        const { views, quotas, asOf, binding } = result.result;
        setHeld({ scope: at, state: { phase: "ready", views, quotas, asOf, binding } });
      } else {
        const { error } = result;
        /* A failed re-read keeps what is held: the list a person is looking at is worth more
           than the error that replaced it. Only a first read with nothing to show says so, and
           a refusal of access, after which what was read is no longer this caller's to see. */
        setHeld((before) =>
          before?.scope === at && before.state.phase === "ready" && !accessLost(error)
            ? before
            : { scope: at, state: { phase: "error", error } },
        );
      }
      if (again.current) {
        again.current = false;
        read();
      }
    });
  }, []);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  /* The first read, the recovery read on the way back to live, one per subscription generation,
     and one under each new daemon or grant. */
  useEffect(() => {
    if (live) read();
  }, [live, generation, scope, read]);

  useEffect(() => stream.on("ui.changed", () => read()), [stream, read]);

  /** One write: mark the view busy, call, fold the answer or report the refusal. */
  const write = useCallback(
    async <T>(
      act: ViewAct,
      viewId: string,
      binding: string | undefined,
      call: ((binding: string) => Promise<BridgeResult<T>>) | undefined,
      fold: (views: readonly UiViewSummary[], result: T) => readonly UiViewSummary[],
      done?: (result: T) => string,
    ): Promise<boolean> => {
      const at = current.current;
      setReportOf(undefined);
      setBusyOf((before) => ({ scope: at, ids: new Set([...(before?.scope === at ? before.ids : []), viewId]) }));
      const result: BridgeResult<T> =
        call === undefined
          ? { ok: false, error: NO_BRIDGE }
          : binding === undefined
            ? { ok: false, error: NOT_SHOWN }
            : await call(binding);
      setBusyOf((before) =>
        before?.scope === at ? { scope: at, ids: new Set([...before.ids].filter((id) => id !== viewId)) } : before,
      );
      /* Answered after the daemon or the grant moved: neither the answer nor the refusal is the
         view now on screen's. Nothing is folded, said or announced. */
      if (!mounted.current || !still(current, at)) return false;
      if (!result.ok) {
        const message = refusalSentence(act, result.error);
        setReportOf({ scope: at, report: { viewId, message, failed: true } });
        announce(message);
        // A refusal usually means the view moved under the person: show where it is now.
        read();
        return false;
      }
      setHeld((before) =>
        before?.scope === at && before.state.phase === "ready"
          ? { scope: at, state: { ...before.state, views: fold(before.state.views, result.result) } }
          : before,
      );
      const message = done?.(result.result);
      setReportOf(message === undefined ? undefined : { scope: at, report: { viewId, message, failed: false } });
      if (message !== undefined) announce(message);
      return true;
    },
    [announce, read],
  );

  const replace = (views: readonly UiViewSummary[], result: { view: UiViewSummary }): readonly UiViewSummary[] =>
    views.map((view) => (view.id === result.view.id ? result.view : view));

  const activate = useCallback(
    (viewId: string, revision: number, binding: string | undefined) => {
      const call = window.orrery.ui?.views.activate;
      return write(
        "activate",
        viewId,
        binding,
        call && ((bound) => call({ viewId, revision, binding: bound })),
        replace,
      );
    },
    [write],
  );
  const pin = useCallback(
    (viewId: string, binding: string | undefined) => {
      const call = window.orrery.ui?.views.pin;
      return write("pin", viewId, binding, call && ((bound) => call({ viewId, binding: bound })), replace);
    },
    [write],
  );
  const unpin = useCallback(
    (viewId: string, binding: string | undefined) => {
      const call = window.orrery.ui?.views.unpin;
      return write("unpin", viewId, binding, call && ((bound) => call({ viewId, binding: bound })), replace);
    },
    [write],
  );
  const rename = useCallback(
    (viewId: string, title: string, binding: string | undefined) => {
      const call = window.orrery.ui?.views.rename;
      return write("rename", viewId, binding, call && ((bound) => call({ viewId, title, binding: bound })), replace);
    },
    [write],
  );
  const remove = useCallback(
    (view: UiViewSummary, binding: string | undefined) => {
      const call = window.orrery.ui?.views.delete;
      return write<UiViewsDeleteResult>(
        "delete",
        view.id,
        binding,
        call && ((bound) => call({ viewId: view.id, binding: bound })),
        (views, result) => views.filter((kept) => kept.id !== result.viewId),
        (result) => deletedSentence(view.title, result.remains),
      );
    },
    [write],
  );

  const reload = useCallback(() => read(), [read]);
  /* What another daemon or grant read, or reported, is never shown: not even for the render
     before it is let go of, or while this one's read runs. */
  const state = held !== undefined && held.scope === scope ? held.state : LOADING;
  const busy = busyOf !== undefined && busyOf.scope === scope ? busyOf.ids : NONE_BUSY;
  const report = reportOf !== undefined && reportOf.scope === scope ? reportOf.report : undefined;
  return useMemo(
    () => ({ state, busy, report, reload, activate, pin, unpin, rename, remove }),
    [state, busy, report, reload, activate, pin, unpin, rename, remove],
  );
}

/** One revision of one view as the bridge answers it: with the connection it was read under. */
export type ViewRevisionResult = UiBound<UiViewsGetResult>;

export type ViewRevisionState =
  /** `previous` is the last answer for this same view, while another revision of it is on its way. */
  | { phase: "loading"; previous?: ViewRevisionResult }
  /** The view, or that revision of it, is not there for this person. */
  | { phase: "missing" }
  | { phase: "error"; error: ProtocolError }
  | { phase: "ready"; result: ViewRevisionResult };

const LOADING_REVISION: ViewRevisionState = { phase: "loading" };

/**
 * One revision of one view, with the view's history. `revision` absent is the one the person
 * sees. `seq` is the view's journal position from the list: when it moves, the view is read
 * again. An answer that arrives after the selection moved on is dropped, and so is one that
 * arrives after the daemon or the grant did: what one connection read is not shown under
 * another, not even as the stand-in while the next read runs.
 */
export function useViewRevision(
  viewId: string | undefined,
  revision: number | undefined,
  seq: number | undefined,
  live: boolean,
): ViewRevisionState {
  const scope = useConnectionScope();
  const now = useRef(scope);
  now.current = scope;
  const [held, setHeld] = useState<{ scope: string; key: string; state: ViewRevisionState } | undefined>(undefined);
  const key = viewId === undefined ? "" : `${viewId}@${revision ?? "current"}`;

  /* Another daemon or grant: let go of what the last one read. */
  useEffect(() => setHeld((before) => (before?.scope === scope ? before : undefined)), [scope]);

  useEffect(() => {
    if (viewId === undefined || !live) return undefined;
    const get = window.orrery.ui?.views.get;
    if (get === undefined) {
      setHeld({ scope, key, state: { phase: "error", error: NO_BRIDGE } });
      return undefined;
    }
    let current = true;
    void get({ viewId, ...(revision === undefined ? {} : { revision }), expected: scope }).then((answer) => {
      if (!current || !still(now, scope)) return;
      /* Read on another connection than the one named: not this screen's to show. */
      const result = readOn(answer, scope);
      if (result.ok) {
        setHeld({ scope, key, state: { phase: "ready", result: result.result } });
        return;
      }
      const { error } = result;
      /* A failed re-read of the revision already on screen keeps it there, as the list does;
         a refusal of access does not. */
      setHeld((before) =>
        isMissing(error)
          ? { scope, key, state: { phase: "missing" } }
          : before?.scope === scope && before.key === key && before.state.phase === "ready" && !accessLost(error)
            ? before
            : { scope, key, state: { phase: "error", error } },
      );
    });
    return () => {
      current = false;
    };
  }, [viewId, revision, seq, live, key, scope]);

  if (held === undefined || held.scope !== scope) return LOADING_REVISION;
  if (held.key === key) return held.state;
  /* What is held is for another selection: this one has not answered yet. */
  return held.state.phase === "ready" && held.state.result.view.id === viewId
    ? { phase: "loading", previous: held.state.result }
    : LOADING_REVISION;
}
