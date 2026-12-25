/**
 * The notes behind the Memory surface (#1407) and a person's changes to them.
 *
 * `memory.list` is read when the surface opens, on every new subscription and when the daemon says
 * memory changed (`memory.changed`, sent only for a change this caller can see), never on a timer.
 * The daemon decides what is in it: shared notes, and the caller's own.
 *
 * Bound to one daemon and one grant (`use-connection-scope.ts`), like Views: what was read, the
 * changes in flight and the last outcome belong to the scope they began under. When it moves they
 * are hidden in the same render, a change is not sent from a screen read under another scope, and
 * an answer that lands afterwards is dropped. A disconnect alone keeps the list, marked last known.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  MemoryAddParams,
  MemoryEntryResult,
  MemoryEntryView,
  MemoryForgetResult,
  MemorySupersedeParams,
} from "@orrery/protocol";
import type { BridgeResult } from "../../../src/bridge.js";
import { useAnnounce } from "../a11y/announce-context.js";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import { useNotifications } from "../notifications-context.js";

export type MemoryState =
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | { phase: "ready"; entries: readonly MemoryEntryView[]; asOf: string };

/** What the last change said. `lines` are the daemon's own sentences on where copies may remain. */
export interface MemoryReport {
  message: string;
  lines: readonly string[];
  failed: boolean;
}

export interface MemoryFeed {
  /** The scope everything here was read under; a draft is kept beside it. */
  scope: string;
  state: MemoryState;
  /** Notes with a change on its way. */
  busy: ReadonlySet<string>;
  report: MemoryReport | undefined;
  reload: () => void;
  /** Lets go of the last outcome: the person has moved on. */
  dismiss: () => void;
  /* Each answers the note as the daemon now holds it, or undefined when nothing changed. */
  add: (params: MemoryAddParams) => Promise<MemoryEntryView | undefined>;
  supersede: (params: MemorySupersedeParams) => Promise<MemoryEntryView | undefined>;
  pin: (id: string, reason?: string) => Promise<MemoryEntryView | undefined>;
  unpin: (id: string) => Promise<MemoryEntryView | undefined>;
  /** Whether the note is gone. */
  forget: (id: string) => Promise<boolean>;
}

const LOADING: MemoryState = { phase: "loading" };
const NONE: ReadonlySet<string> = new Set();
/** The key a new note is in flight under: it has no id yet. */
export const NEW_NOTE_KEY = "new";
const MOVED = "The connection changed since this was shown. Nothing was sent.";

export function useMemory(live: boolean): MemoryFeed {
  const bridge = window.orrery.memory;
  const stream = useNotifications();
  const announce = useAnnounce();
  const generation = useSubscriptionGeneration();
  const scope = useConnectionScope();
  const current = useRef(scope);
  current.current = scope;
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const [held, setHeld] = useState<{ scope: string; state: MemoryState } | undefined>(undefined);
  const [busyOf, setBusyOf] = useState<{ scope: string; ids: ReadonlySet<string> } | undefined>(undefined);
  const [reportOf, setReportOf] = useState<{ scope: string; report: MemoryReport } | undefined>(undefined);
  const [attempt, setAttempt] = useState(0);
  const inFlight = useRef({ scope, ids: new Set<string>() });
  const reload = useCallback(() => setAttempt((n) => n + 1), []);
  const dismiss = useCallback(() => setReportOf(undefined), []);

  /** Whether what began under `at` may still land: this window's scope and the bridge's agree. */
  const still = useCallback(
    (at: string): boolean => mounted.current && current.current === at && readConnectionScope() === at,
    [],
  );

  useEffect(() => {
    if (!live || !bridge) return;
    let wanted = true;
    void bridge.list({}).then((result) => {
      if (!wanted || !still(scope)) return;
      setHeld((before) => {
        if (result.ok) {
          return { scope, state: { phase: "ready", entries: result.result.entries, asOf: result.result.asOf } };
        }
        // A re-read that failed leaves what is on screen, with the time it is from.
        if (before?.scope === scope && before.state.phase === "ready") return before;
        return { scope, state: { phase: "error", message: result.error.message } };
      });
    });
    return () => {
      wanted = false;
    };
  }, [live, bridge, scope, generation, attempt, still]);

  useEffect(() => stream.on("memory.changed", () => reload()), [stream, reload]);

  const act = useCallback(
    async <T>(
      key: string,
      call: () => Promise<BridgeResult<T>>,
      said: (result: T) => { message: string; lines?: readonly string[] },
      land: (result: T, entries: readonly MemoryEntryView[]) => readonly MemoryEntryView[],
    ): Promise<T | undefined> => {
      const at = current.current;
      const report = (next: MemoryReport): void => {
        setReportOf({ scope: at, report: next });
        announce(next.message);
      };
      if (!still(at)) {
        report({ message: MOVED, lines: [], failed: true });
        return undefined;
      }
      if (inFlight.current.scope !== at) inFlight.current = { scope: at, ids: new Set() };
      const ids = inFlight.current.ids;
      if (ids.has(key)) return undefined;
      ids.add(key);
      setBusyOf({ scope: at, ids: new Set(ids) });
      setReportOf(undefined);
      const result = await call();
      ids.delete(key);
      if (!still(at)) return undefined;
      setBusyOf({ scope: at, ids: new Set(ids) });
      if (!result.ok) {
        /* Not "nothing changed": a call that failed on the way back may have been taken. The list
           is read again below, and that is what says. */
        report({ message: `The daemon did not confirm this: ${result.error.message}`, lines: [], failed: true });
        reload();
        return undefined;
      }
      const { message, lines = [] } = said(result.result);
      report({ message, lines, failed: false });
      // Drawn at once from the daemon's own answer, then read again.
      setHeld((before) =>
        before?.scope === at && before.state.phase === "ready"
          ? { scope: at, state: { ...before.state, entries: land(result.result, before.state.entries) } }
          : before,
      );
      reload();
      return result.result;
    },
    [announce, reload, still],
  );

  const state = held?.scope === scope ? held.state : LOADING;
  const busy = busyOf?.scope === scope ? busyOf.ids : NONE;
  const report = reportOf?.scope === scope ? reportOf.report : undefined;

  return useMemo<MemoryFeed>(() => {
    const placed = (result: MemoryEntryResult, entries: readonly MemoryEntryView[]): readonly MemoryEntryView[] => [
      ...entries.filter((entry) => entry.id !== result.entry.id),
      result.entry,
    ];
    return {
      scope,
      state,
      busy,
      report,
      reload,
      dismiss,
      add: async (params) =>
        (
          await act(
            NEW_NOTE_KEY,
            () => bridge!.add(params),
            ({ entry }) => ({
              message:
                entry.status === "proposed"
                  ? "Proposed. It waits for a person who may accept it."
                  : "Remembered. It is active now.",
            }),
            placed,
          )
        )?.entry,
      supersede: async (params) =>
        (
          await act(
            params.id,
            () => bridge!.supersede(params),
            () => ({ message: "Saved as a new note. The one it replaces is superseded." }),
            placed,
          )
        )?.entry,
      pin: async (id, reason) =>
        (
          await act(
            id,
            () => bridge!.pin({ id, ...(reason === undefined ? {} : { reason }) }),
            () => ({ message: "Pinned. It is in the pinned core now." }),
            placed,
          )
        )?.entry,
      unpin: async (id) =>
        (
          await act(
            id,
            () => bridge!.unpin({ id }),
            () => ({ message: "Unpinned. It is still in memory." }),
            placed,
          )
        )?.entry,
      forget: async (id) =>
        (await act(
          id,
          () => bridge!.forget({ id }),
          (result: MemoryForgetResult) => ({
            message: result.forgotten ? "Forgotten. Its text is purged from memory." : "It was already forgotten.",
            lines: result.remains,
          }),
          (_result, entries) => entries.filter((entry) => entry.id !== id),
        )) !== undefined,
    };
  }, [scope, state, busy, report, reload, dismiss, act, bridge]);
}
