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
 * - **A report belongs to the authority that received it.** Each read is keyed by the
 *   connection epoch (which daemon), the subscription generation and the app's grant on that
 *   daemon (`authority`, which a refused or replaced credential changes). The report on screen
 *   is shown only while that key is still current, so it is hidden in the very render the key
 *   moves, before any new read answers; and a reply is kept only if the key it was asked under
 *   is still current when it arrives, so a late answer under the old credential never lands.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type { DaemonConnectionBridge, FleetBridge } from "../../../src/daemon-connection.js";
import { useAuthority, useSubscriptionGeneration } from "../chrome/use-connection.js";
import type { PoolsReport } from "./pool-model.js";

export interface PoolsRead {
  report: PoolsReport;
  reading: boolean;
  check: () => void;
}

/** Which daemon, which subscription and which grant a read ran under, as one comparable key. */
const authorityKey = (epoch: number, generation: number, authority: number | undefined): string =>
  `${epoch}:${generation}:${authority ?? "none"}`;

/** The key as the bridges say it is right now, for checking a reply when it arrives. */
function currentKey(bridge: DaemonConnectionBridge): string {
  const connection = window.orrery.connection.read();
  return authorityKey(bridge.read().epoch, connection.generation ?? 0, connection.authority);
}

export function usePools(bridge: DaemonConnectionBridge, fleet: FleetBridge): PoolsRead | undefined {
  const on = fleet.tailnetPresence !== undefined;
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const [epoch, setEpoch] = useState(() => bridge.read().epoch);
  const [attempt, setAttempt] = useState(0);
  /** The last report, with the key it was read under: shown only while that is still the key. */
  const [held, setHeld] = useState<{ report: PoolsReport; key: string }>();
  const [reading, setReading] = useState(false);
  const latest = useRef(0);
  const key = authorityKey(epoch, generation, authority);

  useEffect(() => {
    const off = bridge.subscribe((snapshot) => setEpoch(snapshot.epoch));
    setEpoch(bridge.read().epoch);
    return off;
  }, [bridge]);

  useEffect(() => {
    if (!on) return;
    let live = true;
    const token = ++latest.current;
    const asked = key;
    // What was read under another key is dropped, not only hidden.
    setHeld((was) => (was && was.key === asked ? was : undefined));
    setReading(true);
    void window.orrery.agents
      .list()
      .catch(() => undefined)
      .then((result) => {
        if (!live || latest.current !== token) return;
        setReading(false);
        // Checked at the moment it would be kept: the daemon, the subscription and the grant.
        if (currentKey(bridge) !== asked) return;
        const pools = result?.ok ? result.result.pools : undefined;
        setHeld(
          result?.ok && pools !== undefined
            ? {
                report: { pools, inUse: result.result.sessionSlots?.inUse.remotes, asOf: result.result.asOf },
                key: asked,
              }
            : undefined,
        );
      });
    return () => {
      live = false;
    };
  }, [on, bridge, key, attempt]);

  const check = useCallback(() => setAttempt((n) => n + 1), []);
  if (!on || !held || held.key !== key) return undefined;
  return { report: held.report, reading, check };
}
