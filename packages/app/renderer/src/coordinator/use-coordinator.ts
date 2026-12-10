/**
 * The coordinator panel's data (#1883; incubating flag `coordinator`): the focused daemon's
 * threads, the one on screen, and the running turn's streamed output.
 *
 * **Fenced per connection.** What is read belongs to one daemon (the target epoch), one grant
 * and one subscription. When any of them moves, what the previous one read is hidden in the same
 * render, before the new read returns, and an answer that arrives afterwards is dropped: one
 * daemon's thread never appears under another's name. A move to another daemon also lets go of
 * the selected thread, whose id means nothing there. The main process fences each call by the
 * same epoch (`callInConnection`), so a call made for one daemon never reaches the next.
 *
 * **Let go on loss of access.** What was read is dropped, not only hidden, when access goes: a move
 * of daemon, grant or subscription, the coordinator methods leaving `hello` (the flag turned off),
 * or a read the daemon refuses for want of access (an authentication refusal, the method gone, or
 * the thread now hidden from this caller, which reads as not found). A read that fails for any
 * other reason keeps the thread on screen: that is a hiccup, not a refusal.
 *
 * **Pushed, not polled.** `coordinator.changed` re-reads the list, and the thread on screen when
 * it is the one that moved; `coordinator.update` is folded into the stream for the thread on
 * screen. A new subscription reads both again, since frames between the two were never sent.
 * Each listener belongs to the scope it was attached under and stamps what it folds with that
 * scope, never with whichever is current when a frame arrives; a frame that arrives once the
 * connection has moved past that scope, before the panel has caught up with the move, is dropped.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AUTH_ERROR_CODES,
  COORDINATOR_THREAD_NOT_FOUND,
  COORDINATOR_THREAD_PAGE_MAX,
  type CoordinatorThreadSummaryView,
  type CoordinatorThreadView,
  type ProtocolError,
} from "@orrery/protocol";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";
import {
  coordinatorSupport,
  foldUpdate,
  mergeThreadPage,
  sendReason,
  streamSettled,
  unavailableReason,
  type CoordinatorSupport,
  type HostFacts,
  type LiveTurn,
  THREAD_PAGES_PER_READ,
} from "./coordinator-model.js";

/** How many threads the panel lists: the most recently updated, as the daemon orders them. */
export const THREADS_SHOWN = 50;

export type ThreadsState =
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; threads: readonly CoordinatorThreadSummaryView[]; total: number };

export type ThreadState =
  | { phase: "none" }
  | { phase: "loading" }
  | { phase: "missing"; threadId: string }
  | { phase: "error"; message: string }
  | { phase: "ready"; thread: CoordinatorThreadView };

export interface SendReport {
  message: string;
  failed: boolean;
}

export interface Coordinator {
  support: CoordinatorSupport;
  /** Why the panel has nothing to show on this daemon; undefined when it has. */
  unavailable: string | undefined;
  /** Why no message can be sent here; undefined when one can. */
  cannotSend: string | undefined;
  host: HostFacts;
  threads: ThreadsState;
  thread: ThreadState;
  /** The running turn's streamed output for the thread on screen, until the journal has it. */
  live: LiveTurn | undefined;
  /** A message or an open is in flight. */
  busy: boolean;
  /** What the last send or open came to, said once beside the composer. */
  report: SendReport | undefined;
  open: () => Promise<string | undefined>;
  send: (text: string) => Promise<boolean>;
  cancel: () => void;
}

const LOADING_THREADS: ThreadsState = { phase: "loading" };
const NO_THREAD: ThreadState = { phase: "none" };
const LOADING_THREAD: ThreadState = { phase: "loading" };

const say = (error: ProtocolError): string => `${error.code}: ${error.message}`;
const notFound = (error: ProtocolError): boolean =>
  error.code === "COORDINATOR_INVALID" && error.details?.["reason"] === COORDINATOR_THREAD_NOT_FOUND;
/** A refusal that says this caller may no longer read here at all: not a passing failure. */
export const accessLost = (error: ProtocolError): boolean =>
  (AUTH_ERROR_CODES as readonly string[]).includes(error.code) || error.code === "PROTOCOL_METHOD";

/** One daemon, one grant, one subscription: what a read or a pushed frame belongs to. */
const scopeOf = (epoch: number, authority: number | undefined, generation: number): string =>
  `${epoch}#${authority ?? "refused"}#${generation}`;

/**
 * The scope the bridge is on right now, read synchronously: React's copy follows a render behind,
 * and a frame or an answer that lands in between must be judged against where the connection is.
 */
function liveScope(): string {
  const snapshot = window.orrery.connection.read();
  return scopeOf(window.orrery.daemonConnection?.read().epoch ?? 0, snapshot.authority, snapshot.generation ?? 0);
}

/** Whether what was started under `at` may still land: the panel's scope and the bridge's agree. */
const still = (current: { readonly current: string | undefined }, at: string): boolean =>
  current.current === at && liveScope() === at;

/** The focused daemon's epoch and the facts that name its machine. */
function useTarget(): { epoch: number; host: HostFacts } {
  const bridge = window.orrery.daemonConnection;
  const read = useCallback((): { epoch: number; host: HostFacts } => {
    const target = bridge?.read();
    const focused = bridge?.fleet?.read().machines.find((machine) => machine.focused);
    const machines = bridge?.fleet?.read().machines.length ?? 0;
    return {
      epoch: target?.epoch ?? 0,
      host: {
        ...(focused && machines > 1 ? { fleetName: focused.name } : {}),
        ...(target?.profile ? { profileName: target.profile.name } : {}),
        ...(target ? { source: target.source, url: target.url } : {}),
      },
    };
  }, [bridge]);
  const [target, setTarget] = useState(read);
  useEffect(() => {
    const update = () => setTarget(read());
    const offTarget = bridge?.subscribe(update);
    const offFleet = bridge?.fleet?.subscribe(update);
    update();
    return () => {
      offTarget?.();
      offFleet?.();
    };
  }, [bridge, read]);
  return target;
}

export function useCoordinator(
  selected: string | undefined,
  onSelect: (threadId: string | undefined) => void,
): Coordinator {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const stream = useNotifications();
  const { epoch, host } = useTarget();
  const bridge = window.orrery.coordinator;
  const support = useMemo(() => coordinatorSupport(connection.methods), [connection.methods]);
  const readable = support.read && bridge !== undefined;

  /** The daemon, grant and subscription everything below was read under. */
  const scope = scopeOf(epoch, authority, generation);
  /** The scope while the panel may read here at all; undefined once the methods or bridge go. */
  const access = readable ? scope : undefined;
  const current = useRef(access);
  current.current = access;

  /* Another daemon: the selected thread's id names nothing there. Not on a reconnect to the same
     one, where the thread is still the person's and is read again. */
  const lastEpoch = useRef(epoch);
  useEffect(() => {
    if (lastEpoch.current === epoch) return;
    lastEpoch.current = epoch;
    onSelect(undefined);
  }, [epoch, onSelect]);

  const [threadsOf, setThreadsOf] = useState<{ scope: string; state: ThreadsState } | undefined>(undefined);
  const [threadOf, setThreadOf] = useState<{ scope: string; id: string; state: ThreadState } | undefined>(undefined);
  const [liveOf, setLiveOf] = useState<{ scope: string; live: LiveTurn } | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [reportOf, setReportOf] = useState<{ scope: string; report: SendReport } | undefined>(undefined);
  const [listAttempt, setListAttempt] = useState(0);
  const [threadAttempt, setThreadAttempt] = useState(0);

  const selectedRef = useRef(selected);
  selectedRef.current = selected;
  // What a send came to is said beside the thread it was sent in, not the next one opened.
  useEffect(() => setReportOf(undefined), [selected]);

  /* The thread on screen as read so far, and the cursor its next read goes on from. */
  const held = useRef<{ scope: string; id: string; thread: CoordinatorThreadView; cursor: string } | undefined>(
    undefined,
  );

  /* Access moved or went (another daemon, grant or subscription; the methods or the bridge gone):
     what the last one read is let go of, not kept out of sight. The render before this runs
     already shows none of it, because nothing below is shown under a scope other than `access`. */
  useEffect(() => {
    held.current = undefined;
    setThreadsOf(undefined);
    setThreadOf(undefined);
    setLiveOf(undefined);
    setReportOf(undefined);
  }, [access]);

  /** A refusal that says access is gone: drop everything held under `at` and say why. */
  const refused = useCallback((at: string, error: ProtocolError) => {
    held.current = undefined;
    setThreadsOf({ scope: at, state: { phase: "error", message: say(error) } });
    const id = selectedRef.current;
    setThreadOf(id === undefined ? undefined : { scope: at, id, state: { phase: "error", message: say(error) } });
    setLiveOf(undefined);
  }, []);

  useEffect(() => {
    if (access === undefined || !bridge) return;
    let live = true;
    void bridge.list({ limit: THREADS_SHOWN }).then((answer) => {
      if (!live || !still(current, access)) return;
      if (!answer.ok && accessLost(answer.error)) return refused(access, answer.error);
      setThreadsOf({
        scope: access,
        state: answer.ok
          ? { phase: "ready", threads: answer.result.threads, total: answer.result.total }
          : { phase: "error", message: say(answer.error) },
      });
    });
    return () => {
      live = false;
    };
  }, [access, bridge, listAttempt, refused]);

  /* The thread on screen, read in bounded pages (protocol "Paging a thread"): from the beginning
     when it is chosen, then on from the last complete page's cursor each time it changes, folded
     into what is held. A read that runs past `THREAD_PAGES_PER_READ` pages shows what it has and
     the next change reads on from there. */
  useEffect(() => {
    if (access === undefined || !bridge || selected === undefined) return;
    let live = true;
    const fresh = () => live && still(current, access) && selectedRef.current === selected;
    void (async () => {
      const prior = held.current?.scope === access && held.current.id === selected ? held.current : undefined;
      let thread = prior?.thread;
      let cursor = prior?.cursor;
      for (let pages = 0; pages < THREAD_PAGES_PER_READ; pages++) {
        const answer = await bridge.get({
          threadId: selected,
          limit: COORDINATOR_THREAD_PAGE_MAX,
          ...(cursor !== undefined ? { cursor } : {}),
        });
        if (!fresh()) return;
        if (!answer.ok) {
          if (accessLost(answer.error)) return refused(access, answer.error);
          if (notFound(answer.error)) {
            // Gone, or hidden from this caller now: what was held of it goes with it.
            if (held.current?.id === selected) held.current = undefined;
            setThreadOf({ scope: access, id: selected, state: { phase: "missing", threadId: selected } });
            setLiveOf((was) => (was?.live.threadId === selected ? undefined : was));
            return;
          }
          // A passing failure: a thread already on screen stays there; a failed first read says why.
          if (thread === undefined)
            setThreadOf({ scope: access, id: selected, state: { phase: "error", message: say(answer.error) } });
          return;
        }
        thread = mergeThreadPage(thread, answer.result.thread);
        cursor = answer.result.nextCursor;
        if (answer.result.complete) break;
      }
      if (thread === undefined || cursor === undefined) return;
      held.current = { scope: access, id: selected, thread, cursor };
      const shown = thread;
      setThreadOf({ scope: access, id: selected, state: { phase: "ready", thread: shown } });
      // The journal has what was streamed: the stream goes.
      setLiveOf((was) =>
        was !== undefined && was.scope === access && !streamSettled(shown, was.live) ? was : undefined,
      );
    })();
    return () => {
      live = false;
    };
  }, [access, bridge, selected, threadAttempt, refused]);

  /* Listeners per scope: each folds only under the scope it was attached for, and only while the
     bridge is still on it. A frame from before a move, delivered after it, lands nowhere. */
  useEffect(() => {
    if (access === undefined) return;
    const bound = access;
    const offChanged = stream.on("coordinator.changed", (params) => {
      if (!still(current, bound)) return;
      setListAttempt((n) => n + 1);
      if (params.threadId === selectedRef.current) setThreadAttempt((n) => n + 1);
    });
    const offUpdate = stream.on("coordinator.update", (params) => {
      if (!still(current, bound) || params.threadId !== selectedRef.current) return;
      setLiveOf((prior) => ({
        scope: bound,
        live: foldUpdate(prior?.scope === bound ? prior.live : undefined, params),
      }));
    });
    return () => {
      offChanged();
      offUpdate();
    };
  }, [access, stream]);

  const open = useCallback(async (): Promise<string | undefined> => {
    const started = current.current;
    if (!bridge || started === undefined) return undefined;
    setBusy(true);
    const answer = await bridge.open({});
    setBusy(false);
    if (!still(current, started)) return undefined;
    if (!answer.ok) {
      if (accessLost(answer.error)) refused(started, answer.error);
      setReportOf({ scope: started, report: { message: `No thread opened: ${answer.error.message}.`, failed: true } });
      return undefined;
    }
    setReportOf(undefined);
    setListAttempt((n) => n + 1);
    return answer.result.thread.id;
  }, [bridge, refused]);

  const send = useCallback(
    async (text: string): Promise<boolean> => {
      const threadId = selectedRef.current;
      const started = current.current;
      if (!bridge || threadId === undefined || started === undefined) return false;
      setBusy(true);
      const answer = await bridge.send({ threadId, text });
      setBusy(false);
      if (!still(current, started)) return false;
      if (!answer.ok) {
        if (accessLost(answer.error)) refused(started, answer.error);
        setReportOf({ scope: started, report: { message: `Not sent: ${answer.error.message}.`, failed: true } });
        return false;
      }
      setReportOf(
        answer.result.turnId === undefined
          ? {
              scope: started,
              report: {
                message: "Recorded. No coordinator agent answers on this daemon yet, so no turn started.",
                failed: false,
              },
            }
          : undefined,
      );
      setThreadAttempt((n) => n + 1);
      return true;
    },
    [bridge, refused],
  );

  /* Stop names the turn it was offered for: a turn that ended meanwhile, or another that started
     since, is never the one stopped (protocol 2.83's `cancelTurn`). */
  const cancel = useCallback(() => {
    const threadId = selectedRef.current;
    const started = current.current;
    const turnId =
      held.current?.scope === started && held.current?.id === threadId ? held.current?.thread.runningTurn : undefined;
    if (!bridge || threadId === undefined || turnId === undefined || started === undefined) return;
    void bridge.cancelTurn({ threadId, turnId }).then((answer) => {
      if (!still(current, started)) return;
      if (!answer.ok && accessLost(answer.error)) refused(started, answer.error);
      setReportOf({
        scope: started,
        report: answer.ok
          ? {
              message: answer.result.cancelled ? "Stopped." : "That turn had already ended; nothing was stopped.",
              failed: false,
            }
          : { message: `Not stopped: ${answer.error.message}.`, failed: true },
      });
      setThreadAttempt((n) => n + 1);
    });
  }, [bridge, refused]);

  // What another daemon, grant or subscription read, or what was read before access went, is never
  // shown, not even for the render before it is let go of or while this one's read runs.
  const threads = threadsOf !== undefined && threadsOf.scope === access ? threadsOf.state : LOADING_THREADS;
  const thread =
    selected === undefined
      ? NO_THREAD
      : threadOf !== undefined && threadOf.scope === access && threadOf.id === selected
        ? threadOf.state
        : LOADING_THREAD;
  const live =
    liveOf !== undefined && liveOf.scope === access && liveOf.live.threadId === selected ? liveOf.live : undefined;
  const report = reportOf !== undefined && reportOf.scope === access ? reportOf.report : undefined;
  const unavailable =
    bridge === undefined
      ? "This build of the app has no coordinator."
      : unavailableReason(connection.orreryVersion, support);

  return {
    support,
    unavailable,
    cannotSend: sendReason(support),
    host,
    threads,
    thread,
    live,
    busy,
    report,
    open,
    send,
    cancel,
  };
}
