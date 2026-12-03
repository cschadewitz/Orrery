/**
 * Reading the focused daemon's remote pools for the Machines surface (#1237).
 *
 * - **Dark behind `tailnet-hosts`, on both sides.** The surface's bridge carries
 *   `tailnetPresence` only when main has the flag on, and nothing is read without it. The
 *   daemon sends `pools` only with its own flag on and from protocol 2.19; a reply without
 *   them shows nothing, never an empty list of pools.
 * - **One `agents.list`, on an event.** Read when the surface opens, when the connection moves
 *   (another daemon focused, or a new subscription), and when the person asks (**Check
 *   again**). There is no timer: the surface says when the daemon answered instead.
 * - **A reply is checked when it arrives.** Only the newest read lands, and only if the
 *   connection epoch is still the one it was asked under: a reply from the daemon that was
 *   focused before is dropped, never shown as this one's pools.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { DaemonConnectionBridge, FleetBridge } from "../../../src/daemon-connection.js";
import { useSubscriptionGeneration } from "../chrome/use-connection.js";
import type { PoolsReport } from "./pool-model.js";

export interface PoolsRead {
  report: PoolsReport;
  reading: boolean;
  check: () => void;
}

export function usePools(bridge: DaemonConnectionBridge, fleet: FleetBridge): PoolsRead | undefined {
  const on = fleet.tailnetPresence !== undefined;
  const generation = useSubscriptionGeneration();
  const [epoch, setEpoch] = useState(() => bridge.read().epoch);
  const [attempt, setAttempt] = useState(0);
  /** The last report, with the epoch it was read under: shown only while that is still the epoch. */
  const [held, setHeld] = useState<{ report: PoolsReport; epoch: number }>();
  const [reading, setReading] = useState(false);
  const latest = useRef(0);

  useEffect(() => {
    const off = bridge.subscribe((snapshot) => setEpoch(snapshot.epoch));
    setEpoch(bridge.read().epoch);
    return off;
  }, [bridge]);

  useEffect(() => {
    if (!on) return;
    let live = true;
    const token = ++latest.current;
    const asked = epoch;
    setReading(true);
    void window.orca.agents
      .list()
      .catch(() => undefined)
      .then((result) => {
        if (!live || latest.current !== token) return;
        setReading(false);
        if (bridge.read().epoch !== asked) return;
        const pools = result?.ok ? result.result.pools : undefined;
        setHeld(
          result?.ok && pools !== undefined
            ? {
                report: { pools, inUse: result.result.sessionSlots?.inUse.remotes, asOf: result.result.asOf },
                epoch: asked,
              }
            : undefined,
        );
      });
    return () => {
      live = false;
    };
  }, [on, bridge, epoch, generation, attempt]);

  const check = useCallback(() => setAttempt((n) => n + 1), []);
  if (!on || !held || held.epoch !== epoch) return undefined;
  return { report: held.report, reading, check };
}
