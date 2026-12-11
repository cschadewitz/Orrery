/**
 * The connection scope: one daemon and one grant, as a key a surface stamps what it reads with.
 *
 * What a surface shows was read from one daemon (the connection target's epoch) under one grant
 * (the app's authority on it, #882). Either can move while the surface is on screen: another
 * daemon is focused, or this one refuses the app and a later hello grants it again. What was read
 * before the move is not the next daemon's, or the next grant's, to show or to act on. This is
 * the coordinator panel's fence (`coordinator/use-coordinator.ts`), as one hook for surfaces that
 * keep what they hold across a transient disconnect:
 *
 * - `useConnectionScope()` is the scope as React has it. State is kept beside the scope it was
 *   read under and shown only while that is still the scope, so it is hidden in the very render
 *   the scope moves, before anything is read again.
 * - `readConnectionScope()` is the scope the bridge is on right now. React's copy follows a
 *   render behind, so an answer that lands in between is judged against this one.
 *
 * The subscription generation is deliberately not part of it: a reconnect to the same daemon
 * under the same grant keeps what was read (marked as last known while the daemon is away) and
 * reads again. A surface that must drop on every reconnect adds the generation itself.
 */
import { useEffect, useState } from "react";

/** The key for one daemon and one grant. Opaque: compared, never parsed. */
export const connectionScopeOf = (epoch: number, authority: number | undefined): string =>
  `${epoch}#${authority ?? "refused"}`;

/** The scope the bridge is on right now, read synchronously. */
export function readConnectionScope(): string {
  return connectionScopeOf(
    window.orrery.daemonConnection?.read().epoch ?? 0,
    window.orrery.connection.read().authority,
  );
}

/** The scope, re-rendering the caller when the daemon or the grant moves. */
export function useConnectionScope(): string {
  const [scope, setScope] = useState(readConnectionScope);
  useEffect(() => {
    const update = (): void => setScope(readConnectionScope());
    const offConnection = window.orrery.connection.subscribe(update);
    const offTarget = window.orrery.daemonConnection?.subscribe(update);
    // A move between the render and the subscription is the one nobody would hear about.
    update();
    return () => {
      offConnection();
      offTarget?.();
    };
  }, []);
  return scope;
}
