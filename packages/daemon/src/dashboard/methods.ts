/**
 * The read-only clamp (#2006): the only methods `POST /dashboard/api/rpc` dispatches.
 *
 * A browser session reaches the daemon's guarded method table through this list and nothing
 * else, so it cannot call a mutation whatever its credential holds. The list is fixed in code;
 * no option widens it. Every other entry of `OPERATIONS` is refused with `AUTH_FORBIDDEN` before
 * its params are read, and the refusal is audited.
 *
 * It is an explicit subset of `@orrery/protocol`'s `DASHBOARD_METHODS` (#2004, protocol 2.150):
 * `dashboard.session` and `dashboard.overview`, the read facade's methods (`facade.ts`). It is
 * written out here, not copied from the contract, so adding a method to the protocol does not
 * expose it to a browser session: that takes a separately reviewed change to this list. Each
 * entry must be a contract method, checked by the type and again when this module loads. With
 * the `daemon-dashboard` flag off the facade is not mounted, and the guard refuses them like any
 * operation the table lacks.
 */
import { DASHBOARD_METHODS as CONTRACT_METHODS, type DashboardMethod } from "@orrery/protocol";

/**
 * Throws unless every entry of `methods` is in `contract`. Run once at module load, so a list
 * that names a method the protocol lacks stops the daemon from starting.
 */
export function assertContractSubset(methods: readonly string[], contract: readonly string[]): void {
  for (const method of methods) {
    if (!contract.includes(method)) {
      throw new Error(`dashboard browser method ${method} is not in the protocol's DASHBOARD_METHODS`);
    }
  }
}

/** The methods a dashboard session may call: these two contract reads, and no other. */
export const DASHBOARD_METHODS: readonly DashboardMethod[] = Object.freeze([
  "dashboard.session",
  "dashboard.overview",
] as const satisfies readonly DashboardMethod[]);

assertContractSubset(DASHBOARD_METHODS, CONTRACT_METHODS);

/** Whether `method` is one a dashboard session may call. */
export function isDashboardMethod(method: string): boolean {
  return (DASHBOARD_METHODS as readonly string[]).includes(method);
}
