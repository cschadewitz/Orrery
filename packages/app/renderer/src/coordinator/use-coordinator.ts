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
 * **Pushed, not polled.** `coordinator.changed` re-reads the list, and the thread on screen when
 * it is the one that moved; `coordinator.update` is folded into the stream for the thread on
 * screen. A new subscription reads both again, since frames between the two were never sent.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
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
  const scope = `${epoch}#${authority ?? "refused"}#${generation}`;
  const current = useRef(scope);
  current.current = scope;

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

  useEffect(() => {
    if (!readable) return;
    let live = true;
    void bridge.list({ limit: THREADS_SHOWN }).then((answer) => {
      if (!live || current.current !== scope) return;
      setThreadsOf({
        scope,
        state: answer.ok
          ? { phase: "ready", threads: answer.result.threads, total: answer.result.total }
          : { phase: "error", message: say(answer.error) },
      });
    });
    return () => {
      live = false;
    };
  }, [readable, bridge, scope, listAttempt]);

  /* The thread on screen, read in bounded pages (protocol "Paging a thread"): from the beginning
     when it is chosen, then on from the last complete page's cursor each time it changes, folded
     into what is held. A read that runs past `THREAD_PAGES_PER_READ` pages shows what it has and
     the next change reads on from there. */
  const held = useRef<{ scope: string; id: string; thread: CoordinatorThreadView; cursor: string } | undefined>(
    undefined,
  );
  useEffect(() => {
    if (!readable || selected === undefined) return;
    let live = true;
    const fresh = () => live && current.current === scope && selectedRef.current === selected;
    void (async () => {
      const prior = held.current?.scope === scope && held.current.id === selected ? held.current : undefined;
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
          // A thread already on screen stays there; a failed first read says why.
          if (thread === undefined)
            setThreadOf({
              scope,
              id: selected,
              state: notFound(answer.error)
                ? { phase: "missing", threadId: selected }
                : { phase: "error", message: say(answer.error) },
            });
          return;
        }
        thread = mergeThreadPage(thread, answer.result.thread);
        cursor = answer.result.nextCursor;
        if (answer.result.complete) break;
      }
      if (thread === undefined || cursor === undefined) return;
      held.current = { scope, id: selected, thread, cursor };
      const shown = thread;
      setThreadOf({ scope, id: selected, state: { phase: "ready", thread: shown } });
      // The journal has what was streamed: the stream goes.
      setLiveOf((was) =>
        was !== undefined && was.scope === scope && !streamSettled(shown, was.live) ? was : undefined,
      );
    })();
    return () => {
      live = false;
    };
  }, [readable, bridge, scope, selected, threadAttempt]);

  useEffect(() => {
    if (!readable) return;
    const offChanged = stream.on("coordinator.changed", (params) => {
      setListAttempt((n) => n + 1);
      if (params.threadId === selectedRef.current) setThreadAttempt((n) => n + 1);
    });
    const offUpdate = stream.on("coordinator.update", (params) => {
      if (params.threadId !== selectedRef.current) return;
      const at = current.current;
      setLiveOf((prior) => ({ scope: at, live: foldUpdate(prior?.scope === at ? prior.live : undefined, params) }));
    });
    return () => {
      offChanged();
      offUpdate();
    };
  }, [readable, stream]);

  const open = useCallback(async (): Promise<string | undefined> => {
    if (!bridge) return undefined;
    const started = current.current;
    setBusy(true);
    const answer = await bridge.open({});
    setBusy(false);
    if (current.current !== started) return undefined;
    if (!answer.ok) {
      setReportOf({ scope: started, report: { message: `No thread opened: ${answer.error.message}.`, failed: true } });
      return undefined;
    }
    setReportOf(undefined);
    setListAttempt((n) => n + 1);
    return answer.result.thread.id;
  }, [bridge]);

  const send = useCallback(
    async (text: string): Promise<boolean> => {
      const threadId = selectedRef.current;
      if (!bridge || threadId === undefined) return false;
      const started = current.current;
      setBusy(true);
      const answer = await bridge.send({ threadId, text });
      setBusy(false);
      if (current.current !== started) return false;
      if (!answer.ok) {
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
    [bridge],
  );

  /* Stop names the turn it was offered for: a turn that ended meanwhile, or another that started
     since, is never the one stopped (protocol 2.83's `cancelTurn`). */
  const cancel = useCallback(() => {
    const threadId = selectedRef.current;
    const turnId = held.current?.id === threadId ? held.current?.thread.runningTurn : undefined;
    if (!bridge || threadId === undefined || turnId === undefined) return;
    const started = current.current;
    void bridge.cancelTurn({ threadId, turnId }).then((answer) => {
      if (current.current !== started) return;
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
  }, [bridge]);

  // What another daemon, grant or subscription read is never shown, not even while this one's read runs.
  const threads = threadsOf?.scope === scope ? threadsOf.state : LOADING_THREADS;
  const thread =
    selected === undefined
      ? NO_THREAD
      : threadOf?.scope === scope && threadOf.id === selected
        ? threadOf.state
        : LOADING_THREAD;
  const live = liveOf?.scope === scope && liveOf.live.threadId === selected ? liveOf.live : undefined;
  const report = reportOf?.scope === scope ? reportOf.report : undefined;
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
