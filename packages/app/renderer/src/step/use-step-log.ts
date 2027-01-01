/**
 * A step's log: one read on mount, then the push stream — the data half of the step detail
 * pane and of the output pane inside it.
 *
 * A step's output *is* its `agent.update` events, so there is no second method and no
 * second subscription: `runs.events({ runId, stepRunId })` pages over the run's log with
 * the step filter (#158), and `agent.update` notifications carry the same events forwards
 * as they happen. One read serves three readers — the header's host (from
 * `agent.session.opened`), the tool-call list and the output pane — which is why the events
 * and the line buffer come out of the same hook.
 *
 * **How the first page is chosen.** A person opening a step wants its *end*, not its
 * beginning, and `runs.events` has no "last page" anchor. So the first call is an ordinary
 * forward page, which answers two things at once: the page itself, and `lastSeq`. A short
 * step is entirely in that page (`hasMore` false) and costs one call. A long one costs a
 * second — `before: lastSeq + 1`, which is the tail — and the page it just threw away was
 * the cheapest way to learn the number it needed. From there **Load earlier output** pages
 * backwards with `before`, which is the same cursor the in-memory buffer's own trim
 * produces, so the marker row means one thing however it arrived.
 *
 * **Nothing here polls.** A notification is folded into what is held. Reattachment reads
 * a fresh page; earlier output is read only when the person asks for it.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ConnectionState } from "@orrery/design";
import type { ProtocolError } from "@orrery/protocol";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import {
  OutputBuffer,
  updatesOf,
  updatesOfNotification,
  type BufferOptions,
  type BufferedUpdate,
  type LogEvent,
  type OutputRow,
} from "./line-buffer.js";
import { ToolCallFold, type ToolCall } from "./tool-calls.js";

/** One page of the run's log. 500 is the protocol's cap; a step's log is worth one call. */
export const PAGE_SIZE = 500;

export type LogPhase = "loading" | "ready" | "error";

export interface StepLog {
  phase: LogPhase;
  error?: ProtocolError;
  /**
   * Pages as read plus non-output notifications, for session facts. Live text belongs
   * only to the output buffer; tool calls have their own compact projection below.
   */
  events: readonly LogEvent[];
  /** Current tool state, compacted independently of streamed text and ordered by seq. */
  toolCalls: readonly ToolCall[];
  /** The rows the output pane renders: lines, and the seams where the stream stopped. */
  rows: readonly OutputRow[];
  /** Set when there is output in front of what is held; the marker row's cursor. */
  earlierBefore: number | undefined;
  loadingEarlier: boolean;
  loadEarlier: () => void;
  /** Pinned to the end. The surface owns it; the substrate only says when it stopped. */
  following: boolean;
  hold: () => void;
  follow: () => void;
  /** Lines that have arrived since following stopped — the jump button's count. */
  pending: number;
}

export interface StepLogOptions {
  /** The connection, so the stream's seams can be drawn where it stopped and resumed. */
  connection: ConnectionState;
  /** Open held rather than following: a finished step opens at the top (#158). */
  openHeld?: boolean;
  /** Give an update's pictures and recordings rows of their own (#2541): the app can show files. */
  media?: boolean;
  /** Called with how many rows landed in front of the list, for `VirtualList.shiftBy`. */
  onPrepend?: (rows: number) => void;
  /** The buffer's clock and frame scheduler, for a test that drives both. */
  buffer?: BufferOptions;
}

export function useStepLog(runId: string, stepRunId: string, options: StepLogOptions): StepLog {
  const { connection, openHeld = false, media = false, onPrepend, buffer: bufferOptions } = options;
  const stream = useNotifications();
  const generation = useSubscriptionGeneration();
  const pendingUpdates = useRef<BufferedUpdate[]>([]);
  const pendingEvents = useRef<LogEvent[]>([]);
  const reading = useRef(false);
  const readEpoch = useRef(0);

  const [phase, setPhase] = useState<LogPhase>("loading");
  const [error, setError] = useState<ProtocolError | undefined>(undefined);
  const [events, setEvents] = useState<readonly LogEvent[]>([]);
  const [toolCalls, setToolCalls] = useState<readonly ToolCall[]>([]);
  const [rows, setRows] = useState<readonly OutputRow[]>([]);
  const [earlierBefore, setEarlierBefore] = useState<number | undefined>(undefined);
  const [loadingEarlier, setLoadingEarlier] = useState(false);
  const [following, setFollowing] = useState(!openHeld);
  const [heldAt, setHeldAt] = useState<number | undefined>(openHeld ? 0 : undefined);
  const [appended, setAppended] = useState(0);

  /* One buffer per step, and only per step: it is a *sink*, so pushing into it must not
     re-render anything — what re-renders is the array it commits. Its options are read
     once, through a ref, so a caller passing them inline does not get a new buffer (and a
     blank pane) on every render. */
  const settings = useRef(bufferOptions);
  const buffer = useMemo(() => new OutputBuffer({ ...settings.current, media }), [runId, stepRunId, generation, media]);
  // The same lifetime and commit clock as output, without a second stream or text log.
  const tools = useMemo(() => new ToolCallFold(), [runId, stepRunId, generation]);
  const prepend = useRef(onPrepend);
  prepend.current = onPrepend;
  /* Whether to open held is a property of the step at the moment it is opened. Read through
     a ref so that a step *finishing* under the reader does not re-read its log. */
  const held = useRef(openHeld);
  held.current = openHeld;

  useEffect(() => {
    const off = buffer.subscribe((next) => {
      setToolCalls(tools.snapshot());
      setRows(next);
      setAppended(buffer.linesAppended);
      // A trim of the buffer's own front is the same fact as an unread page on disk, and
      // it names a newer cursor, so it wins.
      setEarlierBefore((current) => buffer.trimmedBefore ?? current);
    });
    return () => {
      off();
      buffer.dispose();
    };
  }, [buffer, tools]);

  /* The first page. `live` guards the two awaits against a step the person has left. */
  useEffect(() => {
    let live = true;
    readEpoch.current += 1;
    setLoadingEarlier(false);
    reading.current = true;
    pendingUpdates.current = [];
    pendingEvents.current = [];
    const openAtTop = held.current;
    setPhase("loading");
    setError(undefined);
    setEvents([]);
    setToolCalls([]);
    setEarlierBefore(undefined);
    setFollowing(!openAtTop);
    setHeldAt(openAtTop ? 0 : undefined);

    void (async () => {
      const first = await window.orrery.runs.events({ runId, stepRunId, limit: PAGE_SIZE });
      if (!live) return;
      if (!first.ok) {
        setError(first.error);
        setPhase("error");
        return;
      }
      let page = first.result;
      if (page.hasMore) {
        // The tail, now that `lastSeq` is known. `before` takes the events *immediately*
        // before the cursor, so `lastSeq + 1` is the last page of the step's own log.
        const tail = await window.orrery.runs.events({
          runId,
          stepRunId,
          before: page.lastSeq + 1,
          limit: PAGE_SIZE,
        });
        if (!live) return;
        if (!tail.ok) {
          setError(tail.error);
          setPhase("error");
          return;
        }
        page = tail.result;
      }
      reading.current = false;
      const merged = new Map(page.events.map((event) => [event.seq, event]));
      for (const event of pendingEvents.current) merged.set(event.seq, event);
      tools.add([...merged.values()]);
      setEvents([...merged.values()].sort((a, b) => a.seq - b.seq));
      buffer.load([...updatesOf(page.events), ...pendingUpdates.current].sort((a, b) => a.seq - b.seq));
      pendingEvents.current = [];
      pendingUpdates.current = [];
      setEarlierBefore(page.hasMore ? page.prevCursor : undefined);
      setPhase("ready");
    })();

    return () => {
      live = false;
      readEpoch.current += 1;
    };
  }, [runId, stepRunId, buffer, tools]);

  /* Forwards, from the push channel. `agent.update` is coalesced by the daemon — one frame
     per step per 100ms with many updates inside — so this is a batch, not a line. */
  useEffect(() => {
    const offUpdates = stream.on(
      "agent.update",
      (params) => {
        if (params.stepRunId !== stepRunId) return;
        const updates = updatesOfNotification(params);
        for (const { seq, update } of updates) tools.update(seq, update);
        if (reading.current) pendingUpdates.current.push(...updates);
        else buffer.push(updates);
      },
      { runId },
    );
    /* Everything that is not output but is about this step: the session that opened, the
       permission that settled a tool call, the turn that stopped. `event.appended` excludes
       `agent.update` by design, so the two streams do not overlap. */
    const offEvents = stream.on(
      "event.appended",
      (params) => {
        const event = params.event;
        const payload: Record<string, unknown> = event.payload;
        if (payload["stepRunId"] !== stepRunId) return;
        if (reading.current) pendingEvents.current.push(event);
        else {
          tools.add([event]);
          setToolCalls(tools.snapshot());
          setEvents((current) => [...current, event]);
        }
      },
      { runId },
    );
    return () => {
      offUpdates();
      offEvents();
    };
  }, [stream, runId, stepRunId, buffer, tools]);

  /* The reconnect seam, inline where it happened. Not a banner and not a live region
     (rule 11): where the gap falls in the output is the whole of what it says. */
  const wasLive = useRef(connection === "live");
  useEffect(() => {
    const live = connection === "live";
    if (live === wasLive.current) return;
    wasLive.current = live;
    buffer.mark(live ? "reconnected" : "paused", new Date().toISOString());
  }, [connection, buffer]);

  const hold = useCallback(() => {
    setFollowing(false);
    setHeldAt(buffer.linesAppended);
  }, [buffer]);

  const follow = useCallback(() => {
    setFollowing(true);
    setHeldAt(undefined);
  }, []);

  const loadEarlier = useCallback(() => {
    const before = earlierBefore;
    if (before === undefined || loadingEarlier) return;
    const epoch = readEpoch.current;
    setLoadingEarlier(true);
    void window.orrery.runs.events({ runId, stepRunId, before, limit: PAGE_SIZE }).then((answer) => {
      if (epoch !== readEpoch.current) return;
      setLoadingEarlier(false);
      if (!answer.ok) {
        setError(answer.error);
        return;
      }
      const page = answer.result;
      tools.add(page.events);
      setEvents((current) => [...page.events, ...current]);
      const added = buffer.prepend(updatesOf(page.events), page.hasMore ? page.prevCursor : undefined);
      setEarlierBefore(page.hasMore ? page.prevCursor : undefined);
      // The rows in front moved every index down by `added`; without this the reader is
      // thrown back by exactly the page they asked to see.
      if (added > 0) prepend.current?.(added);
    });
  }, [runId, stepRunId, earlierBefore, loadingEarlier, buffer, tools]);

  const pending = heldAt === undefined ? 0 : Math.max(0, appended - heldAt);

  return {
    phase,
    ...(error === undefined ? {} : { error }),
    events,
    toolCalls,
    rows,
    earlierBefore,
    loadingEarlier,
    loadEarlier,
    following,
    hold,
    follow,
    pending,
  };
}
