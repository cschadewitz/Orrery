/**
 * Settings › Dashboard's calls bound to the daemon and grant the row was drawn for (#2018, review
 * of #2195), the pattern of the coordinator action gate (`coordinator-actions-binding.ts`, #1886).
 *
 * Approve, deny and session revocation change another computer's access to the daemon, and the
 * reads fill a view the person acts on. So every one of them carries `expected`: the connection
 * the renderer drew the row for (the target epoch, the app's grant on that daemon (#882) and the
 * daemon's verified identity). The main process compares it with the connection of the moment
 * **before it selects a client**, refuses a mismatch with `CONNECTION_STALE` and sends nothing,
 * and otherwise takes the client once, in the same turn, and makes the whole call on that one
 * client: nothing re-reads the focused daemon mid-call. A read whose connection moved while it ran
 * is refused on its reply too, so another daemon's state is never drawn under the old row.
 *
 * Fail closed: no grant (an authentication refusal not yet answered by a new hello), a missing or
 * malformed `expected`, or any field that differs is a refusal. The renderer also drops a reply
 * that lands under another view (`use-dashboard.ts`); that cannot recall a write already sent,
 * which is why this half exists. `expected` is never sent to the daemon (its params are strict).
 */
import type {
  DashboardSessionsListResult,
  DashboardSessionsRevokeParams,
  DashboardSessionsRevokeResult,
  DashboardSignInApproveParams,
  DashboardSignInApproveResult,
  DashboardSignInDenyParams,
  DashboardSignInDenyResult,
  DashboardSignInPendingResult,
  DashboardStatusResult,
} from "@orrery/protocol";
import { DaemonClientError, type DaemonClient } from "../client/daemon-client.js";
import type { DashboardBound } from "../bridge.js";
import { currentBinding, parseBinding, sameBinding, type BindingSource } from "./coordinator-actions-binding.js";

/** The error code a call from another connection or grant is refused with. App-local; never sent by a daemon. */
export const DASHBOARD_BINDING_STALE = "CONNECTION_STALE";
export const DASHBOARD_STALE_MESSAGE =
  "This daemon or your access changed since this was shown. Refresh and try again.";

export type DashboardClient = Pick<
  DaemonClient,
  | "dashboardStatus"
  | "dashboardSessionsList"
  | "dashboardSessionsRevoke"
  | "dashboardSignInPending"
  | "dashboardSignInApprove"
  | "dashboardSignInDeny"
>;

function stale(): DaemonClientError {
  return new DaemonClientError({ code: DASHBOARD_BINDING_STALE, message: DASHBOARD_STALE_MESSAGE });
}

/** Strip `expected` from what the renderer sent: anything that is not an object carries no params. */
function split<P extends object>(params: unknown): { expected: unknown; rest: P } {
  if (params === null || typeof params !== "object" || Array.isArray(params))
    return { expected: undefined, rest: {} as P };
  const { expected, ...rest } = params as Record<string, unknown>;
  return { expected, rest: rest as P };
}

export function dashboardBindingHandlers(source: BindingSource, client: () => DashboardClient) {
  /**
   * Check `expected` against the connection of the moment, then take the client in the same turn:
   * nothing can switch between. Returns the one client the whole call is made on.
   */
  const bound = (expected: unknown) => {
    const sent = parseBinding(expected);
    const now = currentBinding(source);
    if (sent === undefined || now === undefined || !sameBinding(sent, now)) throw stale();
    return { client: client(), binding: now };
  };

  /** A read: bound before it is sent, and refused on its reply if the connection moved meanwhile. */
  const read =
    <R>(run: (bound: DashboardClient) => Promise<R>) =>
    async (params: unknown): Promise<R> => {
      const { client: on, binding } = bound(split(params).expected);
      const result = await run(on);
      const now = currentBinding(source);
      if (now === undefined || !sameBinding(binding, now)) throw stale();
      return result;
    };

  /** An act: bound before it is sent; its answer is the daemon's it was sent to. */
  const write =
    <P extends object, R>(run: (bound: DashboardClient, params: P) => Promise<R>) =>
    async (params: DashboardBound<P>): Promise<R> => {
      const { expected, rest } = split<P>(params);
      const { client: on } = bound(expected);
      return run(on, rest);
    };

  return {
    status: read<DashboardStatusResult>((on) => on.dashboardStatus()),
    sessions: read<DashboardSessionsListResult>((on) => on.dashboardSessionsList()),
    pending: read<DashboardSignInPendingResult>((on) => on.dashboardSignInPending()),
    revokeSession: write<DashboardSessionsRevokeParams, DashboardSessionsRevokeResult>((on, p) =>
      on.dashboardSessionsRevoke(p),
    ),
    approve: write<DashboardSignInApproveParams, DashboardSignInApproveResult>((on, p) => on.dashboardSignInApprove(p)),
    deny: write<DashboardSignInDenyParams, DashboardSignInDenyResult>((on, p) => on.dashboardSignInDeny(p)),
  };
}
