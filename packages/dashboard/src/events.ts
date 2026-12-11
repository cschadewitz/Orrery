/**
 * The page's side of the dashboard event stream (#2007): `GET /dashboard/api/events`, read with
 * `fetch` because the daemon's cross-site checks want `X-Orrery-Dashboard: 1`, which an
 * `EventSource` cannot send.
 *
 * The stream says what changed, never what it changed to, and the daemon replays nothing. So the
 * one rule here is: whenever the page cannot know what it missed, it rereads what it shows.
 *
 * - The stream opened, for the first time or again after a drop: `onReread`.
 * - Something arrived that this build cannot read: `onReread`.
 * - `dashboard.invalidated` arrived: `onInvalidated` with its names and ids. The page rereads
 *   that collection (or that run) through the guarded read it already makes.
 * - Nothing arrived for two and a half heartbeats: the connection is taken as dropped, closed,
 *   and opened again, which ends in `onReread`.
 *
 * A stream that ends is opened again after a wait that doubles from one second to thirty. `401`
 * ends the follower with `signed-out`; `403` and `404` end it with `unavailable` (a daemon that
 * does not offer the stream), and the page goes on reading on its own schedule. Nothing the
 * stream sends is ever shown: no text from it reaches the page.
 *
 * The stream's text is read by `event-reader.ts`, the contract decoder's rules without zod, so
 * following it adds nothing of `@orrery/protocol` to the page but types.
 */
import type { DashboardInvalidatedParams } from "@orrery/protocol";
import { EVENTS_HEARTBEAT_MS, EVENTS_PATH } from "./contract.js";
import { eventReader } from "./event-reader.js";

/** The connection is taken as dropped after this long with nothing read, a heartbeat included. */
export const EVENTS_SILENCE_MS = EVENTS_HEARTBEAT_MS * 2.5;
/** The wait before the stream is opened again: the first, and the most it doubles to. */
export const EVENTS_RETRY_MS = { first: 1000, most: 30_000 } as const;

export type EventsEnd = "signed-out" | "unavailable";

export interface EventsFollowerOptions {
  /** The page cannot know what it missed: reread everything it shows. */
  onReread(): void;
  /** One collection, or one run in it, changed. Its params hold names and ids only. */
  onInvalidated(params: DashboardInvalidatedParams): void;
  /** The follower stopped for good and will not open the stream again. */
  onEnd?(reason: EventsEnd): void;
  /** The stream is not open: it dropped, or an attempt to open it failed. It is tried again. */
  onDrop?(): void;
  /** For tests. */
  fetcher?: (input: string, init: RequestInit) => Promise<Response>;
  /** For tests. */
  clock?: {
    setTimeout(run: () => void, ms: number): unknown;
    clearTimeout(timer: unknown): void;
  };
}

/** Follows the event stream until `stop()`, a sign-out, or a daemon that does not offer it. */
export function followDashboardEvents(options: EventsFollowerOptions): { stop(): void } {
  const fetcher = options.fetcher ?? ((input, init) => fetch(input, init));
  const clock = options.clock ?? {
    setTimeout: (run, ms) => setTimeout(run, ms),
    clearTimeout: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>),
  };
  let stopped = false;
  let wait: number = EVENTS_RETRY_MS.first;
  let retry: unknown;
  let silence: unknown;
  let abort: AbortController | undefined;

  const quiet = () => {
    clock.clearTimeout(silence);
    silence = undefined;
  };
  const heard = (connection: AbortController) => {
    quiet();
    // Aborting ends the read below, which opens the stream again.
    silence = clock.setTimeout(() => connection.abort(), EVENTS_SILENCE_MS);
  };
  const end = (reason: EventsEnd) => {
    if (stopped) return;
    stopped = true;
    quiet();
    options.onEnd?.(reason);
  };
  const again = () => {
    quiet();
    if (stopped) return;
    options.onDrop?.();
    retry = clock.setTimeout(() => {
      retry = undefined;
      void open();
    }, wait);
    wait = Math.min(wait * 2, EVENTS_RETRY_MS.most);
  };

  async function open(): Promise<void> {
    if (stopped) return;
    const connection = new AbortController();
    abort = connection;
    // The silence watch covers the request too: a daemon that never answers is a dropped stream.
    heard(connection);
    let response: Response;
    try {
      response = await fetcher(EVENTS_PATH, {
        method: "GET",
        credentials: "same-origin",
        cache: "no-store",
        redirect: "error",
        referrerPolicy: "no-referrer",
        headers: { "x-orrery-dashboard": "1", accept: "text/event-stream" },
        signal: connection.signal,
      });
    } catch {
      return again();
    }
    if (stopped) return void response.body?.cancel().catch(() => undefined);
    if (response.status === 401) return end("signed-out");
    if (response.status === 403 || response.status === 404) return end("unavailable");
    const type = response.headers.get("content-type") ?? "";
    if (!response.ok || !response.body || !type.startsWith("text/event-stream")) {
      // Four streams open already (429), or an answer that is not the stream: try again later.
      void response.body?.cancel().catch(() => undefined);
      return again();
    }
    wait = EVENTS_RETRY_MS.first;
    heard(connection);
    // Nothing is replayed: whatever changed while no stream was open is found by reading.
    options.onReread();
    const decoder = eventReader();
    const text = new TextDecoder();
    const reader = response.body.getReader();
    const dropped = () => void reader.cancel().catch(() => undefined);
    connection.signal.addEventListener("abort", dropped, { once: true });
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done || stopped || connection.signal.aborted) break;
        heard(connection);
        for (const signal of decoder.push(text.decode(value, { stream: true }))) {
          if (stopped) break;
          if (signal.kind === "invalidated") options.onInvalidated(signal.params);
          else options.onReread();
        }
      }
    } catch {
      // A dropped connection: opened again below.
    } finally {
      connection.signal.removeEventListener("abort", dropped);
      void reader.cancel().catch(() => undefined);
    }
    again();
  }

  void open();
  return {
    stop() {
      stopped = true;
      quiet();
      clock.clearTimeout(retry);
      retry = undefined;
      abort?.abort();
    },
  };
}
