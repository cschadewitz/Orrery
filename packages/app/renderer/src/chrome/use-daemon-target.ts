/** The daemon the app is pointed at (never the grant: see `use-connection-scope.ts`), kept current. */
import { useEffect, useState } from "react";
import type { DaemonTargetSnapshot } from "../../../src/daemon-connection.js";

/** `undefined` in a build or a test without the connection bridge. */
export function useDaemonTarget(): DaemonTargetSnapshot | undefined {
  const bridge = window.orrery.daemonConnection;
  const [target, setTarget] = useState(() => bridge?.read());
  useEffect(() => {
    if (!bridge) return;
    const off = bridge.subscribe(setTarget);
    // A move between the render and the subscription is the one nobody would hear about.
    setTarget(bridge.read());
    return off;
  }, [bridge]);
  return target;
}
