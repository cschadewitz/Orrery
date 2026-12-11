/**
 * `useViewData` — a view's bindings, answered by the daemon for the person looking.
 *
 * A spec carries no data and the app sends no query of its own: it names a stored revision
 * and, optionally, which of that revision's bindings to answer (`ui.data.query`). What the
 * bindings read is the daemon's business, decided when the revision was saved.
 *
 * `ViewDataFeed` is the whole of the behaviour, as a plain object with a plain test; the hook
 * is the few lines that give it a component's lifetime. What it keeps true:
 *
 * - **The last good answer is kept.** A call that fails leaves a binding's rows on screen,
 *   marked as the last known, and never blanks them. Only an answer replaces an answer: when
 *   the daemon says `forbidden`, that is what the block shows.
 * - **It asks again when the daemon says something changed, and at most once a second a
 *   binding.** Each answer names the notifications that make it stale (`refreshOn`). One
 *   arriving marks the bindings that named it; they are asked together, when the earliest of
 *   them is a second past its last ask. No polling, and no new subscription: the caller
 *   hands over the app's one notification stream.
 * - **One ask at a time a binding.** A binding whose answer is still on its way is not asked
 *   again until it lands, so two answers for one binding cannot arrive out of order.
 * - **Off live, nothing is asked.** The rows held are marked last known; on the way back to
 *   live every binding is asked once (a recovery read, not a poll).
 * - **What is held belongs to one daemon, one grant and one revision.** The caller names the
 *   connection it shows the view under (`scope`: the daemon and the app's grant on it), and
 *   the data is kept beside that scope, the view, the revision and the binding ids. When any
 *   of them moves, what the last one read is hidden in that same render, before the next read
 *   is even asked: another revision that reuses a binding's name never draws the old
 *   revision's rows, and another daemon or grant never draws the last one's. An answer that
 *   lands after the move is dropped, judged against where the bridge is *now*
 *   (`readScope`), not where React last saw it. Only a transient loss of the same daemon
 *   under the same grant keeps rows as the last known.
 * - **A read names the connection it is for, and an answer is drawn only if it was read on
 *   that one.** This window hears of a switch, or of a new grant, by a pushed update, so the
 *   main process can already be on the next connection when a read leaves here. Every read
 *   therefore carries the scope as the binding it `expected`: the main process refuses it
 *   before asking any daemon unless that is the connection of the moment
 *   (`main/ui-binding.ts`). And the answer's own `binding`, the connection the main process
 *   read it on, must be the scope asked under; an answer that names another, or none, is not
 *   this view's and is treated as a read that failed. So a valid answer from the next daemon
 *   is never drawn under the last one's scope, whatever this window has or has not heard.
 * - **A refusal of access holds nothing.** When the daemon refuses the call itself for want
 *   of access (an authentication refusal, or the method gone), the rows read before it are
 *   let go, not kept as the last known: the block says there is no access. An answer that
 *   names another view or revision than the one asked is not this view's, and draws nothing.
 *
 * It never touches the document: a refresh is a state update, so it cannot move focus, and
 * nothing here announces anything.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { AUTH_ERROR_CODES, type ProtocolError, type UiDataQueryParams, type UiDataQueryResult } from "@orrery/protocol";
import type { BridgeResult, UiBound, UiRead } from "../../../src/bridge.js";
import { useNotifications } from "../notifications-context.js";
import { readAnswer, type BindingState, type ViewData } from "./view-data.js";

/**
 * `window.orrery.ui.data.query`, or a canned stand-in for it: asked with the binding of the
 * connection the view is shown under (`expected`), answered with the one it was read on.
 */
export type ViewDataQuery = (params: UiRead<UiDataQueryParams>) => Promise<BridgeResult<UiBound<UiDataQueryResult>>>;

/** The least time between two asks for one binding. */
export const REFRESH_INTERVAL_MS = 1000;

/**
 * What a call the daemon refused for want of access leaves a binding in: an authentication
 * refusal is no access, a method the daemon no longer has is not available. Any other failure
 * is a hiccup, and answers `undefined`: the rows held stay, as the last known.
 */
function accessLost(error: ProtocolError): "forbidden" | "unavailable" | undefined {
  if ((AUTH_ERROR_CODES as readonly string[]).includes(error.code)) return "forbidden";
  return error.code === "PROTOCOL_METHOD" ? "unavailable" : undefined;
}

export interface ViewDataFeedOptions {
  readonly viewId: string;
  readonly revision: number;
  /** The binding ids of the revision's spec. */
  readonly bindings: readonly string[];
  readonly query: ViewDataQuery;
  /**
   * The connection this feed reads for (the daemon, and the app's grant on it), as the binding
   * the main process knows it by (`useConnectionScope()`). Sent with every read, so the main
   * process refuses one started for another connection than it is on; and an answer whose own
   * `binding` is not this one is not drawn.
   */
  readonly expected: string;
  /** Called with the whole of the view's data each time any of it changes. */
  readonly onChange: (data: ViewData) => void;
  /**
   * Whether the connection this feed was started under (the daemon, and the app's grant on
   * it) is still the one the bridge is on. Asked before each call and when its answer lands:
   * once it says no, the feed asks nothing more and reports nothing more. Absent, it holds.
   */
  readonly current?: () => boolean;
  readonly now?: () => number;
}

export class ViewDataFeed {
  private data: Record<string, BindingState> = {};
  private readonly refreshOn = new Map<string, readonly string[]>();
  private readonly asked = new Map<string, number>();
  private readonly dirty = new Set<string>();
  private readonly asking = new Set<string>();
  private timer: ReturnType<typeof setTimeout> | undefined;
  private live = true;
  private closed = false;
  private readonly now: () => number;

  constructor(private readonly options: ViewDataFeedOptions) {
    this.now = options.now ?? Date.now;
    for (const id of options.bindings) this.data[id] = { state: "loading" };
  }

  /** The first read: every binding, once. */
  start(): void {
    this.emit();
    for (const id of this.options.bindings) this.dirty.add(id);
    this.flush();
  }

  /** A daemon notification arrived. Bindings whose answer named it are asked again, in time. */
  notify(method: string): void {
    for (const [id, names] of this.refreshOn) if (names.includes(method)) this.dirty.add(id);
    this.schedule();
  }

  /** The connection changed. Off live nothing is asked; back on live everything is, once. */
  setLive(live: boolean): void {
    if (live === this.live || this.closed) return;
    this.live = live;
    if (!live) {
      clearTimeout(this.timer);
      this.timer = undefined;
      this.lapse(this.options.bindings);
      this.emit();
      return;
    }
    for (const id of this.options.bindings) this.dirty.add(id);
    this.schedule();
  }

  close(): void {
    this.closed = true;
    clearTimeout(this.timer);
    this.timer = undefined;
  }

  private emit(): void {
    this.options.onChange({ ...this.data });
  }

  /** Every binding that holds an answer now holds it as the last known. */
  private lapse(ids: readonly string[]): void {
    for (const id of ids) {
      const held = this.data[id];
      if (held?.state === "ok") this.data[id] = { ...held, stale: true };
      else if (held?.state === "loading") this.data[id] = { state: "failed" };
    }
  }

  private schedule(): void {
    if (this.closed || !this.live || this.timer !== undefined || this.dirty.size === 0) return;
    const now = this.now();
    let wait = Number.POSITIVE_INFINITY;
    for (const id of this.dirty) {
      if (this.asking.has(id)) continue;
      wait = Math.min(wait, Math.max(0, (this.asked.get(id) ?? -REFRESH_INTERVAL_MS) + REFRESH_INTERVAL_MS - now));
    }
    /* Everything dirty is in flight: its answer schedules the next ask. */
    if (wait === Number.POSITIVE_INFINITY) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      this.flush();
    }, wait);
  }

  /** The connection moved on: nothing this feed could still ask or hear is its view's to show. */
  private moved(): boolean {
    if (this.closed) return true;
    if (this.options.current === undefined || this.options.current()) return false;
    this.close();
    return true;
  }

  private flush(): void {
    if (this.closed || !this.live || this.moved()) return;
    const now = this.now();
    const due = [...this.dirty].filter(
      (id) => !this.asking.has(id) && (this.asked.get(id) ?? -REFRESH_INTERVAL_MS) + REFRESH_INTERVAL_MS <= now,
    );
    if (due.length > 0) void this.ask(due, now);
    this.schedule();
  }

  private async ask(ids: readonly string[], now: number): Promise<void> {
    for (const id of ids) {
      this.dirty.delete(id);
      this.asking.add(id);
      this.asked.set(id, now);
    }
    const { viewId, revision, bindings, query, expected } = this.options;
    let answer: BridgeResult<UiBound<UiDataQueryResult>> | undefined;
    try {
      /* Every binding is the query's default: name them only when asking for some. */
      answer = await query({
        viewId,
        revision,
        ...(ids.length === bindings.length ? {} : { bindings: [...ids] }),
        expected,
      });
    } catch {
      answer = undefined;
    }
    for (const id of ids) this.asking.delete(id);
    /* Answered across a move of daemon or grant: not this connection's to show. */
    if (this.moved()) return;
    /* Read on another connection than the one asked for (the main process had moved on and
       this window had not heard), or on one it did not name: not this view's, whatever it
       holds. A read that failed; the scope's own move, when it is heard, reads again. */
    if (answer?.ok === true && answer.result.binding !== expected) answer = undefined;

    if (answer?.ok !== true) {
      const lost = answer === undefined ? undefined : accessLost(answer.error);
      if (lost === undefined) this.lapse(ids);
      else {
        /* Refused, not unreachable: what was read before the refusal is let go. */
        for (const id of ids) {
          this.data[id] = { state: lost };
          this.refreshOn.delete(id);
        }
      }
    } else {
      /* An answer about another view or revision is not this one's, whatever it holds. */
      const mine = answer.result.viewId === viewId && answer.result.revision === revision;
      const answered = answer.result.bindings;
      for (const id of ids) {
        const read = readAnswer(mine && Object.hasOwn(answered, id) ? answered[id] : undefined);
        this.data[id] = read.state;
        this.refreshOn.set(id, read.refreshOn);
      }
    }
    this.emit();
    this.schedule();
  }
}

export interface UseViewDataOptions {
  viewId: string;
  revision: number;
  /** The binding ids of the revision's spec, in any order. */
  bindings: readonly string[];
  /** Absent when the daemon does not list `ui.data.query`: every binding is then unavailable. */
  query: ViewDataQuery | undefined;
  /** The connection is live. */
  live: boolean;
  /**
   * The connection the view is shown under, as an opaque key: the daemon, and the app's grant
   * on it (`useConnectionScope()`). Data is held beside it and never shown under another. It
   * is sent with every read as the binding expected, and an answer read on another is dropped.
   */
  scope: string;
  /**
   * The scope the bridge is on right now, read synchronously (`readConnectionScope`). An
   * answer that lands after it has moved from `scope` is dropped, even before React has
   * rendered the move. Absent, `scope` is all there is to go by.
   */
  readScope?: (() => string) | undefined;
}

/** What a view's bindings hold before any answer: nothing, said per binding. */
function blank(ids: readonly string[], state: "loading" | "unavailable"): ViewData {
  return Object.fromEntries(ids.map((id) => [id, { state } as const]));
}

export function useViewData({
  viewId,
  revision,
  bindings,
  query,
  live,
  scope,
  readScope,
}: UseViewDataOptions): ViewData {
  const stream = useNotifications();
  /* The ids themselves, not the array: a re-render with the same bindings starts nothing. */
  const key = [...bindings].sort().join("\n");
  /* Everything the data belongs to. What is held under another is never returned, not even
     for the one render before the effect below lets go of it. */
  const offered = query !== undefined;
  const owner = JSON.stringify([scope, viewId, revision, key, offered]);
  const [held, setHeld] = useState<{ owner: string; data: ViewData } | undefined>(undefined);
  const feed = useRef<ViewDataFeed | undefined>(undefined);
  const reading = useRef(readScope);
  reading.current = readScope;
  const unread = useMemo(
    () => blank(key === "" ? [] : key.split("\n"), offered ? "loading" : "unavailable"),
    [key, offered],
  );

  useEffect(() => {
    if (query === undefined) return undefined;
    const ids = key === "" ? [] : key.split("\n");
    const started = new ViewDataFeed({
      viewId,
      revision,
      bindings: ids,
      query,
      expected: scope,
      onChange: (data) => setHeld({ owner, data }),
      current: () => reading.current === undefined || reading.current() === scope,
    });
    feed.current = started;
    started.start();
    const stop = stream.onAny((notification) => started.notify(notification.method));
    return () => {
      stop();
      started.close();
      feed.current = undefined;
      /* Let go of what this owner read, not only hide it. */
      setHeld((before) => (before?.owner === owner ? undefined : before));
    };
  }, [viewId, revision, key, query, stream, scope, owner]);

  useEffect(() => {
    feed.current?.setLive(live);
  }, [live, viewId, revision, key, query, stream, scope]);

  return held !== undefined && held.owner === owner ? held.data : unread;
}
