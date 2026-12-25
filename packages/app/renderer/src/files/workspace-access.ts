/**
 * Whether the app may show files of a run's workspace at all (#2541). Until it is known that it
 * may, a path is plain text: a link that can only be refused is not offered.
 *
 * Two things have to hold. The daemon lists the `files.*` reads, and the connection's credential
 * holds `files.read`, which `operator.discover` says. That is asked once for each grant, not for
 * each path. A daemon that refuses a workspace file for want of the grant is believed over it.
 *
 * A module and not a context: links are drawn on several surfaces, and one answer serves them all.
 */
import { useEffect, useSyncExternalStore } from "react";
import { useAuthority, useConnection } from "../chrome/use-connection.js";
import type { FilesBridge } from "../../../src/files-bridge.js";
import { filesServed } from "./files-served.js";

interface Access {
  bridge: FilesBridge;
  grant: number | undefined;
  answer: Promise<boolean>;
  allowed: boolean;
}

let current: Access | undefined;
const listeners = new Set<() => void>();
const tell = (): void => listeners.forEach((listener) => listener());

/** The answer for this grant, asked for if it is not here yet. One that failed is asked for again next time. */
export function workspaceAccess(bridge: FilesBridge, grant: number | undefined): Promise<boolean> {
  if (current?.bridge === bridge && current.grant === grant) return current.answer;
  const asked: Access = {
    bridge,
    grant,
    allowed: false,
    answer: bridge.workspaces().then((answered) => {
      if (current !== asked) return false;
      if (answered.ok) asked.allowed = answered.result;
      else current = undefined;
      tell();
      return asked.allowed;
    }),
  };
  current = asked;
  return asked.answer;
}

/** The daemon refused a workspace file for want of the grant: links to them go. */
export function workspacesRefused(): void {
  if (current?.allowed !== true) return;
  current.allowed = false;
  current.answer = Promise.resolve(false);
  tell();
}

const subscribe = (listener: () => void): (() => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};

export function useWorkspaceAccess(): boolean {
  const { state, methods } = useConnection();
  const grant = useAuthority();
  const bridge = window.orrery.files;
  const served = filesServed(methods, bridge);
  useEffect(() => {
    if (state === "live" && served) void workspaceAccess(bridge!, grant);
  }, [state, served, bridge, grant]);
  const allowed = useSyncExternalStore(
    subscribe,
    () => current !== undefined && current.bridge === bridge && current.grant === grant && current.allowed,
  );
  return served && allowed;
}
