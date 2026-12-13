/**
 * The linked daemons a coordinator thread's header lists (#1901; incubating flag `coordinator`):
 * `coordinator.daemons.list` on the focused daemon, read only while `hello.methods` lists it.
 *
 * **Read while the header is on screen, and again on request.** The daemon checks each link when
 * it is asked (reusing a check for a few seconds), so the header reads on mount, once a minute
 * while it stays, and on Check again; each row carries when it was checked and last heard, so a
 * row that has aged says how old it is rather than looking current.
 *
 * **The panel's fences** (`use-coordinator.ts`): what is held belongs to one daemon, one grant and
 * one subscription, and is let go of when any of them moves; an answer that lands after the move is
 * dropped. A refusal for want of access (authentication, or the method gone) clears what was held,
 * and a read already in flight lands nowhere; any other failure keeps the rows already on screen
 * and says the read failed beside them.
 *
 * Nothing here writes: the list is a read, and the only thing a row offers is a way to Settings.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CoordinatorDaemonsListResult, ProtocolError } from "@orrery/protocol";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { accessLost, liveScope, scopeOf, useTarget } from "./use-coordinator.js";
import { linkedDaemonRows, linkedDaemonsSupported, type LinkedDaemonRow } from "./linked-daemons-model.js";

/** How often the header reads the list again while it is on screen. */
export const LINKED_DAEMONS_REFRESH_MS = 60_000;

export type LinkedDaemonsState =
  | { phase: "off" }
  | { phase: "loading" }
  | { phase: "error"; message: string }
  | {
      phase: "ready";
      rows: readonly LinkedDaemonRow[];
      /** The daemon's clock when it answered. */
      asOf: string;
      /** Why the last read again failed, while the rows above are the earlier answer. */
      failed?: string;
    };

export interface LinkedDaemons {
  state: LinkedDaemonsState;
  /** Read the list again now. */
  reload: () => void;
}

const OFF: LinkedDaemonsState = { phase: "off" };
const LOADING: LinkedDaemonsState = { phase: "loading" };

const say = (error: ProtocolError): string => `${error.code}: ${error.message}`;

export function useLinkedDaemons(): LinkedDaemons {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const { epoch } = useTarget();
  const bridge = window.orrery.coordinator;
  const supported = useMemo(() => linkedDaemonsSupported(connection.methods), [connection.methods]);
  const readable = supported && bridge?.daemons !== undefined;

  const scope = scopeOf(epoch, authority, generation);
  /** The scope while the list may be read here at all. */
  const access = readable ? scope : undefined;
  const current = useRef(access);
  current.current = access;
  /** Moves on a refusal: a read started before it lands nowhere. */
  const reads = useRef(0);

  const [readOf, setReadOf] = useState<{ scope: string; state: LinkedDaemonsState } | undefined>(undefined);
  const [attempt, setAttempt] = useState(0);
  const reload = useCallback(() => setAttempt((n) => n + 1), []);

  // Access moved or went: what the last one read is let go of, not kept out of sight.
  useEffect(() => setReadOf(undefined), [access]);

  useEffect(() => {
    if (access === undefined || !bridge?.daemons) return;
    let live = true;
    const ticket = reads.current;
    void bridge.daemons().then((answer) => {
      if (!live || current.current !== access || liveScope() !== access || reads.current !== ticket) return;
      if (answer.ok) return setReadOf({ scope: access, state: ready(answer.result) });
      if (accessLost(answer.error)) {
        reads.current++;
        return setReadOf({ scope: access, state: { phase: "error", message: say(answer.error) } });
      }
      // A passing failure: rows already on screen stay, and the failure is said beside them.
      setReadOf((held) =>
        held?.scope === access && held.state.phase === "ready"
          ? { scope: access, state: { ...held.state, failed: say(answer.error) } }
          : { scope: access, state: { phase: "error", message: say(answer.error) } },
      );
    });
    return () => {
      live = false;
    };
  }, [access, bridge, attempt]);

  useEffect(() => {
    if (access === undefined) return;
    const timer = setInterval(reload, LINKED_DAEMONS_REFRESH_MS);
    return () => clearInterval(timer);
  }, [access, reload]);

  const state: LinkedDaemonsState = access === undefined ? OFF : readOf?.scope === access ? readOf.state : LOADING;
  return { state, reload };
}

function ready(result: CoordinatorDaemonsListResult): LinkedDaemonsState {
  return { phase: "ready", rows: linkedDaemonRows(result.daemons), asOf: result.asOf };
}
