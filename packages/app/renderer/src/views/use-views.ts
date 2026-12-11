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
 * **What is held outlives the connection.** Off live nothing is asked, and the list in hand is
 * marked as last known rather than dropped.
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
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ProtocolError,
  UiViewSummary,
  UiViewsDeleteResult,
  UiViewsGetResult,
  UiViewsListResult,
} from "@orrery/protocol";
import type { BridgeResult } from "../../../src/bridge.js";
import { useAnnounce } from "../a11y/announce-context.js";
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
  /** Make `revision` the one the person sees. Keeps a draft. Resolves true when the daemon took it. */
  activate: (viewId: string, revision: number) => Promise<boolean>;
  pin: (viewId: string) => Promise<boolean>;
  unpin: (viewId: string) => Promise<boolean>;
  rename: (viewId: string, title: string) => Promise<boolean>;
  remove: (view: UiViewSummary) => Promise<boolean>;
}

const NO_BRIDGE: ProtocolError = { code: "METHOD_NOT_FOUND", message: "This app cannot ask a daemon for views." };

export function useViews(live: boolean): ViewsFeed {
  const stream = useNotifications();
  const announce = useAnnounce();
  const generation = useSubscriptionGeneration();
  const [state, setState] = useState<ViewsState>({ phase: "loading" });
  const [busy, setBusy] = useState<ReadonlySet<string>>(() => new Set());
  const [report, setReport] = useState<ViewReport | undefined>(undefined);

  const mounted = useRef(true);
  const reading = useRef(false);
  const again = useRef(false);
  const liveRef = useRef(live);
  liveRef.current = live;

  const read = useCallback((): void => {
    if (!liveRef.current) return;
    if (reading.current) {
      again.current = true;
      return;
    }
    const list = window.orrery.ui?.views.list;
    if (list === undefined) {
      setState({ phase: "error", error: NO_BRIDGE });
      return;
    }
    reading.current = true;
    void list().then((result) => {
      reading.current = false;
      if (!mounted.current) return;
      if (result.ok) {
        const { views, quotas, asOf } = result.result;
        setState({ phase: "ready", views, quotas, asOf });
      } else {
        /* A failed re-read keeps what is held: the list a person is looking at is worth more
           than the error that replaced it. Only a first read with nothing to show says so. */
        setState((current) => (current.phase === "ready" ? current : { phase: "error", error: result.error }));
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

  /* The first read, the recovery read on the way back to live, and one per subscription generation. */
  useEffect(() => {
    if (live) read();
  }, [live, generation, read]);

  useEffect(() => stream.on("ui.changed", () => read()), [stream, read]);

  /** One write: mark the view busy, call, fold the answer or report the refusal. */
  const write = useCallback(
    async <T>(
      act: ViewAct,
      viewId: string,
      call: (() => Promise<BridgeResult<T>>) | undefined,
      fold: (views: readonly UiViewSummary[], result: T) => readonly UiViewSummary[],
      done?: (result: T) => string,
    ): Promise<boolean> => {
      const result: BridgeResult<T> = call === undefined ? { ok: false, error: NO_BRIDGE } : await call();
      setBusy((current) => new Set([...current].filter((id) => id !== viewId)));
      if (!mounted.current) return result.ok;
      if (!result.ok) {
        const message = refusalSentence(act, result.error);
        setReport({ viewId, message, failed: true });
        announce(message);
        // A refusal usually means the view moved under the person: show where it is now.
        read();
        return false;
      }
      setState((current) =>
        current.phase === "ready" ? { ...current, views: fold(current.views, result.result) } : current,
      );
      const message = done?.(result.result);
      setReport(message === undefined ? undefined : { viewId, message, failed: false });
      if (message !== undefined) announce(message);
      return true;
    },
    [announce, read],
  );

  const begin = (viewId: string): void => {
    setReport(undefined);
    setBusy((current) => new Set([...current, viewId]));
  };

  const replace = (views: readonly UiViewSummary[], result: { view: UiViewSummary }): readonly UiViewSummary[] =>
    views.map((view) => (view.id === result.view.id ? result.view : view));

  const activate = useCallback(
    (viewId: string, revision: number) => {
      begin(viewId);
      const call = window.orrery.ui?.views.activate;
      return write("activate", viewId, call && (() => call({ viewId, revision })), replace);
    },
    [write],
  );
  const pin = useCallback(
    (viewId: string) => {
      begin(viewId);
      const call = window.orrery.ui?.views.pin;
      return write("pin", viewId, call && (() => call({ viewId })), replace);
    },
    [write],
  );
  const unpin = useCallback(
    (viewId: string) => {
      begin(viewId);
      const call = window.orrery.ui?.views.unpin;
      return write("unpin", viewId, call && (() => call({ viewId })), replace);
    },
    [write],
  );
  const rename = useCallback(
    (viewId: string, title: string) => {
      begin(viewId);
      const call = window.orrery.ui?.views.rename;
      return write("rename", viewId, call && (() => call({ viewId, title })), replace);
    },
    [write],
  );
  const remove = useCallback(
    (view: UiViewSummary) => {
      begin(view.id);
      const call = window.orrery.ui?.views.delete;
      return write<UiViewsDeleteResult>(
        "delete",
        view.id,
        call && (() => call({ viewId: view.id })),
        (views, result) => views.filter((held) => held.id !== result.viewId),
        (result) => deletedSentence(view.title, result.remains),
      );
    },
    [write],
  );

  return { state, busy, report, reload: read, activate, pin, unpin, rename, remove };
}

export type ViewRevisionState =
  /** `previous` is the last answer for this same view, while another revision of it is on its way. */
  | { phase: "loading"; previous?: UiViewsGetResult }
  /** The view, or that revision of it, is not there for this person. */
  | { phase: "missing" }
  | { phase: "error"; error: ProtocolError }
  | { phase: "ready"; result: UiViewsGetResult };

/**
 * One revision of one view, with the view's history. `revision` absent is the one the person
 * sees. `seq` is the view's journal position from the list: when it moves, the view is read
 * again. An answer that arrives after the selection moved on is dropped.
 */
export function useViewRevision(
  viewId: string | undefined,
  revision: number | undefined,
  seq: number | undefined,
  live: boolean,
): ViewRevisionState {
  const [held, setHeld] = useState<{ key: string; state: ViewRevisionState }>({ key: "", state: { phase: "loading" } });
  const key = viewId === undefined ? "" : `${viewId}@${revision ?? "current"}`;

  useEffect(() => {
    if (viewId === undefined || !live) return undefined;
    const get = window.orrery.ui?.views.get;
    if (get === undefined) {
      setHeld({ key, state: { phase: "error", error: NO_BRIDGE } });
      return undefined;
    }
    let current = true;
    void get({ viewId, ...(revision === undefined ? {} : { revision }) }).then((result) => {
      if (!current) return;
      if (result.ok) {
        setHeld({ key, state: { phase: "ready", result: result.result } });
        return;
      }
      const missing = isMissing(result.error);
      /* A failed re-read of the revision already on screen keeps it there, as the list does. */
      setHeld((before) =>
        missing
          ? { key, state: { phase: "missing" } }
          : before.key === key && before.state.phase === "ready"
            ? before
            : { key, state: { phase: "error", error: result.error } },
      );
    });
    return () => {
      current = false;
    };
  }, [viewId, revision, seq, live, key]);

  if (held.key === key) return held.state;
  /* What is held is for another selection: this one has not answered yet. */
  return held.state.phase === "ready" && held.state.result.view.id === viewId
    ? { phase: "loading", previous: held.state.result }
    : { phase: "loading" };
}
