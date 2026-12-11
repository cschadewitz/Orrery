/**
 * Agent-designed views bound to the connection they were shown under (#1970, incubating flag
 * `agent-ui`): the dispatch-boundary half of the fence the renderer keeps
 * (`renderer/src/agent-ui/use-view-data.ts`), in the pattern of the feedback-trigger acts.
 *
 * A read answers with an opaque `binding`: the connection target's epoch, the app's grant on
 * that daemon (`ConnectionMachine.authority`, #882) and the daemon's identity, as they were both
 * before the daemon was asked and after it answered. A read answered across a switch to another
 * daemon, or across a new grant on the same one, is refused here as stale: what one daemon or one
 * credential may read is never handed to a window that is now on another. Without a grant
 * nothing is read at all.
 *
 * The renderer also drops late replies and hides what another scope read; this is so that a
 * stale answer is refused even if a renderer would have drawn it.
 */
import type { UiDataQueryParams, UiDataQueryResult } from "@orrery/protocol";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import type { UiBound } from "../bridge.js";
import type { DaemonIdentity } from "../daemon-connection.js";

/** The error code a call from another connection or grant is refused with. App-local; never sent by a daemon. */
export const UI_BINDING_STALE = "CONNECTION_STALE";

/** What the binding is made of, read at call time. */
export interface UiConnectionFacts {
  epoch: number;
  /** Undefined after an authentication refusal, until a fresh hello grants a new one. */
  authority: number | undefined;
  identity?: DaemonIdentity;
}

export type UiClient = Pick<DaemonClient, "uiDataQuery">;

export interface UiBindingDeps {
  connection: () => UiConnectionFacts;
  /** The client of the moment; called only once the binding has been read. */
  client: () => UiClient;
}

function stale(): DaemonClientError {
  return new DaemonClientError({
    code: UI_BINDING_STALE,
    message: "The connection changed since this was shown. It is read again from the daemon in front now.",
  });
}

export function uiBindingHandlers(deps: UiBindingDeps) {
  /** Opaque to the renderer: compared for equality, never parsed. Undefined without a grant. */
  const current = (): string | undefined => {
    const { epoch, authority, identity } = deps.connection();
    if (authority === undefined) return undefined;
    return JSON.stringify([epoch, authority, identity?.workspaceId ?? null, identity?.instanceId ?? null]);
  };

  /** A read, answered with the binding it ran under, or refused when the connection moved meanwhile. */
  const read = async <R extends object>(run: (client: UiClient) => Promise<R>): Promise<UiBound<R>> => {
    const binding = current();
    if (binding === undefined) throw stale();
    const result = await run(deps.client());
    // Answered across a switch or a new grant: not this connection's to show.
    if (current() !== binding) throw stale();
    return { ...result, binding };
  };

  return {
    current,
    /** A stored revision's bindings, for this client's principal on this connection. */
    dataQuery: (params: UiDataQueryParams): Promise<UiBound<UiDataQueryResult>> =>
      read((client) => client.uiDataQuery(params)),
  };
}
