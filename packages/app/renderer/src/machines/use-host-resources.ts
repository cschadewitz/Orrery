/**
 * Reading the focused daemon's machine resources for the Machines surface (#492).
 *
 * - **Only where offered.** The daemon lists `operator.hostResources` in `hello` only for a
 *   credential that holds `host.telemetry.read`, and only a token daemon mounts it. Without it
 *   the surface says so; the app never asks with another credential.
 * - **Bounded reads.** One read when the surface opens or the connection moves, then one every
 *   ten seconds while the window is visible and the connection is live, and when the person
 *   asks. The daemon samples no more than every five seconds and refuses a read inside that,
 *   which keeps the last reading on screen, marked as such. A refusal of authority (an
 *   `AUTH_*` error) is not transient: it clears the reading, even on the same machine.
 * - **A reading belongs to the authority that received it.** Keyed like `use-pools.ts`: the
 *   connection epoch, the subscription generation and the app's grant. A new key drops what was
 *   read under the old one in the same render, and a reply is kept only if its key is still
 *   current when it lands. Within one key, the shared provenance cursor refuses an older
 *   sequence, another collector or a different boot.
 * - **Readings age on screen.** Ages and expiry advance from the moment of receipt with the
 *   monotonic clock, so a reading that is not refreshed turns stale instead of looking current.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  AUTH_ERROR_CODES,
  advanceResourceSnapshot,
  type HostResourceSnapshot,
  type ResourceSnapshotProvenance,
} from "@orrery/protocol";
import type { DaemonConnectionBridge } from "../../../src/daemon-connection.js";
import { useAuthority, useConnection, useSubscriptionGeneration } from "../chrome/use-connection.js";
import { ageResourceSnapshot } from "../resources/resource-model.js";

export const RESOURCE_READ_MS = 10_000;
const TICK_MS = 1_000;

export type HostResourcesRead =
  | { state: "off" }
  | {
      state: "on";
      /** The last accepted reading, aged to now; undefined until the first one lands. */
      snapshot: HostResourceSnapshot | undefined;
      /** The latest read failed or was refused; what is shown, if anything, is the last known. */
      failed: boolean;
      reading: boolean;
      check: () => void;
    };

const authorityKey = (epoch: number, generation: number, authority: number | undefined): string =>
  `${epoch}:${generation}:${authority ?? "none"}`;

function currentKey(bridge: DaemonConnectionBridge): string {
  const connection = window.orrery.connection.read();
  return authorityKey(bridge.read().epoch, connection.generation ?? 0, connection.authority);
}

interface Held {
  key: string;
  snapshot: HostResourceSnapshot;
  receivedAt: number;
  provenance: ResourceSnapshotProvenance;
}

export function useHostResources(bridge: DaemonConnectionBridge): HostResourcesRead {
  const connection = useConnection();
  const generation = useSubscriptionGeneration();
  const authority = useAuthority();
  const [target, setTarget] = useState(() => bridge.read());
  const reader = window.orrery.hostResources;
  const workspaceId = target.identity?.workspaceId;
  const instanceId = target.identity?.instanceId;
  const offered =
    reader !== undefined &&
    workspaceId !== undefined &&
    instanceId !== undefined &&
    connection.state === "live" &&
    connection.capabilities.includes("operator.hostResources");
  const key = authorityKey(target.epoch, generation, authority);

  const [held, setHeld] = useState<Held>();
  const [failed, setFailed] = useState(false);
  const [reading, setReading] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const [now, setNow] = useState(() => performance.now());
  const latest = useRef(0);
  const heldRef = useRef<Held | undefined>(undefined);
  heldRef.current = held;

  useEffect(() => {
    const off = bridge.subscribe(setTarget);
    setTarget(bridge.read());
    return off;
  }, [bridge]);

  useEffect(() => {
    if (!offered || !reader || !workspaceId || !instanceId) return;
    let live = true;
    const asked = key;
    setHeld((was) => (was && was.key === asked ? was : undefined));
    setFailed(false);
    const read = () => {
      if (document.visibilityState === "hidden") return;
      const token = ++latest.current;
      setReading(true);
      void reader
        .read({ target: { workspaceId, instanceId } })
        .catch(() => undefined)
        .then((result) => {
          if (!live || latest.current !== token) return;
          setReading(false);
          if (currentKey(bridge) !== asked) return;
          if (!result?.ok) {
            setFailed(true);
            // Refused authority shows nothing: what was read before the refusal is not kept as
            // "last known". Only a transient failure (no answer, busy, timeout) keeps it.
            if (result && (AUTH_ERROR_CODES as readonly string[]).includes(result.error.code)) {
              heldRef.current = undefined;
              setHeld(undefined);
            }
            return;
          }
          const previous = heldRef.current?.key === asked ? heldRef.current : undefined;
          const provenance = advanceResourceSnapshot(
            previous && {
              ...previous.provenance,
              ageMs: previous.snapshot.ageMs + (performance.now() - previous.receivedAt),
            },
            result.result,
            { expectedDaemonInstanceId: instanceId, requestGeneration: token, currentGeneration: token },
          );
          // Older, from another collector or another boot: not this reading's successor.
          if (!provenance) {
            setFailed(true);
            return;
          }
          setFailed(false);
          setHeld({ key: asked, snapshot: result.result, receivedAt: performance.now(), provenance });
        });
    };
    read();
    const timer = setInterval(read, RESOURCE_READ_MS);
    const onVisible = () => {
      if (document.visibilityState === "visible") read();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      live = false;
      clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
      setReading(false);
    };
  }, [offered, reader, workspaceId, instanceId, key, attempt, bridge]);

  // Ages move once a second while something is shown, so expiry is seen when it happens.
  useEffect(() => {
    if (!held) return;
    const tick = setInterval(() => setNow(performance.now()), TICK_MS);
    return () => clearInterval(tick);
  }, [held]);

  const check = useCallback(() => setAttempt((n) => n + 1), []);
  if (!offered) return { state: "off" };
  const shown = held && held.key === key ? held : undefined;
  return {
    state: "on",
    snapshot: shown ? ageResourceSnapshot(shown.snapshot, Math.max(0, now - shown.receivedAt)) : undefined,
    failed,
    reading,
    check,
  };
}
