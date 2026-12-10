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
 *
 * It never touches the document: a refresh is a state update, so it cannot move focus, and
 * nothing here announces anything.
 */
import { useEffect, useRef, useState } from "react";
import type { UiDataQueryParams, UiDataQueryResult } from "@orrery/protocol";
import type { BridgeResult } from "../../../src/bridge.js";
import { useNotifications } from "../notifications-context.js";
import { readAnswer, type BindingState, type ViewData } from "./view-data.js";

/** `window.orrery.ui.data.query`, or a canned stand-in for it. */
export type ViewDataQuery = (params: UiDataQueryParams) => Promise<BridgeResult<UiDataQueryResult>>;

/** The least time between two asks for one binding. */
export const REFRESH_INTERVAL_MS = 1000;

export interface ViewDataFeedOptions {
  readonly viewId: string;
  readonly revision: number;
  /** The binding ids of the revision's spec. */
  readonly bindings: readonly string[];
  readonly query: ViewDataQuery;
  /** Called with the whole of the view's data each time any of it changes. */
  readonly onChange: (data: ViewData) => void;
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

  private flush(): void {
    if (this.closed || !this.live) return;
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
    const { viewId, revision, bindings, query } = this.options;
    let answer: BridgeResult<UiDataQueryResult> | undefined;
    try {
      /* Every binding is the query's default: name them only when asking for some. */
      answer = await query({ viewId, revision, ...(ids.length === bindings.length ? {} : { bindings: [...ids] }) });
    } catch {
      answer = undefined;
    }
    for (const id of ids) this.asking.delete(id);
    if (this.closed) return;

    if (answer?.ok !== true) {
      this.lapse(ids);
    } else {
      const answered = answer.result.bindings;
      for (const id of ids) {
        const read = readAnswer(Object.hasOwn(answered, id) ? answered[id] : undefined);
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
}

export function useViewData({ viewId, revision, bindings, query, live }: UseViewDataOptions): ViewData {
  const stream = useNotifications();
  const [data, setData] = useState<ViewData>({});
  const feed = useRef<ViewDataFeed | undefined>(undefined);
  /* The ids themselves, not the array: a re-render with the same bindings starts nothing. */
  const key = [...bindings].sort().join("\n");

  useEffect(() => {
    const ids = key === "" ? [] : key.split("\n");
    if (query === undefined) {
      setData(Object.fromEntries(ids.map((id) => [id, { state: "unavailable" } as const])));
      return undefined;
    }
    const started = new ViewDataFeed({ viewId, revision, bindings: ids, query, onChange: setData });
    feed.current = started;
    started.start();
    const stop = stream.onAny((notification) => started.notify(notification.method));
    return () => {
      stop();
      started.close();
      feed.current = undefined;
    };
  }, [viewId, revision, key, query, stream]);

  useEffect(() => {
    feed.current?.setLive(live);
  }, [live, viewId, revision, key, query, stream]);

  return data;
}
