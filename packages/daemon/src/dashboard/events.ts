/**
 * The dashboard's event stream (#2007): what `GET /dashboard/api/events` holds open for a browser
 * session. Server-sent events, one way by construction: the daemon writes and never reads.
 *
 * A stream is one watcher of `invalidations.ts`, so everything about what it is sent is decided
 * there: the same `dashboard.invalidated` params a bearer connection gets from `dashboard.watch`,
 * derived under the same per-notification check, coalesced the same way, with the session's
 * credential read again before every frame. This module adds only what a stream is:
 *
 * - **Only what the page can reread.** A stream names the collections a session's rpc allowlist
 *   reads (`DASHBOARD_SESSION_COLLECTIONS` in `methods.ts`: `session`, `overview`, `runs`,
 *   `attention`, `agents` and `fleet`) and no other; `fleet` only on a hub and only to a session
 *   whose scope there is unrestricted. A run id and an
 *   event position are written only for a run the session's principal can see, as on the
 *   socket, and a burst of more runs than a watch holds ends the stream with `overflow`, after
 *   which the page reconnects and rereads. The list is not an option: nothing a caller of this
 *   module passes widens it.
 * - **The wire.** `event: dashboard.invalidated`, then `data:` with the params as one line of
 *   JSON, then a blank line. A comment line (`: open`, `: hb`) carries nothing: one when the
 *   stream opens, so a proxy forwards the response at once, and one every
 *   `DASHBOARD_EVENTS_HEARTBEAT_MS`, so a dropped connection is noticed on both ends. A
 *   heartbeat is not an invalidation and makes no page reread.
 * - **It ends with its session.** On the listener's revalidation interval the stream asks
 *   whether the session is still one and its credential still good, and whether the grants are
 *   the ones it was opened under. Signed out, replaced, evicted, idle, expired, revoked: the
 *   response ends. Changed grants: one `session` invalidation, then the response ends. Looking
 *   does not count as a use of the session, so an open tab does not keep it from going idle.
 * - **At most `DASHBOARD_EVENT_STREAMS_PER_SESSION` a session**, beside the hub's own limits a
 *   credential and a daemon. One more is refused before anything is written.
 * - **Nothing is buffered for a reader that is gone.** A response holding more than
 *   {@link EVENT_STREAM_BUFFER_BYTES} unsent gets no more: the watch ends as on overflow.
 * - **Nothing is replayed.** A stream starts empty. A page that connects or reconnects rereads.
 */
import {
  DASHBOARD_EVENT_STREAMS_PER_SESSION,
  DASHBOARD_EVENTS_HEARTBEAT_MS,
  DASHBOARD_INVALIDATED,
  type DashboardWatchLimitDetails,
} from "@orrery/protocol";
import type { Principal } from "../auth/principal.js";
import type { DashboardInvalidations, DashboardWatch, WatchClock } from "./invalidations.js";
import { DASHBOARD_SESSION_COLLECTIONS } from "./methods.js";
import type { DashboardSession } from "./sessions.js";

/** Unsent bytes past which a stream is not written to again. An event is about a hundred. */
export const EVENT_STREAM_BUFFER_BYTES = 64 * 1024;

/** The first bytes of every stream: a comment, so headers and body reach the page at once. */
export const EVENT_STREAM_OPEN = ": open\n\n";
/** The heartbeat: a comment. It names nothing and nothing is reread for it. */
export const EVENT_STREAM_HEARTBEAT = ": hb\n\n";

/** The part of an HTTP response a stream uses. */
export interface EventSink {
  /** Send the response head. Called once, after every limit has passed and before any write. */
  begin(): void;
  write(chunk: string): unknown;
  end(): void;
  /** Bytes written and not yet sent. */
  readonly writableLength: number;
}

export interface EventStreamsOptions {
  watches: DashboardInvalidations;
  /** How often an idle stream re-checks its session and credential: the listener's own interval. */
  revalidateMs: number;
  heartbeatMs?: number | undefined;
  maxPerSession?: number | undefined;
  clock?: WatchClock | undefined;
}

export interface EventStreamRequest {
  session: DashboardSession;
  /** The session's principal as the route just read it: the grants the stream is held to. */
  principal: Principal;
  /**
   * The session's principal as it stands now, or `undefined` once the session or its credential
   * is no longer good. Must not count as a use of the session.
   */
  current(): Principal | undefined;
  sink: EventSink;
}

/** One open stream. The route closes it when the browser goes away. */
export interface EventStream {
  /** Stop: no more writes, timers cleared, its place given back. Does not end the response. */
  close(): void;
}

const SYSTEM_CLOCK: WatchClock = {
  now: () => performance.now(),
  setTimeout: (run, ms) => {
    const timer = setTimeout(run, ms);
    timer.unref?.();
    return timer;
  },
  clearTimeout: (timer) => clearTimeout(timer as ReturnType<typeof setTimeout>),
};

/** Every open event stream of one daemon. */
export class DashboardEventStreams {
  private readonly open = new Map<DashboardSession, number>();
  private readonly streams = new Set<EventStream>();
  /** How to end each session's streams from outside (#2017): a revoked session's close at once. */
  private readonly finishers = new Map<DashboardSession, Set<() => void>>();
  private readonly heartbeatMs: number;
  private readonly maxPerSession: number;
  private readonly clock: WatchClock;

  constructor(private readonly opts: EventStreamsOptions) {
    this.heartbeatMs = opts.heartbeatMs ?? DASHBOARD_EVENTS_HEARTBEAT_MS;
    this.maxPerSession = opts.maxPerSession ?? DASHBOARD_EVENT_STREAMS_PER_SESSION;
    this.clock = opts.clock ?? SYSTEM_CLOCK;
  }

  /** Streams open now. */
  get size(): number {
    return this.streams.size;
  }

  /**
   * Open a stream for `request.session`, or say which limit refused it. Refused: nothing was
   * written and `sink.begin` was not called, so the route still owes the whole reply.
   */
  start(
    request: EventStreamRequest,
  ): { ok: true; stream: EventStream } | { ok: false; limit: DashboardWatchLimitDetails["limit"] } {
    const { session, sink } = request;
    if ((this.open.get(session) ?? 0) >= this.maxPerSession) return { ok: false, limit: "session" };

    let closed = false;
    /** Filled once the hub has accepted the watch; `close` may run before that. */
    const held: { watch?: DashboardWatch } = {};
    let revalidate: unknown;
    let heartbeat: unknown;
    const close = (): void => {
      if (closed) return;
      closed = true;
      held.watch?.close();
      if (revalidate !== undefined) this.clock.clearTimeout(revalidate);
      if (heartbeat !== undefined) this.clock.clearTimeout(heartbeat);
      const left = (this.open.get(session) ?? 1) - 1;
      if (left > 0) this.open.set(session, left);
      else this.open.delete(session);
      this.streams.delete(stream);
      const finishers = this.finishers.get(session);
      finishers?.delete(finish);
      if (finishers?.size === 0) this.finishers.delete(session);
    };
    const stream: EventStream = { close };
    /** Close and end the response: the daemon's own decision that the stream is over. */
    const finish = (): void => {
      if (closed) return;
      close();
      try {
        sink.end();
      } catch {
        // The connection is already gone.
      }
    };
    const write = (chunk: string): void => {
      if (closed) return;
      try {
        sink.write(chunk);
      } catch {
        finish();
      }
    };
    const congested = (): boolean => sink.writableLength > EVENT_STREAM_BUFFER_BYTES;

    const opened = this.opts.watches.watch(
      {
        credentialId: session.credentialId,
        // The rpc allowlist's collections, and no other: filtered before anything is held.
        collections: DASHBOARD_SESSION_COLLECTIONS,
        current: () => {
          const principal = closed ? undefined : request.current();
          // A session or credential that ended takes the response with it, and says nothing.
          if (!principal) finish();
          return principal;
        },
        send: (params) => write(`event: ${DASHBOARD_INVALIDATED}\ndata: ${JSON.stringify(params)}\n\n`),
        congested,
        // The `session` frame was the last one: the page rereads and connects again.
        ended: finish,
      },
      request.principal,
    );
    if (!opened.ok) return opened;
    held.watch = opened.watch;
    this.open.set(session, (this.open.get(session) ?? 0) + 1);
    this.streams.add(stream);
    const finishers = this.finishers.get(session) ?? new Set<() => void>();
    finishers.add(finish);
    this.finishers.set(session, finishers);

    sink.begin();
    write(EVENT_STREAM_OPEN);
    // A connection that was gone before its first byte: closed already, so no timer starts.
    if (closed) return { ok: true, stream };

    const everyRevalidate = (): void => {
      revalidate = undefined;
      // Reads the session and the credential, and ends the stream if either is gone or the
      // grants changed.
      if (closed || !opened.watch.check()) return;
      revalidate = this.clock.setTimeout(everyRevalidate, this.opts.revalidateMs);
    };
    revalidate = this.clock.setTimeout(everyRevalidate, this.opts.revalidateMs);
    const everyHeartbeat = (): void => {
      heartbeat = undefined;
      if (closed) return;
      // A reader that has stopped reading gets no more written for it.
      if (congested()) return finish();
      write(EVENT_STREAM_HEARTBEAT);
      if (!closed) heartbeat = this.clock.setTimeout(everyHeartbeat, this.heartbeatMs);
    };
    heartbeat = this.clock.setTimeout(everyHeartbeat, this.heartbeatMs);
    return { ok: true, stream };
  }

  /**
   * End every stream `session` holds now, responses included, without a frame: what revoking a
   * session does (#2017), so its streams do not wait for the next revalidation. Answers how many.
   */
  endSession(session: DashboardSession): number {
    const finishers = [...(this.finishers.get(session) ?? [])];
    for (const finish of finishers) finish();
    return finishers.length;
  }

  /** How many streams `session` holds open. */
  count(session: DashboardSession): number {
    return this.open.get(session) ?? 0;
  }
}
