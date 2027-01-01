/**
 * What the daemon offers for a new workflow (`workflowDrafts.listNew`), and which daemon offered it
 * (#1373, #2446): shared by New workflow and Duplicate on the Workflows list and by **Save as
 * workflow** on a one-off run.
 *
 * **An offer is good for the connection it was read on** (`use-connection-scope.ts`: the daemon and
 * the app's grant on it) and for no other. It is read again when that moves, when the connection
 * comes back and when the caller's `attempt` does, and until the new answer is here `reason` says so.
 *
 * **An open sheet belongs to the daemon it was opened on.** `sheetDestination` gives it the
 * connection both its writes name, which the main process refuses on any other
 * (`main/expected-connection.ts`). While the same daemon is away, or its offer is being read again,
 * Create is held back and what was typed stays. When another daemon is in front, or this one
 * restarted, the sheet can only be closed and opened again.
 *
 * What is drawn from something else than `listNew` - the New template sheet's catalog, the
 * editor's draft - keeps the daemon it came from, and asks `writeConnection` at the press.
 */
import { useEffect, useRef, useState } from "react";
import type { WorkflowCreateTarget } from "@orrery/protocol";
import { readConnectionScope, useConnectionScope } from "../chrome/use-connection-scope.js";
import { useAuthority, useMethodPresent } from "../chrome/use-connection.js";
import { useTarget } from "../coordinator/use-coordinator.js";

/** Which daemon: its verified identity, or the target's epoch until it has given one. */
export interface Daemon {
  epoch: number;
  identity: { workspaceId: string; instanceId: string } | undefined;
}
export const sameDaemon = (a: Daemon, b: Daemon): boolean =>
  a.identity && b.identity
    ? a.identity.workspaceId === b.identity.workspaceId && a.identity.instanceId === b.identity.instanceId
    : a.epoch === b.epoch;

/** The daemon in front right now, read from the bridge. */
export function readDaemon(): Daemon {
  const target = window.orrery.daemonConnection?.read();
  return { epoch: target?.epoch ?? 0, identity: target?.identity };
}

/**
 * The connection a write must name when what asks for it came from `from`: the one of this moment,
 * under the app's access now, or undefined once another daemon is in front. The main process
 * refuses the write if it has moved on already.
 */
export const writeConnection = (from: Daemon): string | undefined =>
  sameDaemon(from, readDaemon()) ? readConnectionScope() : undefined;

/** While what is offered, or what can be copied, is still being read. */
export const CHECKING = "Checking whether a workflow can be created here.";

/** One answer: what is offered, or why nothing is. Undefined: main is on another connection already. */
export type Answer<T> = { ok: true; value: T } | { ok: false; reason: string } | undefined;

/** A refused `listNew`, in words. Refused by main as stale: the window is told next, and asks again then. */
export function listNewRefused(error: { code: string }): Answer<never> {
  if (error.code === "CONNECTION_STALE") return undefined;
  return {
    ok: false,
    reason:
      error.code === "AUTH_FORBIDDEN"
        ? "Creating a workflow needs permission to read and change the configuration."
        : `Whether a workflow can be created here could not be read: ${error.code}.`,
  };
}

export interface CreateOffer<T> {
  /** The last offer read on the connection now, which `reason` may say cannot be used yet. */
  offer: { scope: string; value: T } | undefined;
  /** Why nothing can be created right now. */
  reason: string | undefined;
  daemon: Daemon;
}

/** `read` is asked only while `wanted`, and must not change between renders. */
export function useCreateOffer<T>(
  read: (scope: string) => Promise<Answer<T>>,
  { wanted, live, attempt = 0 }: { wanted: boolean; live: boolean; attempt?: number },
): CreateOffer<T> {
  const present = useMethodPresent("workflowDrafts.create") && window.orrery.workflowDrafts !== undefined;
  const scope = useConnectionScope();
  const granted = useAuthority() !== undefined;
  const { epoch, identity } = useTarget();
  const asking = wanted && live && present && granted;
  const [last, setLast] = useState<{ scope: string; answer: Answer<T>; fresh: boolean } | undefined>(undefined);
  const asked = useRef<string | undefined>(undefined);

  useEffect(() => {
    if (!asking) {
      asked.current = undefined;
      return;
    }
    // Back on the connection, or on another one: what was read before must be confirmed first.
    if (asked.current !== scope) setLast((was) => was && { ...was, fresh: false });
    asked.current = scope;
    let current = true;
    void read(scope).then((answer) => {
      // Read across a move that has not been rendered yet: not this connection's to use.
      if (current && answer && readConnectionScope() === scope) setLast({ scope, answer, fresh: true });
    });
    return () => {
      current = false;
    };
  }, [read, asking, scope, attempt]);

  // An answer from another connection is none, in the very render the connection moves.
  const now = last?.scope === scope ? last : undefined;
  const reason = !live
    ? "Not connected to the daemon."
    : !present
      ? "You do not have permission to create workflows here, or this daemon is read-only."
      : !granted
        ? "This app has no current access to this daemon."
        : !now?.answer || !now.fresh
          ? CHECKING
          : now.answer.ok
            ? undefined
            : now.answer.reason;
  return {
    offer: now?.answer?.ok ? { scope, value: now.answer.value } : undefined,
    reason,
    daemon: { epoch, identity },
  };
}

/** What a sheet was opened with: the daemon, and the offer it made. */
export interface OpenedOn<T> {
  daemon: Daemon;
  offer: { scope: string; value: T };
}

/** Where an open sheet creates, from what it was opened with and what is offered now. */
export function sheetDestination<T extends { target: WorkflowCreateTarget }>(
  opened: OpenedOn<T>,
  now: CreateOffer<T>,
  again: string,
): { elsewhere: boolean; value: T; destination: { expected: string; blocked: string | undefined } } {
  const elsewhere = !sameDaemon(opened.daemon, now.daemon);
  const held = (!elsewhere && now.offer) || opened.offer;
  return {
    elsewhere,
    value: held.value,
    destination: {
      expected: held.scope,
      blocked: elsewhere
        ? `The daemon changed or restarted since this was opened, so it cannot be saved from here. Close this, then choose ${again} again.`
        : now.reason,
    },
  };
}
