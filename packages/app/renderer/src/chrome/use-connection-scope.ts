/**
 * The connection scope: one daemon and one grant, as a key a surface stamps what it reads with.
 *
 * What a surface shows was read from one daemon (the connection target's epoch, and the identity
 * the daemon gave for itself) under one grant (the app's authority on it, #882). Any of them can
 * move while the surface is on screen: another daemon is focused, the daemon at this address
 * turns out to be another one, or this one refuses the app and a later hello grants it again.
 * What was read before the move is not the next daemon's, or the next grant's, to show or to act
 * on. This is the coordinator panel's fence (`coordinator/use-coordinator.ts`), as one hook for
 * surfaces that keep what they hold across a transient disconnect:
 *
 * - `useConnectionScope()` is the scope as React has it. State is kept beside the scope it was
 *   read under and shown only while that is still the scope, so it is hidden in the very render
 *   the scope moves, before anything is read again.
 * - `readConnectionScope()` is the scope the bridge is on right now. React's copy follows a
 *   render behind, so an answer that lands in between is judged against this one.
 *
 * It is made of what the main process binds a call to at its dispatch boundary
 * (`main/ui-binding.ts`): the target's epoch, the grant and the daemon's identity. So when the
 * main process would refuse an act as from another connection, the surface has already moved,
 * or is about to, and reads again.
 *
 * **Under a grant, the scope is that binding itself** (`src/ui-connection-binding.ts`, the one
 * function both sides make it with). This window hears of a switch or a new grant by a pushed
 * update, so the scope can be a moment behind the main process. A surface therefore sends its
 * scope with each read as the binding it `expected`; the main process refuses the read before
 * asking any daemon unless that is the connection of the moment, and the surface draws an
 * answer only when the `binding` it came back with is the scope it asked under. Without a
 * grant the scope is a key no binding equals, so nothing is read under it.
 *
 * The subscription generation is deliberately not part of it: a reconnect to the same daemon
 * under the same grant keeps what was read (marked as last known while the daemon is away) and
 * reads again. A surface that must drop on every reconnect adds the generation itself.
 */
import { useEffect, useState } from "react";
import { uiConnectionBinding } from "../../../src/ui-connection-binding.js";

/**
 * The key for one daemon and one grant. Opaque: compared, never parsed. Under a grant it is the
 * binding the main process answers a read with; without one it is a key that is no binding.
 */
export const connectionScopeOf = (
  epoch: number,
  authority: number | undefined,
  identity?: { workspaceId: string; instanceId: string },
): string =>
  uiConnectionBinding(epoch, authority, identity) ??
  JSON.stringify([epoch, "refused", identity?.workspaceId ?? null, identity?.instanceId ?? null]);

/** The scope the bridge is on right now, read synchronously. */
export function readConnectionScope(): string {
  const target = window.orrery.daemonConnection?.read();
  return connectionScopeOf(target?.epoch ?? 0, window.orrery.connection.read().authority, target?.identity);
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
